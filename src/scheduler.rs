//! Background scheduler ported from ChinaCPA: quota refresh, daily check-in,
//! token keepalive and retention cleanup.
use super::*;
use sqlx::{Row, postgres::PgRow};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex as StdMutex};
use tokio::sync::Mutex as AsyncMutex;

#[derive(Debug, Clone, PartialEq)]
pub struct CheckinResult {
    pub ok: bool,
    pub already: bool,
    pub info: bool,
    pub message: String,
    pub credits_earned: i64,
}

impl CheckinResult {
    pub fn to_json(&self) -> Value {
        let mut v = json!({"ok": self.ok, "message": self.message});
        if self.already {
            v["already"] = json!(true);
        }
        if self.info {
            v["info"] = json!(true);
        }
        if self.credits_earned != 0 {
            v["credits_earned"] = json!(self.credits_earned);
        }
        v
    }
}

struct Flight {
    gate: AsyncMutex<()>,
    result: StdMutex<Option<CheckinResult>>,
}

static FLIGHTS: LazyLock<StdMutex<HashMap<i32, Arc<Flight>>>> =
    LazyLock::new(|| StdMutex::new(HashMap::new()));
static LAST_ATTEMPT: LazyLock<StdMutex<HashMap<i32, String>>> =
    LazyLock::new(|| StdMutex::new(HashMap::new()));

fn contains_hour(hours: &[i64], hour: i64) -> bool {
    hours.contains(&hour)
}

fn clean_message(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.chars().count() > 500 {
        trimmed.chars().take(500).collect()
    } else {
        trimmed.to_owned()
    }
}

fn number(v: &Value) -> Option<f64> {
    v.as_f64().filter(|n| n.is_finite() && *n >= 0.0)
}

fn number_at(obj: &serde_json::Map<String, Value>, key: &str) -> Option<f64> {
    obj.get(key).and_then(number)
}

/// Normalizes native adapter QuotaInfo into a snapshot that also carries the
/// UI fields (`exceeded/percent/total/...`) while keeping Go field names.
pub fn normalize_quota(v: &Value) -> Value {
    let Some(obj) = v.as_object() else {
        return v.clone();
    };
    let mut out = obj.clone();
    let has_go = ["limit", "healthy", "unit", "daily", "requests_used_today"]
        .iter()
        .any(|k| obj.contains_key(*k))
        || obj.contains_key("credits")
        || obj.contains_key("ide_credits")
        || obj.contains_key("work_credits");
    let has_ui = ["exceeded", "percent", "total", "shared", "personal"]
        .iter()
        .any(|k| obj.contains_key(*k));
    if has_go && !has_ui {
        let limit = number_at(obj, "limit").unwrap_or(0.0);
        let remaining = match number_at(obj, "remaining") {
            Some(r) => r,
            None if limit > 0.0 => (limit - number_at(obj, "used").unwrap_or(0.0)).max(0.0),
            None => 0.0,
        };
        let used = match number_at(obj, "used") {
            Some(u) => u,
            None if limit > 0.0 => (limit - remaining).max(0.0),
            None => 0.0,
        };
        let healthy = obj
            .get("healthy")
            .and_then(Value::as_bool)
            .unwrap_or(limit <= 0.0 || remaining > 0.0);
        if !obj.contains_key("used") {
            out.insert("used".into(), json!(used));
        }
        if !obj.contains_key("remaining") {
            out.insert("remaining".into(), json!(remaining));
        }
        if !obj.contains_key("healthy") {
            out.insert("healthy".into(), json!(healthy));
        }
        out.insert("exceeded".into(), json!(!healthy));
        out.insert(
            "total".into(),
            if limit > 0.0 {
                obj.get("limit").cloned().unwrap_or(json!(limit))
            } else {
                Value::Null
            },
        );
        out.insert(
            "percent".into(),
            if limit > 0.0 {
                json!((100.0 * used / limit).clamp(0.0, 100.0))
            } else {
                Value::Null
            },
        );
        out.entry("shared".to_owned()).or_insert_with(|| json!(false));
        out.entry("personal".to_owned()).or_insert_with(|| json!(false));
        out.entry("expires".to_owned()).or_insert(Value::Null);
    } else if has_ui && !has_go {
        let exceeded = obj.get("exceeded").and_then(Value::as_bool).unwrap_or(false);
        let used = number_at(obj, "used").unwrap_or(0.0);
        let remaining = number_at(obj, "remaining").unwrap_or(0.0);
        let total = number_at(obj, "total").unwrap_or(0.0);
        out.entry("limit".to_owned()).or_insert_with(|| json!(total));
        out.entry("used".to_owned()).or_insert_with(|| json!(used));
        out.entry("remaining".to_owned())
            .or_insert_with(|| json!(remaining));
        out.entry("healthy".to_owned())
            .or_insert_with(|| json!(!exceeded));
        out.entry("unit".to_owned())
            .or_insert_with(|| json!("credits"));
    }
    Value::Object(out)
}

