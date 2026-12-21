// Process lifecycle and admission for the single-instance gateway.
use super::*;
use axum::extract::State;
use sqlx::{Connection, Row};
use std::{
    io,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};
use tokio::sync::Semaphore;

pub struct Runtime {
    pub production: bool,
    pub limit: usize,
    pub slots: Arc<Semaphore>,
    pub rejected: AtomicU64,
    pub draining: AtomicBool,
}
impl Runtime {
    pub fn new() -> io::Result<Self> {
        let production = match std::env::var("MH_PROFILE").as_deref() {
            Ok("production") => true,
            Ok("local") | Err(std::env::VarError::NotPresent) => false,
            _ => return Err(io::Error::other("invalid MH_PROFILE")),
        };
        let limit = std::env::var("MH_MAX_INFLIGHT")
            .unwrap_or_else(|_| {
                if production {
                    "512".into()
                } else {
                    "64".into()
                }
            })
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=1024).contains(n))
            .ok_or(io::Error::other("MH_MAX_INFLIGHT must be 1..1024"))?;
        Ok(Self {
            production,
            limit,
            slots: Arc::new(Semaphore::new(limit)),
            rejected: AtomicU64::default(),
            draining: AtomicBool::default(),
        })
    }
    pub fn snapshot(&self) -> Value {
        json!({"production":self.production,"limit":self.limit,"active":self.limit-self.slots.available_permits(),"draining":self.draining.load(Ordering::Acquire),"rejected":self.rejected.load(Ordering::Relaxed)})
    }
    pub fn admit(&self) -> Result<tokio::sync::OwnedSemaphorePermit> {
        if self.draining.load(Ordering::Acquire) {
            return Err(Error(503, "网关正在排空，请稍后再试"));
        }
        self.slots.clone().try_acquire_owned().map_err(|_| {
            self.rejected.fetch_add(1, Ordering::Relaxed);
            Error(503, "网关并发已满，请稍后再试")
        })
    }
}
pub async fn ready(State(s): State<Shared>) -> Result<Json<Value>> {
    if s.runtime.draining.load(Ordering::Acquire) {
        return Err(Error(503, "网关正在排空"));
    }
    let bases=sqlx::query_scalar::<_,String>("SELECT DISTINCT p.base FROM routes r JOIN providers p ON r.provider=p.id
 JOIN accounts a ON a.provider=p.id JOIN apps b ON b.enabled AND (b.alias=r.alias OR (NOT $2 AND b.gateway_secret IS NOT NULL))
 WHERE r.enabled AND a.enabled AND a.reason IS DISTINCT FROM '额度已达上限'
 AND (a.cooldown IS NULL OR a.cooldown<=now()) AND p.base=ANY($1)")
 .bind(&s.bases).bind(s.runtime.production).fetch_all(&s.db).await?;
    let ok = bases.iter().any(|b| {
        test_mode()
            || if b == qodercn::BASE {
                qodercn::installed()
            } else if providers::native(b) {
                providers::installed()
            } else {
                true
            }
    });
    if !ok {
        return Err(Error(503, "没有可用的授权线路"));
    }
    Ok(Json(json!({"ready":true})))
}
pub async fn drain(State(s): State<Shared>, Json(v): Json<Value>) -> Result<Json<Value>> {
    let enabled = v["enabled"]
        .as_bool()
        .ok_or(Error(400, "需要指定排空状态"))?;
    let _write = s.config.write().await;
    sqlx::query("INSERT INTO audit(action,resource) VALUES($1,0)")
        .bind(if enabled { "drain" } else { "resume" })
        .execute(&s.db)
        .await?;
    s.runtime.draining.store(enabled, Ordering::Release);
    Ok(Json(s.runtime.snapshot()))
}

// The session holding the advisory lock must never be returned to the pool.
// A lost guard connection stops the instance rather than leaving two schedulers.
pub async fn guard(
    opts: &sqlx::postgres::PgConnectOptions,
) -> std::result::Result<sqlx::PgConnection, Box<dyn std::error::Error>> {
    let mut conn = sqlx::PgConnection::connect_with(opts).await?;
    if !sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_lock(3416, 1)")
        .fetch_one(&mut conn)
        .await?
    {
        return Err("another ModelHarbor instance owns this database".into());
    }
    Ok(conn)
}
pub async fn verify(
    db: &PgPool,
    vault: &Vault,
    production: bool,
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    if production {
        let restricted:bool=sqlx::query_scalar("SELECT NOT (rolsuper OR rolcreatedb OR rolcreaterole OR rolreplication OR rolbypassrls OR has_table_privilege('audit','DELETE') OR has_table_privilege('audit','UPDATE')) FROM pg_roles WHERE rolname=current_user").fetch_one(db).await?;
        if !restricted {
            return Err("runtime database role is overprivileged".into());
        }
        sqlx::query("SELECT tokens FROM metered_requests LIMIT 0")
            .execute(db)
            .await?;
    }
    let rows=sqlx::query("SELECT p.base||'|'||a.name AS context,a.secret FROM accounts a JOIN providers p ON p.id=a.provider UNION ALL SELECT 'gateway-key-v1',gateway_secret FROM apps WHERE gateway_secret IS NOT NULL").fetch_all(db).await?;
    for row in rows {
        if vault.open(row.get("context"), row.get("secret")).is_none() {
            return Err("credential store verification failed; check the encryption key".into());
        }
    }
    Ok(())
}
pub async fn serve(
    listener: tokio::net::TcpListener,
    app: Router,
    mut guard: sqlx::PgConnection,
) -> io::Result<()> {
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    let service = axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            let _ = rx.await;
        })
        .into_future();
    tokio::pin!(service);
    let mut tick = tokio::time::interval(Duration::from_secs(5));
    let mut lost = false;
    loop {
        tokio::select! {
        result=&mut service=>return result,
        _=term.recv()=>break,
        _=tokio::signal::ctrl_c()=>break,
        _=tick.tick()=>if !matches!(tokio::time::timeout(Duration::from_secs(3),guard.ping()).await,Ok(Ok(()))){lost=true;break}
        }
    }
    let _ = tx.send(());
    eprintln!("ModelHarbor: stopping admission, waiting for open requests");
    tokio::time::timeout(Duration::from_secs(60), service)
        .await
        .map_err(|_| io::Error::other("shutdown deadline exceeded"))??;
    if lost {
        return Err(io::Error::other("database guard disconnected"));
    }
    Ok(())
}
