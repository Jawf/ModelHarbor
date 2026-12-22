use super::*;
use axum::{
    body::Body,
    extract::{FromRequest, Path, State},
    http::Method,
};
use serde_json::{Map, Value, json};
use sqlx::{Row, postgres::PgRow};
use std::collections::{BTreeMap, HashSet};

const STICKY_TTL: Duration = Duration::from_secs(24 * 3600);
#[derive(Default)]
struct Counters {
    busy: HashMap<i32, u32>,
    last: i32,
    rr: HashMap<String, usize>,
    sticky: HashMap<String, (i32, Instant)>,
    live: HashMap<String, u32>,
}
#[derive(Default, Clone)]
pub struct Scheduler(Arc<Mutex<Counters>>);
pub(crate) struct Ticket(Scheduler, i32);
impl Drop for Ticket {
    fn drop(&mut self) {
        let mut guard = self.0.0.lock().unwrap();
        let remove = if let Some(n) = guard.busy.get_mut(&self.1) {
            *n = n.saturating_sub(1);
            *n == 0
        } else {
            false
        };
        if remove {
            guard.busy.remove(&self.1);
        }
    }
}
pub(crate) struct LiveGuard {
    scheduler: Scheduler,
    key: String,
}
impl Drop for LiveGuard {
    fn drop(&mut self) {
        let mut g = self.scheduler.0.lock().unwrap();
        if let Some(n) = g.live.get_mut(&self.key) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                g.live.remove(&self.key);
            }
        }
    }
}
impl Scheduler {
    pub fn active(&self, id: i32) -> u32 {
        self.0.lock().unwrap().busy.get(&id).copied().unwrap_or(0)
    }
    pub(crate) fn live_guard(&self, client: &str, provider: &str) -> LiveGuard {
        let client = if client.is_empty() { "未知" } else { client };
        let key = format!("{provider}|{client}");
        *self.0.lock().unwrap().live.entry(key.clone()).or_default() += 1;
        LiveGuard {
            scheduler: self.clone(),
            key,
        }
    }
    pub(crate) fn live_snapshot(&self) -> Vec<Value> {
        let g = self.0.lock().unwrap();
        let mut rows: Vec<(String, String, u32)> = g
            .live
            .iter()
            .filter(|(_, n)| **n > 0)
            .filter_map(|(k, n)| {
                let (provider, client) = k.split_once('|')?;
                Some((client.to_owned(), provider.to_owned(), *n))
            })
            .collect();
        rows.sort_by(|a, b| {
            b.2.cmp(&a.2)
                .then_with(|| (a.0.clone() + &a.1).cmp(&(b.0.clone() + &b.1)))
        });
        rows.into_iter()
            .map(|(client, provider, count)| {
                json!({"client": client, "provider": provider, "count": count})
            })
            .collect()
    }
    pub fn rr_next(&self, key: &str, len: usize) -> usize {
        if len <= 1 {
            return 0;
        }
        let mut g = self.0.lock().unwrap();
        let n = g.rr.entry(key.to_owned()).or_insert(0);
        let start = *n % len;
        *n = n.wrapping_add(1);
        start
    }
    fn prune_sticky(sticky: &mut HashMap<String, (i32, Instant)>) {
        if sticky.len() <= 256 {
            return;
        }
        let now = Instant::now();
        sticky.retain(|_, (_, seen)| now.duration_since(*seen) <= STICKY_TTL);
        if sticky.len() > 256 {
            let mut ages: Vec<(String, Instant)> = sticky
                .iter()
                .map(|(k, (_, seen))| (k.clone(), *seen))
                .collect();
            ages.sort_by_key(|(_, seen)| *seen);
            let remove = sticky.len() - 256;
            for (k, _) in ages.into_iter().take(remove) {
                sticky.remove(&k);
            }
        }
    }
    pub(crate) fn acquire(
        &self,
        rows: &[PgRow],
        skip: &HashSet<i32>,
        sticky_key: &str,
    ) -> Option<(Ticket, usize)> {
        let mut g = self.0.lock().unwrap();
        if !sticky_key.is_empty() {
            Self::prune_sticky(&mut g.sticky);
        }
        let now = Instant::now();
        let mut sticky_by_provider: HashMap<i32, i32> = HashMap::new();
        if !sticky_key.is_empty() {
            for r in rows {
                let pid: i32 = r.get("provider");
                let key = format!("{pid}|{sticky_key}");
                if let Some((aid, seen)) = g.sticky.get(&key)
                    && now.duration_since(*seen) <= STICKY_TTL
                {
                    sticky_by_provider.insert(pid, *aid);
                }
            }
        }
        let busy = g.busy.clone();
        let last = g.last;
        let rank = |r: &PgRow| {
            let id: i32 = r.get("id");
            let limit = r.get::<i32, _>("capacity").max(1) as u32;
            let n = busy.get(&id).copied().unwrap_or(0);
            let route_id: i64 = r.get("route_id");
            let pid: i32 = r.get("provider");
            let sticky_miss = u8::from(sticky_by_provider.get(&pid) != Some(&id));
            (
                r.get::<i32, _>("priority"),
                route_id,
                sticky_miss,
                n * 100000 / limit,
                id <= last,
                id,
            )
        };
        let (index, _) = rows
            .iter()
            .enumerate()
            .filter(|(_, r)| !skip.contains(&r.get::<i32, _>("id")))
            .filter(|(_, r)| {
                let id: i32 = r.get("id");
                let limit = r.get::<i32, _>("capacity").max(1) as u32;
                let n = busy.get(&id).copied().unwrap_or(0);
                n * 100000 / limit < 100000
            })
            .min_by_key(|(_, r)| rank(r))?;
        let id: i32 = rows[index].get("id");
        let pid: i32 = rows[index].get("provider");
        *g.busy.entry(id).or_default() += 1;
        g.last = id;
        if !sticky_key.is_empty() {
            g.sticky
                .insert(format!("{pid}|{sticky_key}"), (id, Instant::now()));
            Self::prune_sticky(&mut g.sticky);
        }
        Some((Ticket(self.clone(), id), index))
    }
}
fn api_token(h: &HeaderMap) -> Option<&str> {
    let raw = header(h, "authorization").trim();
    raw.split_once(' ')
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, token)| token.trim())
        .filter(|token| !token.is_empty())
        .or_else(|| {
            let key = header(h, "x-api-key").trim();
            (!key.is_empty()).then_some(key)
        })
}
async fn api_open(s: &App) -> bool {
    if s.runtime.production {
        return false;
    }
    sqlx::query_scalar::<_, bool>(
        "SELECT COALESCE((SELECT value #>> '{}' FROM settings WHERE key='api_open')::boolean, false)",
    )
    .fetch_optional(&s.db)
    .await
    .ok()
    .flatten()
    .unwrap_or(false)
}
pub(crate) async fn authorize(s: &App, h: &HeaderMap) -> Result<(i32, Option<String>)> {
    if api_open(s).await {
        sqlx::query(
            "INSERT INTO apps(name,alias,digest,enabled) VALUES('开放模式','','open-mode',true)
             ON CONFLICT(name) DO NOTHING",
        )
        .execute(&s.db)
        .await?;
        let id: i32 = sqlx::query_scalar("SELECT id FROM apps WHERE name='开放模式'")
            .fetch_one(&s.db)
            .await?;
        return Ok((id, None));
    }
    let token = api_token(h).ok_or(Error(401, "需要应用密钥"))?;
    sqlx::query_as("SELECT id,CASE WHEN gateway_secret IS NULL THEN alias END FROM apps WHERE enabled AND digest=$1 AND (NOT $2 OR gateway_secret IS NULL)")
        .bind(secret::hash(token)).bind(s.runtime.production)
        .fetch_optional(&s.db)
        .await?
        .ok_or(Error(401, "密钥无效或已撤销"))
}
pub async fn models(State(s): State<Shared>, h: HeaderMap) -> Result<Response> {
    let (_, alias) = authorize(&s, &h).await?;
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT alias FROM (
            SELECT alias FROM routes WHERE enabled
            UNION SELECT id AS alias FROM published_models
         ) t WHERE ($1::text IS NULL OR alias=$1) ORDER BY alias",
    )
    .bind(alias)
    .fetch_all(&s.db)
    .await?;
    let rows: Vec<_> = ids
        .into_iter()
        .map(|id| json!({"id":id,"object":"model","owned_by":"modelharbor","created":0}))
        .collect();
    with_request_id(Json(json!({"object":"list","data":rows})).into_response())
}
pub async fn model(
    State(s): State<Shared>,
    h: HeaderMap,
    Path(alias): Path<String>,
) -> Result<Response> {
    let (_, scope) = authorize(&s, &h).await?;
    if scope.as_ref().is_some_and(|a| a != &alias) {
        return Err(Error(403, "模型未授权"));
    }
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM routes WHERE alias=$1 AND enabled)
            OR EXISTS(SELECT 1 FROM published_models WHERE id=$1)",
    )
    .bind(&alias)
    .fetch_one(&s.db)
    .await?;
    if !exists {
        return Err(Error(404, "模型不存在或未发布"));
    }
    with_request_id(
        Json(json!({
            "id": alias,
            "object": "model",
            "owned_by": "modelharbor",
            "created": 0
        }))
        .into_response(),
    )
}
fn with_request_id(mut res: Response) -> Result<Response> {
    let id = secret::token()[..24].to_string();
    res.headers_mut().insert("x-request-id", id.parse().unwrap());
    Ok(res)
}
struct Trace {
    _slot: tokio::sync::OwnedSemaphorePermit,
    db: PgPool,
    id: String,
    start: Instant,
    first: Option<i64>,
    tokens: Option<i64>,
    meter: Value,
    detail: Option<&'static str>,
    finished: bool,
    model: String,
    pricing: Option<Value>,
    usd_cny: f64,
    provider: Option<i32>,
    account: Option<i32>,
    attempts: Vec<Value>,
    reported: String,
    finish_reason: String,
    prompt: i64,
    completion: i64,
    cached: i64,
    calls: i64,
    unit: &'static str,
    events: tokio::sync::broadcast::Sender<()>,
    live: Option<LiveGuard>,
}
impl Trace {
    #[allow(clippy::too_many_arguments)]
    fn new(
        s: &Shared,
        slot: tokio::sync::OwnedSemaphorePermit,
        id: String,
        start: Instant,
        model: &str,
        pricing: Option<Value>,
        usd_cny: f64,
    ) -> Self {
        Self {
            _slot: slot,
            db: s.db.clone(),
            id,
            start,
            first: None,
            tokens: None,
            meter: json!({}),
            detail: None,
            finished: false,
            model: model.to_owned(),
            pricing,
            usd_cny,
            provider: None,
            account: None,
            attempts: Vec::new(),
            reported: String::new(),
            finish_reason: String::new(),
            prompt: 0,
            completion: 0,
            cached: 0,
            calls: 0,
            unit: "",
            events: s.events.clone(),
            live: None,
        }
    }
    fn record(&mut self, v: &Value) {
        if let Some(m) = v["model"].as_str().filter(|s| !s.is_empty())
            && self.reported.is_empty()
        {
            self.reported = m.to_owned();
        }
        if let Some(f) = v["choices"].as_array().and_then(|a| {
            a.iter()
                .find_map(|c| c["finish_reason"].as_str().filter(|s| !s.is_empty()))
        }) {
            self.finish_reason = f.to_owned();
        }
        let u = &v["usage"];
        if !u.is_object() {
            return;
        }
        self.tokens = tokens(v).or(self.tokens);
        let nonneg = |value: Option<&Value>| value.and_then(Value::as_i64).filter(|n| *n >= 0);
        let input = nonneg(u.get("prompt_tokens")).or_else(|| nonneg(u.get("input_tokens")));
        let output =
            nonneg(u.get("completion_tokens")).or_else(|| nonneg(u.get("output_tokens")));
        let cached = nonneg(u["prompt_tokens_details"].get("cached_tokens"))
            .or_else(|| nonneg(u["input_tokens_details"].get("cached_tokens")))
            .or_else(|| nonneg(u.get("cache_read_input_tokens")))
            .or_else(|| nonneg(u.get("prompt_cache_hit_tokens")));
        for (name, value) in [("input", input), ("output", output), ("cached", cached)] {
            if let Some(n) = value {
                self.meter[name] = json!(n);
            }
        }
        if let Some(n) = input {
            self.prompt = n;
        }
        if let Some(n) = output {
            self.completion = n;
        }
        if let Some(n) = cached {
            self.cached = n;
        }
        for (name, value) in [("credits", &u["credits"]), ("usd", &u["cost_usd"])] {
            if let Some(n) = value.as_f64().filter(|n| *n >= 0.0) {
                self.meter[name] = json!(n)
            }
        }
        if u["estimated"] == true {
            self.meter["estimated"] = json!(true)
        }
    }
    fn record_attempt(
        &mut self,
        account: i32,
        provider: i32,
        upstream: &str,
        status: u16,
        ms: i64,
        error: Option<&str>,
    ) {
        self.provider = Some(provider);
        self.account = Some(account);
        self.attempts.push(json!({
            "account": account,
            "provider": provider,
            "model": upstream,
            "upstream": upstream,
            "status": status,
            "ok": status == 200,
            "ms": ms,
            "error": error,
        }));
    }
    fn set_calls(&mut self, calls: i64, unit: &'static str) {
        self.calls = calls.max(0);
        self.unit = unit;
    }
    async fn finish(&mut self, status: u16) {
        let cost = if self.prompt > 0 || self.completion > 0 || self.cached > 0 || self.calls > 0 {
            config::cost_cny(
                &self.model,
                self.prompt,
                self.completion,
                self.cached,
                self.calls,
                self.pricing.as_ref(),
                self.usd_cny,
            )
        } else {
            0.0
        };
        let result = sqlx::query(
            "UPDATE requests SET status=$1,elapsed_ms=$2,first_ms=$3,tokens=$4,detail=$5,meter=$6,
                provider=COALESCE($7,provider),reported_model=$8,finish=$9,
                attempts=$10,prompt_tokens=$11,completion_tokens=$12,cache_tokens=$13,
                cost_cny=$14,calls=$15,unit=$16
             WHERE id=$17 AND status=0",
        )
        .bind(status as i32)
        .bind(self.start.elapsed().as_millis() as i64)
        .bind(self.first)
        .bind(self.tokens)
        .bind(self.detail)
        .bind(&self.meter)
        .bind(self.provider)
        .bind(&self.reported)
        .bind(&self.finish_reason)
        .bind(Value::Array(self.attempts.clone()))
        .bind(self.prompt)
        .bind(self.completion)
        .bind(self.cached)
        .bind(cost)
        .bind(self.calls)
        .bind(self.unit)
        .bind(&self.id)
        .execute(&self.db)
        .await;
        if result.is_err() {
            eprintln!("request metadata persistence failed");
        } else {
            self.finished = true;
            let _ = self.events.send(());
        }
    }
}
impl Drop for Trace {
    fn drop(&mut self) {
        if !self.finished {
            let (db, id, elapsed) = (
                self.db.clone(),
                self.id.clone(),
                self.start.elapsed().as_millis() as i64,
            );
            tokio::spawn(async move {
                let _ = sqlx::query(
                    "UPDATE requests SET status=499,elapsed_ms=$1 WHERE id=$2 AND
            status=0",
                )
                .bind(elapsed)
                .bind(id)
                .execute(&db)
                .await;
            });
        }
    }
}
fn tokens(v: &Value) -> Option<i64> {
    let u = &v["usage"];
    let count = |key: &str| u[key].as_i64().filter(|n| *n >= 0);
    count("total_tokens")
        .or_else(|| count("prompt_tokens")?.checked_add(count("completion_tokens")?))
}
fn has_text(v: &Value) -> bool {
    v["choices"].as_array().is_some_and(|choices| {
        choices.iter().any(|c| {
            c["delta"]["content"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
        })
    })
}
fn has_error_value(v: &Value) -> bool {
    v.get("error").is_some_and(|e| {
        !e.is_null() && e != &json!(false) && !e.as_str().is_some_and(str::is_empty)
    })
}
fn risk_gate(text: &str) -> bool {
    text.contains("11128") || text.to_ascii_lowercase().contains("illegal api invocation")
}
#[test]
fn metering_fields() {
    assert!(!has_text(
        &json!({"choices":[{"delta":{"role":"assistant","content":""}}]})
    ));
    assert!(has_text(&json!({"choices":[{"delta":{"content":"字"}}]})));
    assert_eq!(
        tokens(
            &json!({"usage":{"prompt_tokens":4,"completion_tokens":2,"prompt_tokens_details":{"cached_tokens":3}}})
        ),
        Some(6)
    );
    assert_eq!(tokens(&json!({"usage":{"prompt_tokens":4}})), None);
    assert_eq!(
        tokens(&json!({"usage":{"prompt_tokens":i64::MAX,"completion_tokens":1}})),
        None
    );
    assert_eq!(
        tokens(&json!({"usage":{"total_tokens":8,"prompt_tokens":4,"completion_tokens":2}})),
        Some(8)
    );
}

struct UpBody {
    resp: Option<reqwest::Response>,
    prefix: Vec<u8>,
    pos: usize,
    sse: bool,
}
impl UpBody {
    fn new(resp: reqwest::Response) -> Self {
        let sse = header(resp.headers(), "content-type")
            .to_ascii_lowercase()
            .starts_with("text/event-stream");
        Self {
            resp: Some(resp),
            prefix: Vec::new(),
            pos: 0,
            sse,
        }
    }
    async fn next_chunk(&mut self) -> Result<Option<axum::body::Bytes>> {
        if self.pos < self.prefix.len() {
            let chunk = axum::body::Bytes::copy_from_slice(&self.prefix[self.pos..]);
            self.pos = self.prefix.len();
            self.prefix.clear();
            self.pos = 0;
            return Ok(Some(chunk));
        }
        let Some(resp) = self.resp.as_mut() else {
            return Ok(None);
        };
        tokio::time::timeout(Duration::from_secs(60), resp.chunk())
            .await
            .map_err(|_| Error(504, "上游空闲超时"))?
            .map_err(|_| Error(502, "上游中断"))
    }
}

struct LineReader {
    body: UpBody,
    buf: Vec<u8>,
}
impl LineReader {
    fn new(body: UpBody) -> Self {
        Self {
            body,
            buf: Vec::new(),
        }
    }
    async fn next_line(&mut self) -> Result<Option<Vec<u8>>> {
        loop {
            if let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
                let mut line: Vec<u8> = self.buf.drain(..=pos).collect();
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return Ok(Some(line));
            }
            if self.buf.len() > 8 * 1024 * 1024 {
                return Err(Error(502, "上游响应行过长"));
            }
            match self.body.next_chunk().await? {
                Some(chunk) => self.buf.extend_from_slice(&chunk),
                None => {
                    if self.buf.is_empty() {
                        return Ok(None);
                    }
                    let mut line = std::mem::take(&mut self.buf);
                    if line.last() == Some(&b'\r') {
                        line.pop();
                    }
                    return Ok(Some(line));
                }
            }
        }
    }
}