pub fn quota_exhausted(q: &Value) -> bool {
    q.get("exceeded").and_then(Value::as_bool) == Some(true)
        || q.get("healthy").and_then(Value::as_bool) == Some(false)
}

fn field<'a>(obj: &'a serde_json::Map<String, Value>, lower: &str, upper: &str) -> Option<&'a Value> {
    obj.get(lower).or_else(|| obj.get(upper))
}

pub fn parse_checkin(v: &Value) -> CheckinResult {
    let root = v.get("checkin").filter(|x| x.is_object()).unwrap_or(v);
    let obj = root.as_object();
    let flag = |lower: &str, upper: &str| {
        obj.and_then(|o| field(o, lower, upper))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    let text = |lower: &str, upper: &str| {
        obj.and_then(|o| field(o, lower, upper))
            .and_then(Value::as_str)
            .map(clean_message)
            .unwrap_or_default()
    };
    let credits = obj
        .and_then(|o| field(o, "credits_earned", "CreditsEarned"))
        .and_then(|c| {
            c.as_i64()
                .or_else(|| c.as_u64().and_then(|n| i64::try_from(n).ok()))
        })
        .unwrap_or(0)
        .max(0);
    CheckinResult {
        ok: flag("ok", "OK"),
        already: flag("already", "Already"),
        info: flag("info", "Info"),
        message: text("message", "Message"),
        credits_earned: credits,
    }
}

fn row_checkin(row: &PgRow) -> CheckinResult {
    CheckinResult {
        ok: row.get::<bool, _>("ok"),
        already: row.get::<bool, _>("already"),
        info: row.get::<bool, _>("info"),
        message: row.get::<String, _>("message"),
        credits_earned: row.get::<i64, _>("credits"),
    }
}

async fn today_checkin(s: &Shared, id: i32) -> sqlx::Result<Option<CheckinResult>> {
    let row = sqlx::query(
        "SELECT ok,already,info,message,credits FROM checkins
         WHERE account=$1 AND created>=date_trunc('day',now())
         ORDER BY id DESC LIMIT 1",
    )
    .bind(id)
    .fetch_optional(&s.db)
    .await?;
    Ok(row.as_ref().map(row_checkin))
}

async fn save_checkin(s: &Shared, id: i32, res: &CheckinResult) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO checkins(account,ok,already,info,message,credits,raw)
         VALUES($1,$2,$3,$4,$5,$6,$7)",
    )
    .bind(id)
    .bind(res.ok)
    .bind(res.already)
    .bind(res.info)
    .bind(&res.message)
    .bind(res.credits_earned)
    .bind(res.to_json())
    .execute(&s.db)
    .await?;
    s.notify();
    Ok(())
}

async fn mark_auth_failed(s: &Shared, id: i32) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE accounts SET enabled=false,reason='授权异常',needs_relogin=true,
         cooldown=now()+interval '30 minutes' WHERE id=$1",
    )
    .bind(id)
    .execute(&s.db)
    .await?;
    s.notify();
    Ok(())
}

async fn quota_row(s: &Shared, id: i32) -> Result<PgRow> {
    sqlx::query(
        "SELECT a.id,a.name,a.secret,a.enabled,p.base
         FROM accounts a JOIN providers p ON p.id=a.provider WHERE a.id=$1",
    )
    .bind(id)
    .fetch_optional(&s.db)
    .await?
    .ok_or(Error(404, "账号不存在"))
}

