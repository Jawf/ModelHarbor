use super::*;
use sqlx::Row;
use std::collections::HashMap;

#[derive(Debug, Clone)]
pub struct Schedule {
    pub checkin_hours: Vec<i64>,
    pub checkin_enabled: bool,
    pub tasks_enabled: bool,
    pub quota_refresh_minutes: i64,
    pub token_refresh_hours: Vec<i64>,
}

#[derive(Debug, Clone)]
pub struct GatewayConfig {
    pub schedule: Schedule,
    pub qwen_daily_limit: i64,
    pub doubao_image_limit: i64,
    pub doubao_video_limit: i64,
    pub usd_cny: f64,
    pub model_aliases: HashMap<String, String>,
    pub request_log_days: i64,
    pub keepalive_seconds: i64,
    pub published_usd_cny: f64,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self {
            schedule: Schedule {
                checkin_hours: vec![9, 21],
                checkin_enabled: true,
                tasks_enabled: true,
                quota_refresh_minutes: 10,
                token_refresh_hours: vec![3],
            },
            qwen_daily_limit: 2000,
            doubao_image_limit: 50,
            doubao_video_limit: 10,
            usd_cny: 7.1,
            model_aliases: HashMap::new(),
            request_log_days: 90,
            keepalive_seconds: 60,
            published_usd_cny: 0.0,
        }
    }
}

impl GatewayConfig {
    pub fn normalize(&mut self) {
        if self.schedule.checkin_hours.is_empty() {
            self.schedule.checkin_hours = vec![9, 21];
        }
        if self.schedule.quota_refresh_minutes <= 0 {
            self.schedule.quota_refresh_minutes = 10;
        }
        if self.qwen_daily_limit <= 0 {
            self.qwen_daily_limit = 2000;
        }
        if self.doubao_image_limit <= 0 {
            self.doubao_image_limit = 50;
        }
        if self.doubao_video_limit <= 0 {
            self.doubao_video_limit = 10;
        }
        if self.usd_cny <= 0.0 {
            self.usd_cny = 7.1;
        }
        if self.request_log_days <= 0 {
            self.request_log_days = 90;
        }
    }

    pub fn effective_usd_cny(&self) -> f64 {
        if self.published_usd_cny > 0.0 {
            self.published_usd_cny
        } else if self.usd_cny > 0.0 {
            self.usd_cny
        } else {
            7.1
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "schedule": {
                "checkin_hours": self.schedule.checkin_hours,
                "checkin_enabled": self.schedule.checkin_enabled,
                "tasks_enabled": self.schedule.tasks_enabled,
                "quota_refresh_minutes": self.schedule.quota_refresh_minutes,
                "token_refresh_hours": self.schedule.token_refresh_hours,
            },
            "qwen_daily_limit": self.qwen_daily_limit,
            "doubao_image_limit": self.doubao_image_limit,
            "doubao_video_limit": self.doubao_video_limit,
            "usd_cny": self.usd_cny,
            "model_aliases": self.model_aliases,
            "request_log_days": self.request_log_days,
            "keepalive_seconds": self.keepalive_seconds,
        })
    }

    /// Applies panel-editable fields from a JSON object, rejecting invalid
    /// values before they reach the database.
    pub fn patch(&mut self, v: &Value) -> Result<()> {
        let obj = v.as_object().ok_or(Error(400, "配置格式无效"))?;
        for (key, val) in obj {
            match key.as_str() {
                "schedule" => {
                    let s = val.as_object().ok_or(Error(400, "schedule 格式无效"))?;
                    if let Some(hours) = s.get("checkin_hours") {
                        self.schedule.checkin_hours = parse_hours(hours)?;
                    }
                    if let Some(b) = s.get("checkin_enabled") {
                        self.schedule.checkin_enabled =
                            b.as_bool().ok_or(Error(400, "checkin_enabled 需要布尔值"))?;
                    }
                    if let Some(b) = s.get("tasks_enabled") {
                        self.schedule.tasks_enabled =
                            b.as_bool().ok_or(Error(400, "tasks_enabled 需要布尔值"))?;
                    }
                    if let Some(n) = s.get("quota_refresh_minutes") {
                        let n = n.as_i64().filter(|n| (1..=1440).contains(n)).ok_or(Error(
                            400,
                            "quota_refresh_minutes 超出范围",
                        ))?;
                        self.schedule.quota_refresh_minutes = n;
                    }
                    if let Some(hours) = s.get("token_refresh_hours") {
                        self.schedule.token_refresh_hours = parse_hours(hours)?;
                    }
                }
                "qwen_daily_limit" => {
                    self.qwen_daily_limit = val
                        .as_i64()
                        .filter(|n| (1..=1_000_000).contains(n))
                        .ok_or(Error(400, "qwen_daily_limit 超出范围"))?;
                }
                "doubao_image_limit" => {
                    self.doubao_image_limit = val
                        .as_i64()
                        .filter(|n| (1..=100_000).contains(n))
                        .ok_or(Error(400, "doubao_image_limit 超出范围"))?;
                }
                "doubao_video_limit" => {
                    self.doubao_video_limit = val
                        .as_i64()
                        .filter(|n| (1..=100_000).contains(n))
                        .ok_or(Error(400, "doubao_video_limit 超出范围"))?;
                }
                "usd_cny" => {
                    self.usd_cny = val
                        .as_f64()
                        .filter(|n| (0.0..=1000.0).contains(n) && *n > 0.0)
                        .ok_or(Error(400, "usd_cny 超出范围"))?;
                }
                "model_aliases" => {
                    let m = val.as_object().ok_or(Error(400, "model_aliases 格式无效"))?;
                    let mut out = HashMap::new();
                    for (k, v) in m {
                        let target = v
                            .as_str()
                            .map(str::trim)
                            .filter(|s| !s.is_empty() && s.len() <= 128)
                            .ok_or(Error(400, "model_aliases 目标无效"))?;
                        if k.is_empty() || k.len() > 128 {
                            return Err(Error(400, "model_aliases 别名无效"));
                        }
                        out.insert(k.clone(), target.to_owned());
                    }
                    self.model_aliases = out;
                }
                "request_log_days" => {
                    self.request_log_days = val
                        .as_i64()
                        .filter(|n| (1..=3650).contains(n))
                        .ok_or(Error(400, "request_log_days 超出范围"))?;
                }
                "keepalive_seconds" => {
                    self.keepalive_seconds = val
                        .as_i64()
                        .filter(|n| (5..=3600).contains(n))
                        .ok_or(Error(400, "keepalive_seconds 超出范围"))?;
                }
                _ => {}
            }
        }
        self.normalize();
        Ok(())
    }
}