async fn collect_body(
    mut body: UpBody,
    max: usize,
    t: &mut Trace,
) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    while let Some(chunk) = body.next_chunk().await? {
        t.first.get_or_insert(t.start.elapsed().as_millis() as i64);
        if out.len() + chunk.len() > max {
            return Err(Error(502, "上游响应过大"));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

fn quota_signal(message: &str, sampled: &str) -> bool {
    if message == qodercn::QUOTA_MESSAGE || message.contains("额度") || message.contains("112") {
        return true;
    }
    let low = sampled.to_ascii_lowercase();
    low.contains("insufficient_quota")
        || low.contains("quota exceeded")
        || low.contains("current quota")
        || low.contains("额度")
        || low.contains("余额不足")
}

async fn cool_model(
    s: &Shared,
    account: i32,
    r: &PgRow,
    seconds: i32,
) -> Result<()> {
    let Ok(model) = r.try_get::<String, _>("upstream") else {
        return Ok(());
    };
    if model.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO model_cooldowns(account,model,until)
         VALUES($1,$2,now()+$3*interval '1 second')
         ON CONFLICT(account,model) DO UPDATE
         SET until=GREATEST(model_cooldowns.until,EXCLUDED.until)",
    )
    .bind(account)
    .bind(model)
    .bind(seconds as f64)
    .execute(&s.db)
    .await?;
    Ok(())
}

pub(crate) async fn punish(
    s: &Shared,
    r: &PgRow,
    status: u16,
    retry_after: Option<i32>,
    message: &str,
    sampled: &str,
) -> Result<()> {
    let id = r.get::<i32, _>("id");
    match status {
        429 => {
            let quota = quota_signal(message, sampled);
            let wait = retry_after
                .filter(|n| *n > 0)
                .unwrap_or(if quota { 30 } else { 5 });
            let reason: Option<&'static str> = quota.then_some("额度已达上限");
            sqlx::query(
                "UPDATE accounts SET cooldown=GREATEST(cooldown,now()+$1*interval
            '1 second'),reason=COALESCE($4,reason),quota_due=CASE WHEN $4::text IS NOT NULL THEN now() ELSE quota_due END WHERE id=$2 AND secret=$3 AND enabled",
            )
            .bind(wait as f64)
            .bind(id)
            .bind(r.get::<Vec<u8>, _>("secret"))
            .bind(reason)
            .execute(&s.db)
            .await?;
            cool_model(s, id, r, wait).await?;
        }
        401 | 403 => {
            sqlx::query(
                "UPDATE accounts SET enabled=false,reason='授权异常',needs_relogin=true,
            cooldown=GREATEST(cooldown,now()+interval '30 minutes')
            WHERE id=$1 AND secret=$2 AND enabled",
            )
            .bind(id)
            .bind(r.get::<Vec<u8>, _>("secret"))
            .execute(&s.db)
            .await?;
            cool_model(s, id, r, 30 * 60).await?;
        }
        _ => {}
    }
    Ok(())
}

