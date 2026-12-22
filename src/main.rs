mod admin;
mod api;
mod catalog;
mod config;
mod dashboard;
mod media;
mod providers;
mod routing;
mod scheduler;
mod session;
mod proxy;
mod qodercn;
mod runtime;
mod secret;
mod translate;
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Request},
    http::{HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{any, get, post},
};
use secret::Vault;
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tower_http::{catch_panic::CatchPanicLayer, services::ServeDir};

struct App {
    runtime: runtime::Runtime,
    started: Instant,
    db: PgPool,
    admin: String,
    logins: Mutex<HashMap<String, admin::Pending>>,
    api_logins: Mutex<HashMap<String, api::LoginTicket>>,
    sessions: Mutex<HashMap<String, Instant>>,
    refresh_locks: Mutex<HashMap<i32, Arc<tokio::sync::Mutex<()>>>>,
    events: tokio::sync::broadcast::Sender<()>,
    vault: Vault,
    bases: Vec<String>,
    client: reqwest::Client,
    pool: proxy::Scheduler,
    config: tokio::sync::RwLock<config::GatewayConfig>,
}
impl App {
    fn notify(&self) {
        let _ = self.events.send(());
    }
}
type Shared = Arc<App>;
type Result<T> = std::result::Result<T, Error>;
#[derive(Debug)]
struct Error(u16, &'static str);
#[derive(Debug, Clone, Copy)]
struct AttemptError {
    status: u16,
    message: &'static str,
    retryable: bool,
}
impl From<AttemptError> for Error {
    fn from(e: AttemptError) -> Self {
        Self(e.status, e.message)
    }
}
impl From<Error> for AttemptError {
    fn from(e: Error) -> Self {
        Self {
            status: e.0,
            message: e.1,
            retryable: false,
        }
    }
}
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let kind = match self.0 {
            400 | 404 | 408 | 413 | 422 => "invalid_request_error",
            401 => "authentication_error",
            403 => "permission_error",
            429 => "rate_limit_error",
            502 | 503 | 504 => "server_error",
            _ => "api_error",
        };
        (
            StatusCode::from_u16(self.0).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(json!({"error":{"message":self.1,"type":kind,"param":null,"code":null}})),
        )
            .into_response()
    }
}
impl From<sqlx::Error> for Error {
    fn from(e: sqlx::Error) -> Self {
        if e.as_database_error()
            .is_some_and(|e| e.is_unique_violation())
        {
            Error(409, "名称、地址或绑定已存在")
        } else {
            Error(503, "数据库请求失败")
        }
    }
}
fn header<'a>(h: &'a HeaderMap, k: &str) -> &'a str {
    h.get(k).and_then(|v| v.to_str().ok()).unwrap_or("")
}
fn test_mode() -> bool {
    std::env::var("MH_TEST").as_deref() == Ok("1")
}
fn host() -> &'static str {
    if test_mode() {
        "127.0.0.1:3418"
    } else {
        static HOST: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        HOST.get_or_init(|| {
            std::env::var("MH_HOST").unwrap_or_else(|_| "127.0.0.1:3416".to_owned())
        })
    }
}
fn panic_response(_err: Box<dyn std::any::Any + Send + 'static>) -> Response {
    eprintln!("request handler panicked");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({"error":{"message":"服务内部错误","type":"api_error","param":null,"code":null}})),
    )
        .into_response()
}
async fn method_not_allowed(req: Request) -> Response {
    let path = req.uri().path();
    let get_only = path == "/v1/models"
        || (path.starts_with("/api/v3/contents/generations/tasks/")
            && path.len() > "/api/v3/contents/generations/tasks/".len())
        || (path.starts_with("/v1/videos/") && path.len() > "/v1/videos/".len());
    let message = if get_only { "GET only" } else { "POST only" };
    let body = if path == "/v1/messages" {
        json!({"type":"error","error":{"type":"invalid_request_error","message":message}})
    } else {
        json!({"error":{"message":message,"type":"method_not_allowed","param":null,"code":"method_not_allowed"}})
    };
    (StatusCode::METHOD_NOT_ALLOWED, Json(body)).into_response()
}
async fn local(req: Request, next: Next) -> Response {
    let h = req.headers();
    if header(h, "host") != host()
        || (h.contains_key("origin") && header(h, "origin") != format!("http://{}", host()))
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut res = next.run(req).await;
    if !res.headers().contains_key("cache-control") {
        res.headers_mut().insert("cache-control", "no-store".parse().unwrap());
    }
    for (k, v) in [
        ("x-frame-options", "DENY"),
        ("x-content-type-options", "nosniff"),
        (
            "content-security-policy",
            "default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'",
        ),
    ] {
        res.headers_mut().insert(k, v.parse().unwrap());
    }
    res
}
fn load(file: &str) -> String {
    std::fs::read_to_string(format!(".local/{file}"))
        .expect("run scripts/init-local.sh")
        .trim()
        .to_owned()
}
#[tokio::main(worker_threads = 4)]
async fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let listener = tokio::net::TcpListener::bind(host()).await?;
    let runtime = runtime::Runtime::new()?;
    let production = runtime.production;
    let admin = load("admin");
    if admin.len() != 64 || hex::decode(&admin).is_err() {
        return Err("invalid admin configuration".into());
    }
    let vault = Vault::load(&load("encryption")).ok_or("invalid encryption key")?;
    let password = if production {
        load(if test_mode() {
            "test-runtime-password"
        } else {
            "runtime-password"
        })
    } else {
        load("db.env")
            .lines()
            .find_map(|l| l.strip_prefix("POSTGRES_PASSWORD="))
            .ok_or("missing database password")?
            .to_owned()
    };
    let opts = sqlx::postgres::PgConnectOptions::new()
        .host("127.0.0.1")
        .port(15486)
        .username(if production {
            if test_mode() {
                "mh_test_runtime"
            } else {
                "mh_runtime"
            }
        } else {
            "postgres"
        })
        .options([("statement_timeout", "15000"), ("lock_timeout", "3000")])
        .database(if test_mode() && production {
            "modelharbor_canary_test"
        } else if test_mode() {
            "modelharbor_test"
        } else {
            "modelharbor"
        })
        .password(&password);
    let guard = runtime::guard(&opts).await?;
    let db = sqlx::postgres::PgPoolOptions::new()
        .max_connections(if runtime.limit >= 256 { 32 } else { 10 })
        .acquire_timeout(Duration::from_secs(5))
        .connect_with(opts)
        .await?;
    let mut bases = if production {
        Vec::new()
    } else {
        vec!["http://127.0.0.1:4000/v1".to_string()]
    };
    if !test_mode() && (production || std::path::Path::new(".local/upstreams").exists()) {
        let s = std::fs::read_to_string(".local/upstreams")?;
        for line in s.lines().map(str::trim).filter(|l| !l.is_empty()) {
            if line == qodercn::BASE || providers::native(line) {
                bases.push(line.to_owned());
                continue;
            }
            let u = reqwest::Url::parse(line).map_err(|_| "invalid upstream")?;
            let self_host = reqwest::Url::parse(&format!("http://{}", host()))
                .map_err(|_| "invalid host")?
                .host_str()
                .map(str::to_owned);
            if u.host().is_none()
                || (u.host_str() == Some("127.0.0.1")
                    || u.host_str().map(str::to_owned) == self_host)
                    && u.port() == Some(3416)
            {
                return Err("invalid upstream host".into());
            }
            assert!(
                u.username().is_empty()
                    && u.password().is_none()
                    && u.query().is_none()
                    && u.fragment().is_none()
                    && (u.scheme() == "https"
                        || (u.scheme() == "http" && u.host_str() == Some("127.0.0.1"))),
                "invalid upstream"
            );
            bases.push(line.trim_end_matches('/').to_string());
        }
    }
    if test_mode() {
        bases = vec!["http://127.0.0.1:3419/v1".to_owned()];
    }
    if !production {
        bases.push(qodercn::BASE.into());
        bases.extend(providers::BASES.map(str::to_owned));
    }
    let mut unique = std::collections::HashSet::new();
    bases.retain(|b| unique.insert(b.clone()));
    if bases.is_empty() {
        return Err("no approved upstream configured".into());
    }
    if !production {
        let mut tx = db.begin().await?;
        sqlx::raw_sql(include_str!("../migrations/001.sql"))
            .execute(&mut *tx)
            .await?;
        sqlx::raw_sql(include_str!("../migrations/002.sql"))
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
    }
    runtime::verify(&db, &vault, production).await?;
    sqlx::query("UPDATE requests SET status=598 WHERE status=0")
        .execute(&db)
        .await?;

    let gateway_config = config::load(&db).await.map_err(|_| "load gateway config")?;
    let state = Arc::new(App {
        started: Instant::now(),
        admin,
        db,
        bases,
        sessions: Mutex::default(),
        refresh_locks: Mutex::default(),
        logins: Mutex::default(),
        api_logins: Mutex::default(),
        events: tokio::sync::broadcast::channel(64).0,
        config: tokio::sync::RwLock::new(gateway_config),
        vault,
        runtime,
        pool: Default::default(),
        client: reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(300))
            .build()?,
    });
    if state.bases.iter().any(|b| b == qodercn::BASE) {
        qodercn::backfill(&state);
        dashboard::schedule(&state);
    }
    catalog::schedule(&state);
    scheduler::schedule(&state);
    media::schedule(&state);
    let private = Router::new()
        .route("/admin/gateway", post(admin::gateway))
        .route("/admin/dashboard", get(dashboard::overview))
        .route("/admin/trend", get(dashboard::trend))
        .route("/admin/quota", post(dashboard::sync))
        .route("/admin/drain", post(runtime::drain))
        .route("/admin/data", get(admin::data))
        .route("/admin/change", post(admin::change))
        .route(
            "/admin/publish",
            post(admin::publish).layer(DefaultBodyLimit::max(1024 * 1024)),
        )
        .route("/admin/authorize", post(admin::device))
        .route("/admin/qodercn", post(admin::device))
        .route("/admin/discover", post(catalog::discover))
        .route("/admin/catalog", post(catalog::cached))
        .route("/admin/logout", post(admin::logout))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            admin::require,
        ));
    let api = Router::new()
        .route("/v1/models", get(proxy::models))
        .route("/v1/models/{model}", get(proxy::model))
        .route("/v1/chat/completions", post(proxy::chat))
        .route("/v1/responses", post(proxy::responses))
        .route("/v1/messages", post(proxy::messages))
        .route("/v1/images/generations", any(proxy::images))
        .route("/api/v3/images/generations", any(proxy::images))
        .route("/api/v3/contents/generations/tasks", any(media::video_create))
        .route("/api/v3/contents/generations/tasks/", any(media::video_get_root))
        .route("/api/v3/contents/generations/tasks/{*id}", any(media::video_get))
        .route("/v1/videos", any(media::video_create))
        .route("/v1/videos/", any(media::video_get_root))
        .route("/v1/videos/{*id}", any(media::video_get))
        .layer(DefaultBodyLimit::max(16 * 1024 * 1024));
    let panel = Router::new()
        .route("/api/overview", any(api::overview))
        .route("/api/accounts", any(api::accounts))
        .route("/api/accounts/action", any(api::account_action))
        .route("/api/models", any(api::models))
        .route("/api/login/start", any(api::login_start))
        .route("/api/login/poll", any(api::login_poll))
        .route("/api/import", any(api::import))
        .route("/api/usage", any(api::usage))
        .route("/api/checkin_all", any(api::checkin_all))
        .route("/api/refresh_all_quotas", any(api::refresh_all_quotas))
        .route("/api/publish", any(api::publish))
        .route("/api/settings", any(api::settings))
        .route("/api/requests", any(api::requests))
        .route("/api/live", any(api::live))
        .route("/api/stream/events", any(api::stream_events))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            api::require,
        ))
        .layer(DefaultBodyLimit::max(1024 * 1024));
    let panel = Router::new()
        .route("/api/auth", any(api::auth))
        .merge(panel);
    let app = private
        .route("/admin/login", post(admin::login))
        .layer(DefaultBodyLimit::max(16384))
        .merge(api)
        .merge(panel)
        .route("/livez", get(|| async { StatusCode::NO_CONTENT }))
        .route("/readyz", get(runtime::ready))
        .route("/healthz", get(admin::health))
        .with_state(state)
        .fallback_service(ServeDir::new("web/dist"))
        .method_not_allowed_fallback(method_not_allowed)
        .layer(CatchPanicLayer::custom(panic_response))
        .layer(middleware::from_fn(local));
    println!("ModelHarbor http://{}", host());
    runtime::serve(listener, app, guard).await?;
    Ok(())
}