async fn store_quota_failure(s: &Shared, id: i32, automatic: bool) {
    let _ = sqlx::query(
        "UPDATE accounts SET quota_failed=true,quota_due=now()+interval '1 hour' WHERE id=$1",
    )
    .bind(id)
    .execute(&s.db)
    .await;
    dashboard::log(s, id, "配额巡检", automatic, "同步失败").await;
    s.notify();
}

async fn store_quota_success(s: &Shared, id: i32, quota: &Value, automatic: bool) {
    let exhausted = quota_exhausted(quota);
    if sqlx::query(
        "UPDATE accounts SET quota=$2,quota_at=now(),quota_due=now()+interval '6 hours',
         quota_failed=false,
         reason=CASE WHEN NOT enabled THEN reason WHEN $3 THEN '额度已达上限'
                     WHEN reason='额度已达上限' THEN NULL ELSE reason END,
         cooldown=CASE WHEN enabled AND NOT $3 AND reason='额度已达上限' THEN NULL ELSE cooldown END
         WHERE id=$1",
    )
    .bind(id)
    .bind(quota)
    .bind(exhausted)
    .execute(&s.db)
    .await
    .is_err()
    {
        eprintln!("quota update failed");
    }
    if !exhausted {
        let _ = sqlx::query("DELETE FROM model_cooldowns WHERE account=$1")
            .bind(id)
            .execute(&s.db)
            .await;
    }
    s.notify();
    dashboard::log(
        s,
        id,
        "配额巡检",
        automatic,
        if exhausted { "额度已达上限" } else { "同步成功" },
    )
    .await;
}

/// Refreshes one account's quota. Failures keep the previous snapshot.
pub async fn refresh_quota(s: &Shared, id: i32, automatic: bool) -> Result<Value> {
    let row = quota_row(s, id).await?;
    let name = row.get::<String, _>("name");
    let cipher: Vec<u8> = row.get("secret");
    let base = row.get::<String, _>("base");
    let key = match s.vault.open(&format!("{base}|{name}"), cipher) {
        Some(key) => key,
        None => {
            store_quota_failure(s, id, automatic).await;
            return Err(Error(503, "无法读取凭据"));
        }
    };
    let result: Result<Value> = if base == qodercn::BASE {
        match qodercn::usage(&key).await {
            Ok(q) if q.get("unsupported").and_then(Value::as_bool) == Some(true) => {
                dashboard::log(s, id, "配额巡检", automatic, "不支持").await;
                return Err(Error(400, "该平台不支持额度同步"));
            }
            Ok(q) => Ok(q),
            Err(err) => Err(err),
        }
    } else if providers::native(&base) {
        let cfg = s.config.read().await.clone();
        let extra = match config::provider_extra(&s.db, id, &cfg, None, false).await {
            Ok(extra) => extra,
            Err(_) => {
                store_quota_failure(s, id, automatic).await;
                return Err(Error(503, "数据库请求失败"));
            }
        };
        match providers::op_detailed(s, &row, &key, "quota", 30, Some(&extra)).await {
            Ok(v) if v.get("unsupported").and_then(Value::as_bool) == Some(true) => {
                dashboard::log(s, id, "配额巡检", automatic, "不支持").await;
                return Err(Error(400, "该平台不支持额度同步"));
            }
            Ok(v) => {
                let q = v.get("quota").cloned().unwrap_or(Value::Null);
                if q.is_object() {
                    Ok(normalize_quota(&q))
                } else {
                    Err(Error(502, "服务商未返回有效额度结果"))
                }
            }
            Err((_, _, _)) => Err(Error(502, "上游配额同步失败，已保留上次结果")),
        }
    } else {
        dashboard::log(s, id, "配额巡检", automatic, "不支持").await;
        return Err(Error(400, "该平台不支持额度同步"));
    };
    match result {
        Ok(q) => {
            store_quota_success(s, id, &q, automatic).await;
            Ok(q)
        }
        Err(_) => {
            store_quota_failure(s, id, automatic).await;
            Err(Error(502, "上游配额同步失败，已保留上次结果"))
        }
    }
}

pub async fn refresh_all_quotas(s: &Shared, automatic: bool) {
    let ids: Result<Vec<i32>> =
        sqlx::query_scalar("SELECT a.id FROM accounts a WHERE a.enabled ORDER BY a.id")
            .fetch_all(&s.db)
            .await
            .map_err(Error::from);
    let Ok(ids) = ids else {
        return;
    };
    for id in ids {
        let _ = refresh_quota(s, id, automatic).await;
    }
}