fn parse_hours(v: &Value) -> Result<Vec<i64>> {
    let list = v.as_array().ok_or(Error(400, "小时列表格式无效"))?;
    let mut out = Vec::new();
    for h in list {
        let n = h
            .as_i64()
            .filter(|n| (0..=23).contains(n))
            .ok_or(Error(400, "小时必须在 0..23"))?;
        if !out.contains(&n) {
            out.push(n);
        }
    }
    if out.is_empty() {
        return Err(Error(400, "小时列表不能为空"));
    }
    Ok(out)
}

pub async fn load(db: &PgPool) -> Result<GatewayConfig> {
    let mut cfg = GatewayConfig::default();
    if let Some(value) = sqlx::query_scalar::<_, Value>(
        "SELECT value FROM settings WHERE key='gateway'",
    )
    .fetch_optional(db)
    .await?
    {
        let _ = cfg.patch(&value);
    }
    if let Some(value) = sqlx::query_scalar::<_, f64>(
        "SELECT COALESCE((value #>> '{}')::double precision, 0) FROM settings WHERE key='pub_usd_cny'",
    )
    .fetch_optional(db)
    .await?
    {
        cfg.published_usd_cny = value.max(0.0);
    }
    let aliases = sqlx::query("SELECT alias,target FROM model_aliases")
        .fetch_all(db)
        .await?;
    for row in aliases {
        let alias: String = row.get(0);
        let target: String = row.get(1);
        cfg.model_aliases.insert(alias, target);
    }
    cfg.normalize();
    Ok(cfg)
}

#[derive(Debug, Clone, Copy)]
pub struct Price {
    pub input: f64,
    pub output: f64,
    pub cache: f64,
    pub per_call: f64,
    pub usd_cny: f64,
}