async fn punish_embedded(s: &Shared, r: &PgRow) -> Result<()> {
    sqlx::query(
        "UPDATE accounts SET cooldown=GREATEST(cooldown,now()+interval '5 seconds') WHERE id=$1 AND secret=$2 AND enabled",
    )
    .bind(r.get::<i32, _>("id"))
    .bind(r.get::<Vec<u8>, _>("secret"))
    .execute(&s.db)
    .await?;
    cool_model(s, r.get::<i32, _>("id"), r, 5).await?;
    Ok(())
}

pub(crate) async fn note_success(s: &Shared, r: &PgRow) {
    let id: i32 = r.get("id");
    let _ = sqlx::query("UPDATE accounts SET last_used_at=now() WHERE id=$1")
        .bind(id)
        .execute(&s.db)
        .await;
    if let Ok(model) = r.try_get::<String, _>("upstream") {
        let _ = sqlx::query("DELETE FROM model_cooldowns WHERE account=$1 AND model=$2")
            .bind(id)
            .bind(model)
            .execute(&s.db)
            .await;
    }
}

pub(crate) async fn bump_channel(s: &Shared, model: &str, provider: &str, upstream: &str, ok: bool) {
    if model.is_empty() || provider.is_empty() || upstream.is_empty() {
        return;
    }
    let (o, f) = if ok { (1i64, 0i64) } else { (0i64, 1i64) };
    let _ = sqlx::query(
        "INSERT INTO channel_stats(model,provider,upstream,ok,fail,updated_at)
         VALUES($1,$2,$3,$4,$5,now())
         ON CONFLICT(model,provider,upstream) DO UPDATE
         SET ok=channel_stats.ok+EXCLUDED.ok,fail=channel_stats.fail+EXCLUDED.fail,updated_at=now()",
    )
    .bind(model)
    .bind(provider)
    .bind(upstream)
    .bind(o)
    .bind(f)
    .execute(&s.db)
    .await;
}

enum PeekLine {
    Continue,
    First(Vec<u8>),
    Pass,
}
fn peek_line(line: &[u8]) -> PeekLine {
    let text = String::from_utf8_lossy(line);
    let t = text.trim();
    if t.is_empty() {
        return PeekLine::Continue;
    }
    if let Some(rest) = t.strip_prefix("data:") {
        let payload = rest.trim();
        if payload.is_empty() || payload == "[DONE]" {
            return PeekLine::Continue;
        }
        return PeekLine::First(payload.as_bytes().to_vec());
    }
    if t.starts_with('{') {
        return PeekLine::First(t.as_bytes().to_vec());
    }
    if t.starts_with("event:") || t.starts_with("retry:") || t.starts_with(':') {
        return PeekLine::Continue;
    }
    PeekLine::Pass
}

async fn peek_response(
    body: &mut UpBody,
    upstream_stream: bool,
) -> Result<Option<AttemptError>> {
    if !upstream_stream {
        let mut consumed = Vec::new();
        while let Some(chunk) = body.next_chunk().await? {
            if consumed.len() + chunk.len() > 16 * 1024 * 1024 {
                return Err(Error(502, "上游响应过大"));
            }
            consumed.extend_from_slice(&chunk);
        }
        if let Ok(v) = serde_json::from_slice::<Value>(&consumed) {
            if has_error_value(&v) {
                return Ok(Some(AttemptError {
                    status: 502,
                    message: "上游流内错误",
                    retryable: false,
                }));
            }
        }
        body.prefix = consumed;
        body.pos = 0;
        body.resp = None;
        return Ok(None);
    }
    let mut consumed = Vec::new();
    let mut scan = Vec::new();
    let mut first_data: Option<Vec<u8>> = None;
    'read: loop {
        let chunk = match body.next_chunk().await {
            Ok(Some(c)) => c,
            Ok(None) => break,
            Err(e) => return Err(e),
        };
        consumed.extend_from_slice(&chunk);
        if first_data.is_none() && consumed.len() > 8 * 1024 * 1024 {
            break;
        }
        scan.extend_from_slice(&chunk);
        while let Some(pos) = scan.iter().position(|&b| b == b'\n') {
            let mut line: Vec<u8> = scan.drain(..=pos).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            match peek_line(&line) {
                PeekLine::Continue => {}
                PeekLine::First(payload) => {
                    first_data = Some(payload);
                    break 'read;
                }
                PeekLine::Pass => break 'read,
            }
        }
    }
    if first_data.is_none() && !scan.is_empty() {
        match peek_line(&scan) {
            PeekLine::First(payload) => first_data = Some(payload),
            _ => {}
        }
    }
    if let Some(payload) = first_data {
        let embedded = serde_json::from_slice::<Value>(&payload)
            .ok()
            .is_some_and(|v| has_error_value(&v));
        if embedded {
            return Ok(Some(AttemptError {
                status: 502,
                message: "上游流内错误",
                retryable: false,
            }));
        }
    }
    body.prefix = consumed;
    body.pos = 0;
    Ok(None)
}