async fn execute_checkin(s: &Shared, id: i32) -> Result<CheckinResult> {
    let row = quota_row(s, id).await?;
    if let Some(today) = today_checkin(s, id).await? {
        if today.ok || today.already {
            return Ok(today);
        }
    }
    let name = row.get::<String, _>("name");
    let cipher: Vec<u8> = row.get("secret");
    let base = row.get::<String, _>("base");
    let mut res = if base == qodercn::BASE || !providers::native(&base) {
        if base == qodercn::BASE {
            CheckinResult {
                ok: false,
                already: false,
                info: true,
                message: "该平台无每日签到".into(),
                credits_earned: 0,
            }
        } else {
            CheckinResult {
                ok: false,
                already: false,
                info: false,
                message: "未知平台".into(),
                credits_earned: 0,
            }
        }
    } else {
        match s.vault.open(&format!("{base}|{name}"), cipher) {
            None => CheckinResult {
                ok: false,
                already: false,
                info: false,
                message: "无法读取凭据".into(),
                credits_earned: 0,
            },
            Some(key) => {
                let cfg = s.config.read().await.clone();
                let extra =
                    config::provider_extra(&s.db, id, &cfg, None, cfg.schedule.tasks_enabled).await;
                match extra {
                    Err(_) => CheckinResult {
                        ok: false,
                        already: false,
                        info: false,
                        message: "读取任务配置失败".into(),
                        credits_earned: 0,
                    },
                    Ok(extra) => {
                        match providers::op_detailed(s, &row, &key, "checkin", 75, Some(&extra))
                            .await
                        {
                            Ok(v) => {
                                if v.get("unsupported").and_then(Value::as_bool) == Some(true) {
                                    CheckinResult {
                                        ok: false,
                                        already: false,
                                        info: true,
                                        message: "该平台无每日签到".into(),
                                        credits_earned: 0,
                                    }
                                } else if v.get("checkin").is_some_and(Value::is_object) {
                                    let mut parsed = parse_checkin(&v);
                                    if parsed.message.is_empty()
                                        && !parsed.ok
                                        && !parsed.already
                                        && !parsed.info
                                    {
                                        parsed.message = "平台未返回签到结果".into();
                                    }
                                    parsed
                                } else {
                                    CheckinResult {
                                        ok: false,
                                        already: false,
                                        info: false,
                                        message: "平台未返回签到结果".into(),
                                        credits_earned: 0,
                                    }
                                }
                            }
                            Err((status, message, _)) => {
                                if status == 401 || status == 403 {
                                    let _ = mark_auth_failed(s, id).await;
                                }
                                let mut text = clean_message(&message);
                                if text.is_empty() {
                                    text = if status == 401 || status == 403 {
                                        "服务商授权已失效，请轮换凭据".into()
                                    } else {
                                        "签到失败".into()
                                    };
                                }
                                CheckinResult {
                                    ok: false,
                                    already: false,
                                    info: false,
                                    message: text,
                                    credits_earned: 0,
                                }
                            }
                        }
                    }
                }
            }
        }
    };
    if res.message.is_empty() && (res.ok || res.already) {
        res.message = "签到成功".into();
    }
    save_checkin(s, id, &res).await?;
    if res.ok || res.already || res.info {
        let state = s.clone();
        tokio::spawn(async move {
            let _ = refresh_quota(&state, id, true).await;
        });
    }
    Ok(res)
}

