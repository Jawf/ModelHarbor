use super::*;
use axum::extract::State;
use sqlx::Row;
use tokio::sync::Semaphore;
static INSPECT: Semaphore = Semaphore::const_new(1);
const EXHAUSTED: &str = "额度已达上限";

pub async fn log(s: &Shared, id: i32, task: &str, automatic: bool, outcome: &str) {
    if sqlx::query("INSERT INTO inspections(account,task,automatic,outcome) VALUES($1,$2,$3,$4)")
        .bind(id)
        .bind(task)
        .bind(automatic)
        .bind(outcome)
        .execute(&s.db)
        .await
        .is_err()
    {
        eprintln!("inspection log write failed");
    }
}

async fn inspect(s: &Shared, id: i32, automatic: bool) -> Result<()> {
    let _permit = INSPECT
        .acquire()
        .await
        .map_err(|_| Error(503, "巡检暂不可用"))?;
    let row=sqlx::query("SELECT a.name,a.secret FROM accounts a JOIN providers p ON p.id=a.provider
        WHERE a.id=$1 AND p.base=$2 AND (NOT $3 OR (a.enabled AND (quota_due IS NULL OR quota_due<=now())))")
        .bind(id).bind(qodercn::BASE).bind(automatic).fetch_optional(&s.db).await?.ok_or(Error(404,"没有待巡检的 Qoder CN 账号"))?;
    let cipher: Vec<u8> = row.get("secret");
    let key = s
        .vault
        .open(
            &format!("{}|{}", qodercn::BASE, row.get::<&str, _>("name")),
            cipher.clone(),
        )
        .ok_or(Error(503, "无法读取凭据"))?;
    let result = qodercn::usage(&key).await;
    let exhausted = result.as_ref().is_ok_and(|v| v["exceeded"] == true);
    let changed=sqlx::query(
        "UPDATE accounts SET quota=coalesce($3,quota),quota_at=CASE WHEN $3 IS NULL THEN quota_at ELSE now() END,
         quota_failed=$3 IS NULL,quota_due=now()+CASE WHEN $3 IS NULL THEN interval '1 hour' ELSE interval '6 hours' END,
         reason=CASE WHEN NOT enabled OR $3 IS NULL THEN reason WHEN $4 THEN '额度已达上限'
                     WHEN reason='额度已达上限' THEN NULL ELSE reason END,
         cooldown=CASE WHEN enabled AND NOT $4 AND $3 IS NOT NULL AND reason='额度已达上限' THEN NULL ELSE cooldown END
         WHERE id=$1 AND secret=$2")
        .bind(id).bind(cipher).bind(result.as_ref().ok()).bind(exhausted).execute(&s.db).await?;
    if changed.rows_affected() == 0 {
        return Err(Error(409, "凭据已变化，请重新同步"));
    }
    if result.is_ok() && !exhausted {
        let _ = sqlx::query("DELETE FROM model_cooldowns WHERE account=$1")
            .bind(id)
            .execute(&s.db)
            .await;
    }
    s.notify();
    log(
        s,
        id,
        "配额巡检",
        automatic,
        if result.is_err() {
            "同步失败"
        } else if exhausted {
            EXHAUSTED
        } else {
            "同步成功"
        },
    )
    .await;
    result
        .map(|_| ())
        .map_err(|_| Error(502, "上游配额同步失败，已保留上次结果"))
}

async fn targets(s: &Shared, automatic: bool) -> Result<Vec<i32>> {
    Ok(sqlx::query_scalar(
        "SELECT a.id FROM accounts a JOIN providers p ON p.id=a.provider WHERE a.enabled
        AND p.base=$1 AND (NOT $2 OR a.quota_due IS NULL OR a.quota_due<=now()) ORDER BY a.id",
    )
    .bind(qodercn::BASE)
    .bind(automatic)
    .fetch_all(&s.db)
    .await?)
}
pub fn schedule(s: &Shared) {
    let state = s.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(if test_mode() { 300 } else { 8 })).await;
        loop {
            if let Ok(ids) = targets(&state, true).await {
                for id in ids {
                    let _ = inspect(&state, id, true).await;
                }
            }
            tokio::time::sleep(Duration::from_secs(900)).await;
        }
    });
}
pub async fn sync(State(s): State<Shared>, Json(v): Json<Value>) -> Result<Json<Value>> {
    if !s.bases.iter().any(|b| b == qodercn::BASE) {
        return Err(Error(403, "供应商未授权"));
    }
    if v.get("id").is_some() {
        inspect(&s, admin::num(&v, "id", i32::MAX as i64)?, false).await?;
        return Ok(Json(json!({"count":1,"failed":0})));
    }
    let ids = targets(&s, false).await?;
    let mut failed = 0;
    for id in &ids {
        if inspect(&s, *id, false).await.is_err() {
            failed += 1
        }
    }
    Ok(Json(json!({"count":ids.len(),"failed":failed})))
}

pub async fn overview(State(s): State<Shared>) -> Result<Json<Value>> {
    let mut value = sqlx::query_scalar::<_, Value>(include_str!("overview.sql"))
        .fetch_one(&s.db)
        .await?;
    value["uptime"] = json!(s.started.elapsed().as_secs());
    value["storage"] = json!(if test_mode() && s.runtime.production {
        "PostgreSQL · modelharbor_canary_test"
    } else if test_mode() {
        "PostgreSQL · modelharbor_test"
    } else {
        "PostgreSQL · modelharbor"
    });
    value["cli"] = json!(test_mode() || qodercn::installed());
    value["adapters"] = json!(test_mode() || providers::installed());
    Ok(Json(value))
}

#[derive(serde::Deserialize)]
pub struct TrendQuery {
    hours: i32,
}
pub async fn trend(
    State(s): State<Shared>,
    axum::extract::Query(q): axum::extract::Query<TrendQuery>,
) -> Result<Json<Value>> {
    let buckets = match q.hours {
        1 => 60,   // 1 minute
        6 => 72,   // 5 minutes
        24 => 96,  // 15 minutes
        168 => 84, // 2 hours
        _ => return Err(Error(400, "不支持的统计时间范围")),
    };
    Ok(Json(
        sqlx::query_scalar::<_, Value>(include_str!("trend.sql"))
            .bind(q.hours)
            .bind(buckets)
            .fetch_one(&s.db)
            .await?,
    ))
}