async fn attempt_upstream(
    s: &Shared,
    r: &PgRow,
    payload: &Value,
    upstream_stream: bool,
    cfg: &config::GatewayConfig,
    session_key: &str,
) -> std::result::Result<UpBody, AttemptError> {
    let base = r.get::<&str, _>("base");
    let name = r.get::<&str, _>("name");
    let secret = s
        .vault
        .open(&format!("{base}|{name}"), r.get("secret"))
        .ok_or(Error(503, "无法读取凭据"))?;
    let mut v = payload.clone();
    v["model"] = json!(r.get::<&str, _>("upstream"));
    let resp = if base == qodercn::BASE {
        match tokio::time::timeout(Duration::from_secs(60), async {
            qodercn::send(s, r, &secret, &v, upstream_stream).await
        })
        .await
        {
            Err(_) => {
                return Err(AttemptError {
                    status: 504,
                    message: "等待上游超时",
                    retryable: false,
                });
            }
            Ok(Err(e)) => {
                let att = AttemptError::from(e);
                if matches!(att.status, 401 | 403 | 429) {
                    punish(s, r, att.status, None, att.message, "").await?;
                }
                return Err(att);
            }
            Ok(Ok(resp)) => resp,
        }
    } else if providers::native(base) {
        let acct: i32 = r.get("id");
        let extra = config::provider_extra(
            &s.db,
            acct,
            cfg,
            (!session_key.is_empty()).then_some(session_key),
            cfg.schedule.tasks_enabled,
        )
        .await
        .unwrap_or_else(|_| json!({}));
        match tokio::time::timeout(
            Duration::from_secs(60),
            providers::send(s, r, &secret, &v, upstream_stream, Some(&extra)),
        )
        .await
        {
            Err(_) => {
                return Err(AttemptError {
                    status: 504,
                    message: "等待上游超时",
                    retryable: false,
                });
            }
            Ok(Err(att)) => {
                if !att.retryable {
                    punish(s, r, att.status, None, att.message, "").await?;
                }
                return Err(att);
            }
            Ok(Ok(resp)) => resp,
        }
    } else {
        let request = s
            .client
            .post(format!("{base}/chat/completions"))
            .bearer_auth(&secret)
            .json(&v);
        match tokio::time::timeout(Duration::from_secs(60), request.send()).await {
            Err(_) => {
                return Err(AttemptError {
                    status: 504,
                    message: "等待上游超时",
                    retryable: false,
                });
            }
            Ok(Err(_)) => {
                return Err(AttemptError {
                    status: 502,
                    message: "连接上游失败",
                    retryable: false,
                });
            }
            Ok(Ok(resp)) => resp,
        }
    };
    let status = resp.status().as_u16();
    if status != 200 {
        let retry_after = header(resp.headers(), "retry-after")
            .parse::<i32>()
            .ok();
        let mut resp = resp;
        let mut sampled = Vec::new();
        loop {
            match tokio::time::timeout(Duration::from_secs(10), resp.chunk()).await {
                Ok(Ok(Some(chunk))) => {
                    let take = chunk.len().min(65536usize.saturating_sub(sampled.len()));
                    sampled.extend_from_slice(&chunk[..take]);
                    if sampled.len() >= 65536 {
                        break;
                    }
                }
                _ => break,
            }
        }
        let text = String::from_utf8_lossy(&sampled);
        let risk = risk_gate(&text);
        let message = if risk {
            "上游风控拦截，退避重试后仍失败"
        } else {
            "上游拒绝请求，未自动重放"
        };
        if !risk {
            punish(s, r, status, retry_after, message, &text).await?;
        }
        return Err(AttemptError {
            status,
            message,
            retryable: risk,
        });
    }
    if upstream_stream
        && !header(resp.headers(), "content-type")
            .to_ascii_lowercase()
            .starts_with("text/event-stream")
    {
        return Err(AttemptError {
            status: 502,
            message: "上游未返回事件流",
            retryable: false,
        });
    }
    let mut body = UpBody::new(resp);
    match peek_response(&mut body, upstream_stream).await {
        Err(e) => Err(AttemptError::from(e)),
        Ok(Some(att)) => {
            punish_embedded(s, r).await?;
            Err(att)
        }
        Ok(None) => {
            note_success(s, r).await;
            if providers::native(base) {
                let acct: i32 = r.get("id");
                let upstream: &str = r.get("upstream");
                let _ = config::record_counter(&s.db, acct, "chat", upstream, 1).await;
            }
            Ok(body)
        }
    }
}

fn final_status(status: u16) -> u16 {
    match status {
        400 | 422 | 429 | 503 | 504 => status,
        _ => 502,
    }
}

async fn aggregate_chat_sse(
    body: UpBody,
    alias: &str,
    t: &mut Trace,
) -> Result<Value> {
    if !body.sse {
        let bytes = collect_body(body, 16 * 1024 * 1024, t).await?;
        let mut v: Value =
            serde_json::from_slice(&bytes).map_err(|_| Error(502, "响应格式无效"))?;
        if has_error_value(&v) {
            return Err(Error(502, "上游返回错误"));
        }
        if !v["choices"].is_array() {
            return Err(Error(502, "上游未返回对话结果"));
        }
        t.record(&v);
        v["model"] = json!(alias);
        return Ok(v);
    }
    #[derive(Default)]
    struct ToolAgg {
        id: String,
        name: String,
        arguments: String,
    }
    #[derive(Default)]
    struct ChoiceAgg {
        content: String,
        reasoning: String,
        tool_calls: BTreeMap<i64, ToolAgg>,
        finish_reason: String,
    }
    let mut choices: BTreeMap<i64, ChoiceAgg> = BTreeMap::new();
    let mut id = String::new();
    let mut created = 0i64;
    let mut usage = Value::Null;
    let mut finish_seen = false;
    let mut reader = LineReader::new(body);
    loop {
        let line = match reader.next_line().await? {
            Some(line) => line,
            None => break,
        };
        let Ok(text) = String::from_utf8(line) else {
            return Err(Error(502, "上游响应格式无效"));
        };
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(data) = trimmed.strip_prefix("data:") else {
            continue;
        };
        let payload = data.trim();
        if payload == "[DONE]" {
            finish_seen = true;
            break;
        }
        if payload.is_empty() {
            continue;
        }
        t.first.get_or_insert(t.start.elapsed().as_millis() as i64);
        let v: Value =
            serde_json::from_str(payload).map_err(|_| Error(502, "上游响应格式无效"))?;
        if !v.is_object() || has_error_value(&v) {
            return Err(Error(502, "上游返回错误"));
        }
        t.record(&v);
        if id.is_empty() {
            let s = v["id"].as_str().unwrap_or("");
            if !s.is_empty() {
                id = s.to_owned();
            }
        }
        if created == 0 {
            created = v["created"].as_i64().unwrap_or(0);
        }
        if v["usage"].is_object() {
            usage = v["usage"].clone();
        }
        if let Some(items) = v["choices"].as_array() {
            for choice in items {
                if let Some(fr) = choice["finish_reason"].as_str() {
                    if !fr.is_empty() {
                        finish_seen = true;
                    }
                }
                let idx = choice.get("index").and_then(Value::as_i64).unwrap_or(0);
                let entry = choices.entry(idx).or_default();
                if let Some(fr) = choice["finish_reason"].as_str() {
                    if !fr.is_empty() {
                        entry.finish_reason = fr.to_owned();
                    }
                }
                let delta = &choice["delta"];
                if let Some(s) = delta["content"].as_str() {
                    entry.content.push_str(s);
                }
                let mut rc = delta["reasoning_content"].as_str().unwrap_or("");
                if rc.is_empty() {
                    rc = delta["reasoning"].as_str().unwrap_or("");
                }
                if !rc.is_empty() {
                    entry.reasoning.push_str(rc);
                }
                if let Some(tcs) = delta["tool_calls"].as_array() {
                    for (pos, tc) in tcs.iter().enumerate() {
                        let ti = tc
                            .get("index")
                            .and_then(Value::as_i64)
                            .unwrap_or(pos as i64);
                        let agg = entry.tool_calls.entry(ti).or_default();
                        if let Some(new_id) = tc["id"].as_str().filter(|s| !s.is_empty()) {
                            agg.id = new_id.to_owned();
                        }
                        if let Some(name) = tc["function"]["name"].as_str().filter(|s| !s.is_empty()) {
                            if agg.name.is_empty() {
                                agg.name = name.to_owned();
                            } else if name != agg.name {
                                agg.name.push_str(name);
                            }
                        }
                        if let Some(args) = tc["function"].get("arguments") {
                            match args {
                                Value::String(s) => agg.arguments.push_str(s),
                                Value::Null => {}
                                other => agg.arguments.push_str(&other.to_string()),
                            }
                        }
                    }
                }
            }
        }
    }
    if !finish_seen {
        return Err(Error(502, "上游事件流中断，未收到完整结果"));
    }
    let mut out_choices = Vec::new();
    for (idx, agg) in choices {
        let mut msg = Map::new();
        msg.insert("role".into(), json!("assistant"));
        msg.insert(
            "content".into(),
            if agg.content.is_empty() {
                Value::Null
            } else {
                json!(agg.content)
            },
        );
        if !agg.reasoning.is_empty() {
            msg.insert("reasoning_content".into(), json!(agg.reasoning));
        }
        if !agg.tool_calls.is_empty() {
            let calls: Vec<Value> = agg
                .tool_calls
                .into_iter()
                .map(|(_, tc)| {
                    json!({
                        "id": tc.id,
                        "type": "function",
                        "function": {"name": tc.name, "arguments": tc.arguments}
                    })
                })
                .collect();
            msg.insert("tool_calls".into(), Value::Array(calls));
        }
        out_choices.push(json!({
            "index": idx,
            "message": Value::Object(msg),
            "finish_reason": if agg.finish_reason.is_empty() { "stop".to_owned() } else { agg.finish_reason }
        }));
    }
    let root = json!({
        "id": if id.is_empty() { format!("chatcmpl-{}", secret::token()) } else { id },
        "object": "chat.completion",
        "created": if created == 0 { translate::unix_now() } else { created },
        "model": alias,
        "choices": out_choices,
        "usage": usage
    });
    Ok(root)
}