/// Runs (or joins) a single account's daily check-in.
pub async fn checkin_account(s: &Shared, id: i32) -> Result<Value> {
    loop {
        let (flight, waiter) = {
            let mut map = FLIGHTS.lock().unwrap();
            if let Some(existing) = map.get(&id) {
                (existing.clone(), true)
            } else {
                let flight = Arc::new(Flight {
                    gate: AsyncMutex::new(()),
                    result: StdMutex::new(None),
                });
                map.insert(id, flight.clone());
                (flight, false)
            }
        };
        let gate = flight.gate.lock().await;
        if waiter {
            if let Some(result) = flight.result.lock().unwrap().clone() {
                return Ok(result.to_json());
            }
            drop(gate);
            continue;
        }
        let outcome = execute_checkin(s, id).await;
        match outcome {
            Ok(res) => {
                *flight.result.lock().unwrap() = Some(res.clone());
                let mut map = FLIGHTS.lock().unwrap();
                if map.get(&id).is_some_and(|f| Arc::ptr_eq(f, &flight)) {
                    map.remove(&id);
                }
                drop(map);
                drop(gate);
                return Ok(res.to_json());
            }
            Err(err) => {
                let mut map = FLIGHTS.lock().unwrap();
                if map.get(&id).is_some_and(|f| Arc::ptr_eq(f, &flight)) {
                    map.remove(&id);
                }
                drop(map);
                drop(gate);
                return Err(err);
            }
        }
    }
}

pub async fn run_all_checkins(s: &Shared) {
    let ids: Result<Vec<i32>> = sqlx::query_scalar(
        "SELECT id FROM accounts WHERE enabled AND NOT needs_relogin ORDER BY id",
    )
    .fetch_all(&s.db)
    .await
    .map_err(Error::from);
    let Ok(ids) = ids else {
        return;
    };
    for id in ids {
        let _ = checkin_account(s, id).await;
    }
}

pub fn spawn_all_checkins(s: &Shared) {
    let state = s.clone();
    tokio::spawn(async move { run_all_checkins(&state).await });
}

pub fn spawn_refresh_all_quotas(s: &Shared) {
    let state = s.clone();
    tokio::spawn(async move { refresh_all_quotas(&state, false).await });
}

async fn tick_checkins(s: &Shared) {
    let slot: Result<String> = sqlx::query_scalar("SELECT to_char(now(),'YYYY-MM-DD:HH24')")
        .fetch_one(&s.db)
        .await
        .map_err(Error::from);
    let Ok(slot) = slot else {
        return;
    };
    let ids: Result<Vec<i32>> = sqlx::query_scalar(
        "SELECT a.id FROM accounts a WHERE a.enabled AND NOT a.needs_relogin
         AND NOT COALESCE((
             SELECT c.ok OR c.already OR c.info FROM checkins c
             WHERE c.account=a.id AND c.created>=date_trunc('day',now())
             ORDER BY c.id DESC LIMIT 1
         ),false)
         ORDER BY a.id",
    )
    .fetch_all(&s.db)
    .await
    .map_err(Error::from);
    let Ok(ids) = ids else {
        return;
    };
    let mut attempts = LAST_ATTEMPT.lock().unwrap();
    attempts.retain(|_, value| value == &slot);
    let mut due = Vec::new();
    for id in ids {
        if attempts.get(&id) == Some(&slot) {
            continue;
        }
        attempts.insert(id, slot.clone());
        due.push(id);
    }
    drop(attempts);
    for id in due {
        let state = s.clone();
        tokio::spawn(async move {
            let _ = checkin_account(&state, id).await;
        });
    }
}