/// Published-model price takes precedence; otherwise fall back to the built-in
/// per-million-token table used by the Go gateway, then 0 for unknown models.
pub fn price_for(
    model: &str,
    published: Option<&Value>,
    usd_cny: f64,
    pub_rate: f64,
) -> Price {
    if let Some(p) = published {
        let usd = p.get("pricing").unwrap_or(p);
        let embedded = usd["usd_cny"]
            .as_f64()
            .or_else(|| p["usd_cny"].as_f64())
            .filter(|r| *r > 0.0);
        let rate = if pub_rate > 0.0 {
            pub_rate
        } else if let Some(r) = embedded {
            r
        } else if usd_cny > 0.0 {
            usd_cny
        } else {
            7.1
        };
        return Price {
            input: usd["input"].as_f64().unwrap_or(0.0),
            output: usd["output"].as_f64().unwrap_or(0.0),
            cache: usd["cache"].as_f64().unwrap_or(0.0),
            per_call: usd["per_call"].as_f64().unwrap_or(0.0),
            usd_cny: rate,
        };
    }
    let name = normalize_model(model);
    let (input, output, cache) = match name.as_str() {
        "qwen3-coder-plus" => (0.002, 0.006, 0.0),
        "qwen3-coder-flash" => (0.0005, 0.002, 0.0),
        "qwen3-max" => (0.0018, 0.0072, 0.0),
        "qwen3-plus" => (0.0004, 0.0012, 0.0),
        "glm-5.2" | "glm-5.3" | "deepseek-v4.1" | "kimi-k3" => (0.002, 0.008, 0.0),
        _ => (0.0, 0.0, 0.0),
    };
    Price {
        input,
        output,
        cache,
        per_call: 0.0,
        usd_cny: if usd_cny > 0.0 { usd_cny } else { 7.1 },
    }
}

pub fn normalize_model(model: &str) -> String {
    let m = model.trim().to_ascii_lowercase();
    match m.split_once(':') {
        Some((_, rest)) => rest.to_owned(),
        None => m,
    }
}

/// Cost in CNY. `prompt` and `cached` are token counts; `calls` is the
/// per-call media count (images/videos).
pub fn cost_cny(
    model: &str,
    prompt: i64,
    completion: i64,
    cached: i64,
    calls: i64,
    published: Option<&Value>,
    usd_cny: f64,
) -> f64 {
    let p = price_for(model, published, usd_cny, 0.0);
    let prompt = prompt.max(0);
    let completion = completion.max(0);
    let cached = cached.max(0).min(prompt);
    let fresh = prompt - cached;
    let cache_rate = if p.cache > 0.0 { p.cache } else { p.input };
    let usd = fresh as f64 / 1_000_000.0 * p.input
        + cached as f64 / 1_000_000.0 * cache_rate
        + completion as f64 / 1_000_000.0 * p.output
        + calls.max(0) as f64 * p.per_call;
    usd * p.usd_cny
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_patch() {
        let mut c = GatewayConfig::default();
        assert_eq!(c.qwen_daily_limit, 2000);
        assert_eq!(c.doubao_image_limit, 50);
        assert_eq!(c.doubao_video_limit, 10);
        c.patch(&json!({
            "schedule": {"checkin_hours": [8, 20], "checkin_enabled": false},
            "qwen_daily_limit": 123,
            "model_aliases": {"gpt-x": "qwen:qwen3-coder-plus"}
        }))
        .unwrap();
        assert_eq!(c.schedule.checkin_hours, vec![8, 20]);
        assert!(!c.schedule.checkin_enabled);
        assert_eq!(c.qwen_daily_limit, 123);
        assert_eq!(c.model_aliases["gpt-x"], "qwen:qwen3-coder-plus");
        assert!(c.patch(&json!({"qwen_daily_limit": 0})).is_err());
        assert!(c.patch(&json!({"schedule": {"checkin_hours": [24]}})).is_err());
        assert!(c.patch(&json!({"model_aliases": {"a": ""}})).is_err());
    }

    #[test]
    fn pricing_cache_and_published() {
        // 1M input + 1M output on qwen3-plus at 7.1
        let c = cost_cny("qwen3-plus", 1_000_000, 1_000_000, 0, 0, None, 7.1);
        assert!((c - (0.0004 + 0.0012) * 7.1).abs() < 1e-9);
        // cached tokens billed at input rate when cache price is absent
        let a = cost_cny("qwen3-plus", 1_000_000, 0, 0, 0, None, 7.1);
        let b = cost_cny("qwen3-plus", 1_000_000, 0, 500_000, 0, None, 7.1);
        assert!((a - b).abs() < 1e-12);
        // published model with 3 USD/CNY and per-call price
        let pubv = json!({"pricing": {"input": 1.0, "output": 2.0, "cache": 0.5, "per_call": 0.2}});
        let p = price_for("foo", Some(&pubv), 7.1, 3.0);
        assert_eq!(p.usd_cny, 3.0);
        let c = cost_cny("foo", 1_000_000, 1_000_000, 1_000_000, 2, Some(&pubv), 7.1);
        assert!((c - (0.5 + 2.0 + 0.4) * 7.1).abs() < 1e-9);
        let pubv3 = json!({"usd_cny": 3.0, "pricing": {"input": 1.0, "output": 2.0, "cache": 0.5, "per_call": 0.2}});
        let c = cost_cny("foo", 1_000_000, 1_000_000, 1_000_000, 2, Some(&pubv3), 7.1);
        assert!((c - (0.5 + 2.0 + 0.4) * 3.0).abs() < 1e-9);
        assert_eq!(cost_cny("unknown", 1000, 1000, 0, 0, None, 7.1), 0.0);
        assert_eq!(normalize_model("Qwen:qwen3-plus "), "qwen3-plus");
    }
}