async fn plain_chat(body: UpBody, alias: &str, t: &mut Trace) -> Result<Response> {
    let bytes = collect_body(body, 16 * 1024 * 1024, t).await?;
    let mut v: Value =
        serde_json::from_slice(&bytes).map_err(|_| Error(502, "响应格式无效"))?;
    if has_error_value(&v) {
        return Err(Error(502, "上游返回错误"));
    }
    if !v["choices"].is_array() {
        return Err(Error(502, "上游未返回对话结果"));
    }
    t.record(&v);
    v["model"] = json!(alias);
    Ok(Json(v).into_response())
}

fn sse_chat(body: UpBody, alias: String, mut t: Trace, ticket: Ticket) -> Response {
    let stream = async_stream::stream! {
        let _ticket = ticket;
        let mut status = 502u16;
        let mut reader = LineReader::new(body);
        loop {
            let line = match reader.next_line().await {
                Ok(Some(line)) => line,
                Ok(None) => break,
                Err(e) => {
                    status = e.0;
                    break;
                }
            };
            let Ok(text) = String::from_utf8(line) else {
                status = 502;
                break;
            };
            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Some(data) = trimmed.strip_prefix("data:") else {
                continue;
            };
            t.first.get_or_insert(t.start.elapsed().as_millis() as i64);
            let payload = data.trim();
            if payload == "[DONE]" {
                status = 200;
                break;
            }
            if payload.is_empty() {
                continue;
            }
            let Ok(mut v) = serde_json::from_str::<Value>(payload) else {
                status = 502;
                break;
            };
            if !v.is_object() || has_error_value(&v) {
                status = 502;
                break;
            }
            if t.meter.get("first_text_ms").is_none() && has_text(&v) {
                t.meter["first_text_ms"] = json!(t.start.elapsed().as_millis() as i64);
            }
            t.record(&v);
            v["model"] = json!(alias);
            yield Ok::<_, std::io::Error>(format!("data: {v}\n\n"));
        }
        if status != 200 {
            t.detail = Some(if status == 504 {
                "上游事件流超时"
            } else {
                "上游事件流中断，未收到完整结果"
            });
        }
        t.finish(status).await;
        if status == 200 {
            yield Ok("data: [DONE]\n\n".to_string());
        } else {
            yield Err(std::io::Error::other("incomplete event stream"));
        }
    };
    (
        [
            ("content-type", "text/event-stream"),
            ("x-accel-buffering", "no"),
        ],
        Body::from_stream(stream),
    )
        .into_response()
}

fn responses_stream(
    body: UpBody,
    alias: String,
    original: Value,
    translated: Value,
    mut t: Trace,
    ticket: Ticket,
) -> Response {
    let stream = async_stream::stream! {
        let _ticket = ticket;
        let mut reader = LineReader::new(body);
        let mut tr = translate::responses_stream(&alias, &original, &translated);
        let mut status = 0u16;
        let mut completed = false;
        let mut detail = "上游事件流中断，未收到完整结果";
        loop {
            let line = match reader.next_line().await {
                Ok(Some(line)) => line,
                Ok(None) => break,
                Err(e) => {
                    status = e.0;
                    if status == 504 {
                        detail = "上游事件流超时";
                    }
                    break;
                }
            };
            let Ok(text) = String::from_utf8(line) else {
                status = 502;
                break;
            };
            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Some(data) = trimmed.strip_prefix("data:") else {
                continue;
            };
            let payload = data.trim();
            if payload == "[DONE]" {
                for ev in tr.process_line(trimmed) {
                    yield Ok::<_, std::io::Error>(ev);
                }
                status = 200;
                completed = true;
                break;
            }
            if payload.is_empty() {
                continue;
            }
            t.first.get_or_insert(t.start.elapsed().as_millis() as i64);
            let Ok(v) = serde_json::from_str::<Value>(payload) else {
                status = 502;
                break;
            };
            if !v.is_object() || has_error_value(&v) {
                status = 502;
                break;
            }
            if t.meter.get("first_text_ms").is_none() && has_text(&v) {
                t.meter["first_text_ms"] = json!(t.start.elapsed().as_millis() as i64);
            }
            t.record(&v);
            for ev in tr.process_line(trimmed) {
                if ev.contains("event: response.completed")
                    || ev.contains("event: response.incomplete")
                    || ev.contains("event: response.failed")
                {
                    completed = true;
                }
                yield Ok(ev);
            }
        }
        if !completed && status == 0 {
            let events = tr.finalize_eof();
            if events.iter().any(|e| {
                e.contains("event: response.completed")
                    || e.contains("event: response.incomplete")
                    || e.contains("event: response.failed")
            }) {
                for ev in events {
                    yield Ok(ev);
                }
                status = 200;
            } else {
                status = 502;
            }
        } else if completed && status == 0 {
            status = 200;
        }
        if status == 200 {
            t.finish(200).await;
        } else {
            let fail_status = if status == 0 || status == 200 { 502 } else { status };
            t.detail = Some(detail);
            t.finish(fail_status).await;
            let ev = translate::error_event(translate::Mode::Responses, detail);
            if !ev.is_empty() {
                yield Ok(ev);
            }
        }
    };
    (
        [
            ("content-type", "text/event-stream"),
            ("x-accel-buffering", "no"),
        ],
        Body::from_stream(stream),
    )
        .into_response()
}

fn messages_stream(
    body: UpBody,
    alias: String,
    original: Value,
    mut t: Trace,
    ticket: Ticket,
) -> Response {
    let stream = async_stream::stream! {
        let _ticket = ticket;
        let mut reader = LineReader::new(body);
        let mut tr = translate::claude_stream(&original);
        let mut status = 0u16;
        let mut completed = false;
        let mut detail = "上游事件流中断，未收到完整结果";
        loop {
            let line = match reader.next_line().await {
                Ok(Some(line)) => line,
                Ok(None) => break,
                Err(e) => {
                    status = e.0;
                    if status == 504 {
                        detail = "上游事件流超时";
                    }
                    break;
                }
            };
            let Ok(text) = String::from_utf8(line) else {
                status = 502;
                break;
            };
            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Some(data) = trimmed.strip_prefix("data:") else {
                continue;
            };
            let payload = data.trim();
            if payload == "[DONE]" {
                for ev in tr.process_line(&alias, trimmed) {
                    yield Ok::<_, std::io::Error>(ev);
                }
                status = 200;
                completed = true;
                break;
            }
            if payload.is_empty() {
                continue;
            }
            t.first.get_or_insert(t.start.elapsed().as_millis() as i64);
            let Ok(v) = serde_json::from_str::<Value>(payload) else {
                status = 502;
                break;
            };
            if !v.is_object() || has_error_value(&v) {
                status = 502;
                break;
            }
            if t.meter.get("first_text_ms").is_none() && has_text(&v) {
                t.meter["first_text_ms"] = json!(t.start.elapsed().as_millis() as i64);
            }
            t.record(&v);
            for ev in tr.process_line(&alias, trimmed) {
                if ev.contains("event: message_stop") {
                    completed = true;
                }
                yield Ok(ev);
            }
        }
        if !completed && status == 0 {
            let events = tr.finish_eof();
            if tr.is_done() || events.iter().any(|e| e.contains("event: message_stop")) {
                for ev in events {
                    yield Ok(ev);
                }
                status = 200;
            } else {
                status = 502;
            }
        } else if completed && status == 0 {
            status = 200;
        }
        if status == 200 {
            t.finish(200).await;
        } else {
            let fail_status = if status == 0 || status == 200 { 502 } else { status };
            t.detail = Some(detail);
            t.finish(fail_status).await;
            let ev = translate::error_event(translate::Mode::Messages, detail);
            if !ev.is_empty() {
                yield Ok(ev);
            }
        }
    };
    (
        [
            ("content-type", "text/event-stream"),
            ("x-accel-buffering", "no"),
        ],
        Body::from_stream(stream),
    )
        .into_response()
}