/// Refreshes (or validates) one account's credentials.
pub async fn refresh_token_account(s: &Shared, id: i32) -> Result<Value> {
    let row = quota_row(s, id).await?;
    let name = row.get::<String, _>("name");
    let cipher: Vec<u8> = row.get("secret");
    let base = row.get::<String, _>("base");
    if !providers::native(&base) {
        return Ok(json!({"ok":true,"changed":false,"expires_at":0}));
    }
    let old_key = s
        .vault
        .open(&format!("{base}|{name}"), cipher)
        .ok_or(Error(503, "无法读取凭据"))?;
    let old_account: Option<Value> = serde_json::from_str(&old_key).ok();
    let key = old_key.clone();
    providers::op_detailed(s, &row, &key, "refresh", 30, None)
        .await
        .map_err(|(status, _, _)| {
            if status == 401 || status == 403 {
                Error(403, "凭据刷新失败")
            } else {
                Error(502, "凭据刷新失败")
            }
        })?;
    let current: Vec<u8> = sqlx::query_scalar("SELECT secret FROM accounts WHERE id=$1")
        .bind(id)
        .fetch_optional(&s.db)
        .await?
        .ok_or(Error(404, "账号不存在"))?;
    let new_key = s
        .vault
        .open(&format!("{base}|{name}"), current)
        .unwrap_or(key);
    let new_account: Option<Value> = serde_json::from_str(&new_key).ok();
    let changed = old_account != new_account;
    let expires_at = new_account
        .as_ref()
        .and_then(|a| a.get("expires_at"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    Ok(json!({"ok":true,"changed":changed,"expires_at":expires_at}))
}

pub async fn run_token_keepalive(s: &Shared) {
    let rows = sqlx::query(
        "SELECT a.id,p.base FROM accounts a JOIN providers p ON p.id=a.provider
         WHERE a.enabled ORDER BY a.id",
    )
    .fetch_all(&s.db)
    .await;
    let Ok(rows) = rows else {
        return;
    };
    for row in rows {
        let id: i32 = row.get("id");
        let base: String = row.get("base");
        if providers::native(&base) {
            let _ = refresh_token_account(s, id).await;
        }
    }
}

pub async fn cleanup(s: &Shared) {
    let days = { s.config.read().await.request_log_days.clamp(1, 3650) };
    let _ = sqlx::query("DELETE FROM requests WHERE started < now() - make_interval(days => $1)")
        .bind(days as i32)
        .execute(&s.db)
        .await;
    let _ = sqlx::query("DELETE FROM audit WHERE created < now() - make_interval(days => $1)")
        .bind(days as i32)
        .execute(&s.db)
        .await;
    let _ = sqlx::query(
        "DELETE FROM inspections WHERE created < now() - make_interval(days => $1)",
    )
    .bind(days as i32)
    .execute(&s.db)
    .await;
    let _ = sqlx::query("DELETE FROM checkins WHERE created < now() - interval '7 days'")
        .execute(&s.db)
        .await;
    let _ = sqlx::query("DELETE FROM model_cooldowns WHERE until <= now()")
        .execute(&s.db)
        .await;
}

pub fn schedule(s: &Shared) {
    let state = s.clone();
    tokio::spawn(async move {
        let _ = cleanup(&state).await;
        if test_mode() {
            tokio::time::sleep(Duration::from_secs(300)).await;
        }
        let _ = refresh_all_quotas(&state, true).await;
        let checkin_enabled = state.config.read().await.schedule.checkin_enabled;
        if checkin_enabled {
            tick_checkins(&state).await;
        }
        let mut last_quota = Some(Instant::now());
        let mut last_token_day: Option<String> = None;
        let mut last_cleanup = Instant::now();
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            let time: Result<(String, i64, String)> = sqlx::query_as(
                "SELECT to_char(now(),'YYYY-MM-DD:HH24'),
                        extract(hour from now())::bigint,
                        to_char(now(),'YYYY-MM-DD')",
            )
            .fetch_one(&state.db)
            .await
            .map_err(Error::from);
            let Ok((_slot, hour, day)) = time else {
                continue;
            };
            let schedule_cfg = state.config.read().await.schedule.clone();
            if last_cleanup.elapsed() >= Duration::from_secs(6 * 3600) {
                last_cleanup = Instant::now();
                cleanup(&state).await;
            }
            let quota_interval =
                Duration::from_secs((schedule_cfg.quota_refresh_minutes.max(1) as u64) * 60);
            if last_quota.map_or(true, |t| t.elapsed() >= quota_interval) {
                last_quota = Some(Instant::now());
                refresh_all_quotas(&state, true).await;
            }
            if schedule_cfg.checkin_enabled && contains_hour(&schedule_cfg.checkin_hours, hour) {
                tick_checkins(&state).await;
            }
            if last_token_day.as_deref() != Some(day.as_str())
                && contains_hour(&schedule_cfg.token_refresh_hours, hour)
            {
                last_token_day = Some(day);
                let keepalive = state.clone();
                tokio::spawn(async move { run_token_keepalive(&keepalive).await });
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hour_windows() {
        assert!(contains_hour(&[9, 21], 9));
        assert!(contains_hour(&[9, 21], 21));
        assert!(!contains_hour(&[9, 21], 10));
        assert!(!contains_hour(&[], 0));
    }

    #[test]
    fn checkin_parsing_variants() {
        let lower = parse_checkin(&json!({
            "ok": true, "already": true, "info": false,
            "message": " 今日已签 ", "credits_earned": 12
        }));
        assert!(lower.ok && lower.already && !lower.info);
        assert_eq!(lower.message, "今日已签");
        assert_eq!(lower.credits_earned, 12);
        let wrapped = parse_checkin(&json!({
            "checkin": {"OK": true, "Already": false, "Message": "claimed", "CreditsEarned": 5}
        }));
        assert!(wrapped.ok);
        assert_eq!(wrapped.message, "claimed");
        assert_eq!(wrapped.credits_earned, 5);
        let info = parse_checkin(&json!({"ok": false, "info": true, "message": "该平台无每日签到"}));
        assert!(info.info && !info.ok);
        let empty = parse_checkin(&json!({}));
        assert!(!empty.ok && !empty.already && !empty.info);
        assert_eq!(empty.message, "");
        assert_eq!(empty.credits_earned, 0);
        let neg = parse_checkin(&json!({"credits_earned": -3, "message": "bad\u{0}line"}));
        assert_eq!(neg.credits_earned, 0);
        assert_eq!(neg.message, "badline");
    }

    #[test]
    fn checkin_json_omits_empty_flags() {
        let v = CheckinResult {
            ok: true,
            already: false,
            info: false,
            message: "x".into(),
            credits_earned: 0,
        }
        .to_json();
        assert_eq!(v["ok"], true);
        assert!(v.get("already").is_none());
        assert!(v.get("info").is_none());
        assert!(v.get("credits_earned").is_none());
        let v = CheckinResult {
            ok: false,
            already: false,
            info: true,
            message: "说明".into(),
            credits_earned: 7,
        }
        .to_json();
        assert_eq!(v["info"], true);
        assert_eq!(v["credits_earned"], 7);
    }

    #[test]
    fn quota_normalizes_go_shape() {
        let q = normalize_quota(&json!({
            "provider":"workbuddy","uid":"u","used":10,"limit":100,"remaining":90,
            "unit":"credits","daily":true,"healthy":true
        }));
        assert_eq!(q["used"], 10);
        assert_eq!(q["remaining"], 90);
        assert_eq!(q["total"], 100);
        assert_eq!(q["exceeded"], false);
        assert_eq!(q["percent"], 10.0);
        assert_eq!(q["healthy"], true);
        assert_eq!(q["shared"], false);
        assert!(q.get("expires").is_some());
    }

    #[test]
    fn quota_derives_and_marks_exhausted() {
        let q = normalize_quota(&json!({
            "used":100,"limit":100,"remaining":0,"healthy":false
        }));
        assert!(quota_exhausted(&q));
        assert_eq!(q["exceeded"], true);
        assert_eq!(q["percent"], 100.0);
        let derived = normalize_quota(&json!({"used":25,"limit":100}));
        assert_eq!(derived["remaining"], 75.0);
        assert_eq!(derived["healthy"], true);
        assert_eq!(derived["percent"], 25.0);
        let unknown = normalize_quota(&json!({"remaining":5,"limit":0,"healthy":true}));
        assert_eq!(unknown["total"], Value::Null);
        assert_eq!(unknown["percent"], Value::Null);
        assert_eq!(unknown["exceeded"], false);
        assert!(!quota_exhausted(&unknown));
        let ui = normalize_quota(&json!({
            "exceeded":true,"percent":50,"total":10,"remaining":5,"used":5,
            "shared":true,"personal":true,"expires":123
        }));
        assert_eq!(ui["exceeded"], true);
        assert!(quota_exhausted(&ui));
        assert_eq!(ui["total"], 10);
        assert_eq!(ui["shared"], true);
        assert_eq!(ui["healthy"], false);
    }

    #[test]
    fn quota_handles_non_objects_and_invalid_numbers() {
        assert_eq!(normalize_quota(&json!("x")), json!("x"));
        let q = normalize_quota(&json!({"used":-1,"limit":"bad","remaining":3}));
        assert_eq!(q["remaining"], 3);
        assert_eq!(q["total"], Value::Null);
        assert_eq!(q["exceeded"], false);
    }

    #[test]
    fn message_sanitization() {
        assert_eq!(clean_message("  ok\n"), "ok");
        assert_eq!(clean_message("a\r\nb"), "a\nb");
        let long = "x".repeat(600);
        assert_eq!(clean_message(&long).chars().count(), 500);
    }
}