/// Build the extra JSON merged into adapter IPC requests: configured local
/// limits, the account's persisted daily counters, and attribution hints.
pub async fn provider_extra(
    db: &PgPool,
    account: i32,
    cfg: &GatewayConfig,
    session_key: Option<&str>,
    tasks_enabled: bool,
) -> sqlx::Result<Value> {
    let day: String = sqlx::query_scalar("SELECT CURRENT_DATE::text")
        .fetch_one(db)
        .await?;
    let rows = sqlx::query(
        "SELECT kind,model,count FROM account_counters WHERE account=$1 AND day=CURRENT_DATE",
    )
    .bind(account)
    .fetch_all(db)
    .await?;
    let (mut chats, mut images, mut videos) = (0i64, 0i64, 0i64);
    let mut by_model = serde_json::Map::new();
    for row in rows {
        let kind: String = row.get(0);
        let model: String = row.get(1);
        let count: i64 = row.get(2);
        match kind.as_str() {
            "chat" => chats += count,
            "image" | "images" => images += count,
            "video" | "videos" => videos += count,
            _ => {}
        }
        if kind == "chat" && !model.is_empty() {
            let cur = by_model.get(&model).and_then(Value::as_i64).unwrap_or(0);
            by_model.insert(model, json!(cur + count));
        }
    }
    let mut extra = json!({
        "limits": {
            "qwen_daily": cfg.qwen_daily_limit,
            "doubao_image": cfg.doubao_image_limit,
            "doubao_video": cfg.doubao_video_limit,
        },
        "counters": {
            "day": day,
            "chats": chats,
            "images": images,
            "videos": videos,
            "by_model": by_model,
            "qwen_used": chats,
        },
        "tasks_enabled": tasks_enabled,
    });
    if let Some(key) = session_key.filter(|k| !k.is_empty()) {
        extra["session_key"] = json!(key);
    }
    Ok(extra)
}

pub async fn record_counter(
    db: &PgPool,
    account: i32,
    kind: &str,
    model: &str,
    n: i64,
) -> sqlx::Result<()> {
    if n <= 0 {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO account_counters(account,day,kind,model,count)
         VALUES($1,CURRENT_DATE,$2,$3,$4)
         ON CONFLICT(account,day,kind,model)
         DO UPDATE SET count=account_counters.count+EXCLUDED.count",
    )
    .bind(account)
    .bind(kind)
    .bind(model)
    .bind(n)
    .execute(db)
    .await?;
    Ok(())
}

/// Normalize a User-Agent into a compact client category (Go clientFromUA).
pub fn client_from_ua(ua: &str) -> String {
    let ua = ua.trim();
    if ua.is_empty() {
        return String::new();
    }
    let low = ua.to_ascii_lowercase();
    if low.contains("zcode") {
        return "zcode".into();
    }
    if low.contains("claude-code") || low.contains("claude-cli") {
        return "claude-code".into();
    }
    if low.contains("claude") {
        return "claude".into();
    }
    if low.contains("codex") {
        return "codex".into();
    }
    if low.contains("cursor") {
        return "cursor".into();
    }
    if low.contains("windsurf") {
        return "windsurf".into();
    }
    if low.contains("openai") {
        return "openai".into();
    }
    if low.contains("go-http-client") || (low.contains("go/") && !low.contains("browser")) {
        return "go".into();
    }
    if low.contains("curl") {
        return "curl".into();
    }
    if low.contains("python-requests") || low.contains("python") {
        return "python".into();
    }
    if low.contains("node") {
        return "node".into();
    }
    if low.contains("postman") {
        return "postman".into();
    }
    if low.contains("mozilla") || low.contains("chrome") || low.contains("safari") {
        return "browser".into();
    }
    ua.chars().take(40).collect()
}