fn messages_error(status: u16, message: &str) -> Response {
    let kind = match status {
        400 | 404 | 408 | 413 | 422 => "invalid_request_error",
        401 => "authentication_error",
        403 => "permission_error",
        429 => "rate_limit_error",
        503 | 529 => "overloaded_error",
        _ => "api_error",
    };
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        Json(json!({"type": "error", "error": {"type": kind, "message": message}})),
    )
        .into_response()
}

fn chat_kind_guard(kind: &str) -> Result<()> {
    match kind {
        "image" => Err(Error(
            400,
            "模型是图片生成模型：请用 POST /v1/images/generations（body 含 prompt），不是 /v1/chat/completions",
        )),
        "video" => Err(Error(
            400,
            "模型是视频生成模型：请用 POST /api/v3/contents/generations/tasks（火山方舟任务协议），不是 /v1/chat/completions",
        )),
        _ => Ok(()),
    }
}

async fn serve(s: Shared, request: Request, mode: translate::Mode) -> Result<Response> {
    let start = Instant::now();
    let slot = s.runtime.admit()?;
    let h = request.headers().clone();
    let Json(v) = tokio::time::timeout(
        Duration::from_secs(15),
        Json::<Value>::from_request(request, &s),
    )
    .await
    .map_err(|_| Error(408, "读取请求超时"))?
    .map_err(|e| Error(e.status().as_u16(), "请求体无效或过大"))?;
    if s.runtime
        .draining
        .load(std::sync::atomic::Ordering::Acquire)
    {
        return Err(Error(503, "网关正在排空"));
    }
    let (app, scope) = authorize(&s, &h).await?;
    let alias = v["model"]
        .as_str()
        .filter(|a| !a.is_empty() && a.len() <= 128)
        .ok_or(Error(400, "需要有效的模型名"))?
        .to_owned();
    if scope.as_ref().is_some_and(|a| a != &alias) {
        return Err(Error(403, "模型未授权"));
    }
    let cfg = s.config.read().await.clone();
    let session_key = session::session_key_of_request(&h, &v);
    let sticky_key = session::sticky_key_of_request(&h, &v);
    let route = match routing::resolve(&s, &alias, &cfg, &session_key).await? {
        routing::Resolution::Found(route) => route,
        routing::Resolution::Ambiguous => {
            return Err(Error(400, "模型在多个平台存在，请用 provider:model 指定"));
        }
        routing::Resolution::NotFound => return Err(Error(403, "模型未发布")),
    };
    chat_kind_guard(&route.kind)?;
    let original = v.clone();
    let client_stream = translate::client_stream(mode, &v);
    let payload = translate::request(mode, &v)?;
    let upstream_stream = match mode {
        translate::Mode::Chat => client_stream,
        _ => true,
    };
    let rows = routing::candidate_rows(&s, &route, Some(&s.bases)).await?;
    let quota_cooling = if rows.is_empty() {
        routing::quota_cooling(&s, &route, Some(&s.bases)).await?
    } else {
        false
    };
    let id = secret::token()[..24].to_string();
    let client = config::client_from_ua(header(&h, "user-agent"));
    let protocol = match mode {
        translate::Mode::Chat => "chat",
        translate::Mode::Responses => "responses",
        translate::Mode::Messages => "messages",
    };
    sqlx::query(
        "INSERT INTO requests(id,app,model,account,streaming,protocol,client)
            VALUES($1,$2,$3,NULL,$4,$5,$6)",
    )
    .bind(&id)
    .bind(app)
    .bind(&alias)
    .bind(client_stream)
    .bind(protocol)
    .bind(&client)
    .execute(&s.db)
    .await?;
    let mut t = Trace::new(
        &s,
        slot,
        id.clone(),
        start,
        &alias,
        route.pricing.clone(),
        cfg.effective_usd_cny(),
    );
    let mut selected: Option<(Ticket, UpBody)> = None;
    let mut last_err: Option<AttemptError> = None;
    let mut gate_hit = false;
    let mut pass = 0u8;
    'passes: loop {
        let mut tried: HashSet<i32> = HashSet::new();
        let mut pass_gate = false;
        let mut pass_last: Option<AttemptError> = None;
        loop {
            let Some((ticket, index)) = s.pool.acquire(&rows, &tried, &sticky_key) else {
                break;
            };
            let row = &rows[index];
            let acct: i32 = row.get("id");
            let pid: i32 = row.get("provider");
            let upstream: String = row.get("upstream");
            tried.insert(acct);
            let base = row.get::<&str, _>("base");
            let live = s
                .pool
                .live_guard(&client, &routing::provider_id(base));
            sqlx::query("UPDATE requests SET account=$1 WHERE id=$2")
                .bind(acct)
                .bind(&id)
                .execute(&s.db)
                .await?;
            let started = Instant::now();
            match attempt_upstream(&s, row, &payload, upstream_stream, &cfg, &session_key).await {
                Ok(body) => {
                    t.record_attempt(
                        acct,
                        pid,
                        &upstream,
                        200,
                        started.elapsed().as_millis() as i64,
                        None,
                    );
                    if route.published {
                        bump_channel(&s, &route.public, &routing::provider_id(base), &upstream, true)
                            .await;
                    }
                    t.live = Some(live);
                    selected = Some((ticket, body));
                    break 'passes;
                }
                Err(att) => {
                    t.record_attempt(
                        acct,
                        pid,
                        &upstream,
                        att.status,
                        started.elapsed().as_millis() as i64,
                        Some(att.message),
                    );
                    if route.published {
                        bump_channel(&s, &route.public, &routing::provider_id(base), &upstream, false)
                            .await;
                    }
                    drop(live);
                    if att.retryable {
                        pass_gate = true;
                    }
                    pass_last = Some(att);
                    drop(ticket);
                }
            }
        }
        if let Some(e) = pass_last {
            last_err = Some(e);
        }
        if pass_gate {
            gate_hit = true;
        }
        if pass == 0 && pass_gate {
            pass += 1;
            tokio::time::sleep(Duration::from_secs(3)).await;
            continue 'passes;
        }
        break;
    }
    let (ticket, body) = match selected {
        Some(selected) => selected,
        None => {
            let err = if let Some(att) = last_err {
                Error(final_status(att.status), att.message)
            } else if gate_hit {
                Error(502, "上游风控拦截，退避重试后仍失败")
            } else if quota_cooling {
                Error(429, qodercn::QUOTA_MESSAGE)
            } else {
                Error(503, "没有可用账号或容量已满")
            };
            t.detail = Some(err.1);
            let mut response = err.into_response();
            t.finish(response.status().as_u16()).await;
            response
                .headers_mut()
                .insert("x-request-id", id.parse().unwrap());
            return Ok(response);
        }
    };
    if client_stream {
        let res = match mode {
            translate::Mode::Chat => sse_chat(body, alias.clone(), t, ticket),
            translate::Mode::Responses => {
                responses_stream(body, alias.clone(), original, payload, t, ticket)
            }
            translate::Mode::Messages => {
                messages_stream(body, alias.clone(), original, t, ticket)
            }
        };
        let mut res = res;
        res.headers_mut()
            .insert("x-request-id", id.parse().unwrap());
        return Ok(res);
    }
    let result = match mode {
        translate::Mode::Chat => plain_chat(body, &alias, &mut t).await,
        translate::Mode::Responses => {
            let root = aggregate_chat_sse(body, &alias, &mut t).await;
            match root {
                Ok(root) => Ok(Json(translate::responses_non_stream(
                    &original, &payload, &root,
                ))
                .into_response()),
                Err(e) => Err(e),
            }
        }
        translate::Mode::Messages => {
            let root = aggregate_chat_sse(body, &alias, &mut t).await;
            match root {
                Ok(mut root) => {
                    root["model"] = json!(alias);
                    Ok(Json(translate::claude_non_stream(&original, &root)).into_response())
                }
                Err(e) => Err(e),
            }
        }
    };
    drop(ticket);
    t.detail = result.as_ref().err().map(|e| e.1);
    let mut response = result.into_response();
    t.finish(response.status().as_u16()).await;
    response
        .headers_mut()
        .insert("x-request-id", id.parse().unwrap());
    Ok(response)
}
pub async fn chat(State(s): State<Shared>, request: Request) -> Result<Response> {
    serve(s, request, translate::Mode::Chat).await
}
pub async fn responses(State(s): State<Shared>, request: Request) -> Result<Response> {
    serve(s, request, translate::Mode::Responses).await
}
pub async fn messages(State(s): State<Shared>, request: Request) -> Response {
    match serve(s, request, translate::Mode::Messages).await {
        Ok(response) => response,
        Err(e) => messages_error(e.0, e.1),
    }
}

// ── Images ───────────────────────────────────────────────

const IMAGE_UNSUPPORTED: &str = "所选渠道均不支持图片生成（当前仅豆包 Seedream 提供）";
const IMAGE_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36";

#[derive(Debug)]
pub(crate) struct ImageError {
    pub(crate) status: u16,
    pub(crate) code: &'static str,
    pub(crate) message: String,
}
pub(crate) fn image_err(status: u16, code: &'static str, message: impl Into<String>) -> ImageError {
    ImageError {
        status,
        code,
        message: message.into(),
    }
}
impl From<Error> for ImageError {
    fn from(e: Error) -> Self {
        let code = match e.0 {
            401 => "unauthorized",
            403 => "forbidden",
            408 => "timeout",
            409 => "conflict",
            413 => "payload_too_large",
            429 => "rate_limit_exceeded",
            503 => "service_unavailable",
            _ => "error",
        };
        Self {
            status: e.0,
            code,
            message: e.1.to_owned(),
        }
    }
}
impl From<sqlx::Error> for ImageError {
    fn from(e: sqlx::Error) -> Self {
        Error::from(e).into()
    }
}
impl IntoResponse for ImageError {
    fn into_response(self) -> Response {
        let kind = match self.status {
            400 | 404 | 408 | 413 | 422 => "invalid_request_error",
            401 => "authentication_error",
            403 => "permission_error",
            429 => "rate_limit_error",
            502 | 503 | 504 => "server_error",
            _ => "api_error",
        };
        (
            StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(json!({
                "error": {
                    "message": self.message,
                    "type": kind,
                    "param": null,
                    "code": self.code
                }
            })),
        )
            .into_response()
    }
}

#[derive(Clone)]
enum ImageItem {
    Url(String),
    B64(String),
}

struct ImageRequestSpec {
    prompt: String,
    size: String,
    ratio: String,
    n: i64,
    response_format: String,
}

struct ImageOutcome {
    items: Vec<ImageItem>,
    #[allow(dead_code)]
    revised_prompt: Option<String>,
}

fn image_base_supported(base: &str) -> bool {
    base == "cpa://doubao" || (base != qodercn::BASE && !providers::native(base))
}

async fn fetch_as_b64(url: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(url).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let client = reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(60))
        .redirect(reqwest::redirect::Policy::limited(5))
        .build()
        .ok()?;
    let mut resp = tokio::time::timeout(
        Duration::from_secs(60),
        client.get(parsed).header("User-Agent", IMAGE_UA).send(),
    )
    .await
    .ok()?
    .ok()?;
    if resp.status() != 200 {
        return None;
    }
    let mut raw = Vec::new();
    loop {
        let chunk = tokio::time::timeout(Duration::from_secs(60), resp.chunk())
            .await
            .ok()?
            .ok()?;
        match chunk {
            Some(chunk) => {
                let remain = 32 * 1024 * 1024usize.saturating_sub(raw.len());
                if remain == 0 {
                    break;
                }
                let take = chunk.len().min(remain);
                raw.extend_from_slice(&chunk[..take]);
                if raw.len() >= 32 * 1024 * 1024 {
                    break;
                }
            }
            None => break,
        }
    }
    Some(translate::base64_encode(&raw))
}

fn image_payload(spec: &ImageRequestSpec) -> Value {
    let mut v = json!({"prompt": spec.prompt, "n": spec.n});
    if !spec.size.is_empty() {
        v["size"] = json!(spec.size);
    }
    if !spec.ratio.is_empty() {
        v["ratio"] = json!(spec.ratio);
    }
    if !spec.response_format.is_empty() {
        v["response_format"] = json!(spec.response_format);
    }
    v
}

async fn attempt_image(
    s: &Shared,
    r: &PgRow,
    spec: &ImageRequestSpec,
    cfg: &config::GatewayConfig,
    session_key: &str,
) -> std::result::Result<ImageOutcome, AttemptError> {
    let base = r.get::<&str, _>("base");
    let name = r.get::<&str, _>("name");
    let secret = s
        .vault
        .open(&format!("{base}|{name}"), r.get("secret"))
        .ok_or(Error(503, "无法读取凭据"))?;
    let mut v = image_payload(spec);
    v["model"] = json!(r.get::<&str, _>("upstream"));
    if base == "cpa://doubao" {
        let acct: i32 = r.get("id");
        let extra = config::provider_extra(
            &s.db,
            acct,
            cfg,
            (!session_key.is_empty()).then_some(session_key),
            cfg.schedule.tasks_enabled,
        )
        .await
        .unwrap_or_else(|_| json!({}));
        match providers::image(s, r, &secret, &v, Some(&extra)).await {
            Ok(header) => {
                let urls: Vec<ImageItem> = header["urls"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .filter(|u| !u.is_empty())
                    .map(|u| ImageItem::Url(u.to_owned()))
                    .collect();
                if urls.is_empty() {
                    return Err(AttemptError {
                        status: 502,
                        message: "上游未返回图片",
                        retryable: false,
                    });
                }
                let revised = header["revised_prompt"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                note_success(s, r).await;
                Ok(ImageOutcome {
                    items: urls,
                    revised_prompt: revised,
                })
            }
            Err(att) => {
                if !att.retryable {
                    punish(s, r, att.status, None, att.message, "").await?;
                }
                Err(att)
            }
        }
    } else {
        let request = s
            .client
            .post(format!("{base}/images/generations"))
            .bearer_auth(&secret)
            .json(&v);
        let mut resp = match tokio::time::timeout(Duration::from_secs(600), request.send()).await {
            Err(_) => {
                return Err(AttemptError {
                    status: 504,
                    message: "等待上游超时",
                    retryable: false,
                });
            }
            Ok(Err(_)) => {
                return Err(AttemptError {
                    status: 502,
                    message: "连接上游失败",
                    retryable: false,
                });
            }
            Ok(Ok(resp)) => resp,
        };
        let status = resp.status().as_u16();
        if status != 200 {
            let retry_after = header(resp.headers(), "retry-after")
                .parse::<i32>()
                .ok();
            let mut sampled = Vec::new();
            loop {
                match tokio::time::timeout(Duration::from_secs(10), resp.chunk()).await {
                    Ok(Ok(Some(chunk))) => {
                        let take = chunk.len().min(65536usize.saturating_sub(sampled.len()));
                        sampled.extend_from_slice(&chunk[..take]);
                        if sampled.len() >= 65536 {
                            break;
                        }
                    }
                    _ => break,
                }
            }
            let text = String::from_utf8_lossy(&sampled);
            let att = AttemptError {
                status,
                message: "上游图片生成失败",
                retryable: false,
            };
            punish(s, r, status, retry_after, att.message, &text).await?;
            return Err(att);
        }
        let mut raw = Vec::new();
        loop {
            let chunk = match tokio::time::timeout(Duration::from_secs(60), resp.chunk()).await {
                Err(_) => {
                    return Err(AttemptError {
                        status: 504,
                        message: "等待上游超时",
                        retryable: false,
                    });
                }
                Ok(Err(_)) => {
                    return Err(AttemptError {
                        status: 502,
                        message: "读取上游响应中断",
                        retryable: false,
                    });
                }
                Ok(Ok(chunk)) => chunk,
            };
            let Some(chunk) = chunk else {
                break;
            };
            if raw.len() + chunk.len() > 32 * 1024 * 1024 {
                return Err(AttemptError {
                    status: 502,
                    message: "上游响应过大",
                    retryable: false,
                });
            }
            raw.extend_from_slice(&chunk);
        }
        let root: Value = serde_json::from_slice(&raw).map_err(|_| AttemptError {
            status: 502,
            message: "上游响应格式无效",
            retryable: false,
        })?;
        if has_error_value(&root) {
            return Err(AttemptError {
                status: 502,
                message: "上游返回错误",
                retryable: false,
            });
        }
        let mut items = Vec::new();
        if let Some(data) = root["data"].as_array() {
            for entry in data {
                if let Some(url) = entry["url"].as_str().filter(|s| !s.is_empty()) {
                    items.push(ImageItem::Url(url.to_owned()));
                } else if let Some(b64) = entry["b64_json"].as_str().filter(|s| !s.is_empty()) {
                    items.push(ImageItem::B64(b64.to_owned()));
                }
            }
        }
        if items.is_empty() {
            return Err(AttemptError {
                status: 502,
                message: "上游未返回图片",
                retryable: false,
            });
        }
        let revised = root["revised_prompt"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        note_success(s, r).await;
        Ok(ImageOutcome {
            items,
            revised_prompt: revised,
        })
    }
}

async fn images_inner(s: Shared, request: Request) -> std::result::Result<Response, ImageError> {
    let start = Instant::now();
    let slot = s.runtime.admit()?;
    let h = request.headers().clone();
    let (app, scope) = authorize(&s, &h).await.map_err(ImageError::from)?;
    if request.method() != Method::POST {
        return Err(image_err(405, "method_not_allowed", "POST only"));
    }
    let bytes = tokio::time::timeout(
        Duration::from_secs(15),
        axum::body::to_bytes(request.into_body(), 8 * 1024 * 1024),
    )
    .await
    .map_err(|_| image_err(408, "timeout", "读取请求超时"))?
    .map_err(|_| image_err(413, "payload_too_large", "请求体无效或过大"))?;
    let body_value: Value = serde_json::from_slice(&bytes)
        .map_err(|_| image_err(400, "invalid_json", "请求体不是合法 JSON"))?;
    if !body_value.is_object() {
        return Err(image_err(400, "invalid_json", "请求体不是合法 JSON"));
    }
    let get_str = |key: &str| -> std::result::Result<String, ImageError> {
        match body_value.get(key) {
            None | Some(Value::Null) => Ok(String::new()),
            Some(Value::String(s)) => Ok(s.clone()),
            _ => Err(image_err(400, "invalid_json", "请求体不是合法 JSON")),
        }
    };
    let model = get_str("model")?;
    let prompt = get_str("prompt")?;
    let size = get_str("size")?;
    let ratio = get_str("ratio")?;
    let response_format = get_str("response_format")?;
    let n = match body_value.get("n") {
        None | Some(Value::Null) => 0,
        Some(v) => v
            .as_i64()
            .ok_or_else(|| image_err(400, "invalid_json", "请求体不是合法 JSON"))?,
    };
    if prompt.trim().is_empty() {
        return Err(image_err(400, "missing_prompt", "缺少 prompt"));
    }
    if scope.as_ref().is_some_and(|a| a != &model) {
        return Err(image_err(403, "forbidden", "模型未授权"));
    }
    if s.runtime
        .draining
        .load(std::sync::atomic::Ordering::Acquire)
    {
        return Err(image_err(503, "service_unavailable", "网关正在排空"));
    }
    let cfg = s.config.read().await.clone();
    let route = match routing::resolve(&s, &model, &cfg, "").await {
        Ok(routing::Resolution::Found(route)) => route,
        Ok(routing::Resolution::Ambiguous) => {
            return Err(image_err(
                400,
                "model_not_found",
                "模型在多个平台存在，请用 provider:model 指定",
            ));
        }
        Ok(routing::Resolution::NotFound) => {
            return Err(image_err(400, "model_not_found", "模型不存在或未发布"));
        }
        Err(e) => return Err(ImageError::from(e)),
    };
    if route.kind == "video" {
        return Err(image_err(
            400,
            "wrong_endpoint",
            "模型是视频生成模型：请用 POST /api/v3/contents/generations/tasks（异步任务），不是 /v1/images/generations",
        ));
    }
    let image_bases: Vec<String> = s
        .bases
        .iter()
        .filter(|b| image_base_supported(b))
        .cloned()
        .collect();
    let rows = routing::candidate_rows(&s, &route, Some(&image_bases))
        .await
        .map_err(ImageError::from)?;
    let quota_cooling = if rows.is_empty() {
        routing::quota_cooling(&s, &route, Some(&image_bases))
            .await
            .map_err(ImageError::from)?
    } else {
        false
    };
    if rows.is_empty() {
        if quota_cooling {
            return Err(image_err(429, "rate_limit_exceeded", qodercn::QUOTA_MESSAGE));
        }
        return Err(image_err(502, "image_failed", IMAGE_UNSUPPORTED));
    }
    let id = secret::token()[..24].to_string();
    let client = config::client_from_ua(header(&h, "user-agent"));
    sqlx::query(
        "INSERT INTO requests(id,app,model,account,streaming,protocol,client)
            VALUES($1,$2,$3,NULL,$4,$5,$6)",
    )
    .bind(&id)
    .bind(app)
    .bind(&model)
    .bind(false)
    .bind("image")
    .bind(&client)
    .execute(&s.db)
    .await
    .map_err(ImageError::from)?;
    let mut t = Trace::new(
        &s,
        slot,
        id.clone(),
        start,
        &model,
        route.pricing.clone(),
        cfg.effective_usd_cny(),
    );
    let spec = ImageRequestSpec {
        prompt: prompt.trim().to_owned(),
        size,
        ratio,
        n,
        response_format: response_format.clone(),
    };
    let mut tried: HashSet<i32> = HashSet::new();
    let mut held_ticket: Option<Ticket> = None;
    let mut outcome: Option<ImageOutcome> = None;
    let mut last_err: Option<AttemptError> = None;
    let mut chosen: Option<usize> = None;
    loop {
        let Some((ticket, index)) = s.pool.acquire(&rows, &tried, "") else {
            break;
        };
        let row = &rows[index];
        let acct: i32 = row.get("id");
        let pid: i32 = row.get("provider");
        let upstream: String = row.get("upstream");
        tried.insert(acct);
        let base = row.get::<&str, _>("base");
        let live = s
            .pool
            .live_guard(&client, &routing::provider_id(base));
        if let Err(e) = sqlx::query("UPDATE requests SET account=$1 WHERE id=$2")
            .bind(acct)
            .bind(&id)
            .execute(&s.db)
            .await
        {
            let err = ImageError::from(Error::from(e));
            t.detail = Some("数据库请求失败");
            t.finish(err.status).await;
            return Err(err);
        }
        let started = Instant::now();
        match attempt_image(&s, row, &spec, &cfg, "").await {
            Ok(res) => {
                t.record_attempt(
                    acct,
                    pid,
                    &upstream,
                    200,
                    started.elapsed().as_millis() as i64,
                    None,
                );
                if route.published {
                    bump_channel(&s, &route.public, &routing::provider_id(base), &upstream, true)
                        .await;
                }
                t.live = Some(live);
                held_ticket = Some(ticket);
                outcome = Some(res);
                chosen = Some(index);
                break;
            }
            Err(att) => {
                t.record_attempt(
                    acct,
                    pid,
                    &upstream,
                    att.status,
                    started.elapsed().as_millis() as i64,
                    Some(att.message),
                );
                if route.published {
                    bump_channel(&s, &route.public, &routing::provider_id(base), &upstream, false)
                        .await;
                }
                drop(live);
                last_err = Some(att);
                drop(ticket);
            }
        }
    }
    let Some(mut outcome) = outcome else {
        let message = last_err
            .map(|e| e.message.to_owned())
            .unwrap_or_else(|| IMAGE_UNSUPPORTED.to_owned());
        t.detail = Some(last_err.map(|e| e.message).unwrap_or(IMAGE_UNSUPPORTED));
        t.finish(502).await;
        return Err(image_err(502, "image_failed", message));
    };
    if spec.n > 0 {
        let limit = usize::try_from(spec.n).unwrap_or(usize::MAX);
        if outcome.items.len() > limit {
            outcome.items.truncate(limit);
        }
    }
    if outcome.items.is_empty() {
        t.detail = Some("上游未返回图片");
        t.finish(502).await;
        return Err(image_err(502, "image_failed", "上游未返回图片"));
    }
    let mut data = Vec::new();
    for item in outcome.items {
        match (spec.response_format.as_str(), item) {
            ("b64_json", ImageItem::B64(b)) => data.push(json!({"b64_json": b})),
            ("b64_json", ImageItem::Url(u)) => match fetch_as_b64(&u).await {
                Some(b) => data.push(json!({"b64_json": b})),
                None => data.push(json!({"url": u})),
            },
            (_, ImageItem::Url(u)) => data.push(json!({"url": u})),
            (_, ImageItem::B64(b)) => data.push(json!({"b64_json": b})),
        }
    }
    let count = data.len();
    t.set_calls(count as i64, "image");
    if let Some(index) = chosen {
        let row = &rows[index];
        let acct: i32 = row.get("id");
        let upstream: String = row.get("upstream");
        let _ = config::record_counter(&s.db, acct, "image", &upstream, count as i64).await;
    }
    let out = json!({
        "created": translate::unix_now(),
        "data": data,
        "usage": {
            "generated_images": count,
            "output_tokens": count * 1327,
            "total_tokens": count * 1327
        }
    });
    t.record(&out);
    t.finish(200).await;
    drop(held_ticket);
    let mut response = Json(out).into_response();
    response
        .headers_mut()
        .insert("x-request-id", id.parse().unwrap());
    Ok(response)
}

pub async fn images(State(s): State<Shared>, request: Request) -> Response {
    match images_inner(s, request).await {
        Ok(response) => response,
        Err(e) => e.into_response(),
    }
}
