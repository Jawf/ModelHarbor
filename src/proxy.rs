use super::*;
use axum::{
    body::Body,
    extract::{FromRequest, Path, State},
};
use sqlx::{Row, postgres::PgRow};
#[derive(Default)]
struct Counters {
    busy: HashMap<i32, u32>,
    last: i32,
}
#[derive(Default, Clone)]
pub struct Scheduler(Arc<Mutex<Counters>>);
struct Ticket(Scheduler, i32);
impl Drop for Ticket {
    fn drop(&mut self) {
        let mut guard = self.0.0.lock().unwrap();
        if let Some(n) = guard.busy.get_mut(&self.1) {
            *n -= 1;
        }
    }
}
impl Scheduler {
    pub fn active(&self, id: i32) -> u32 {
        self.0.lock().unwrap().busy.get(&id).copied().unwrap_or(0)
    }
    fn acquire(&self, rows: Vec<PgRow>) -> Option<(Ticket, PgRow)> {
        let mut g = self.0.lock().unwrap();
        let rank = |r: &PgRow| {
            let id: i32 = r.get("id");
            let limit = r.get::<i32, _>("capacity") as u32;
            let n = g.busy.get(&id).copied().unwrap_or(0);
            (
                r.get::<i32, _>("priority"),
                n * 100000 / limit,
                id <= g.last,
                id,
            )
        };
        let row = rows
            .into_iter()
            .filter(|r| rank(r).1 < 100000)
            .min_by_key(rank)?;
        let id = row.get("id");
        *g.busy.entry(id).or_default() += 1;
        g.last = id;
        Some((Ticket(self.clone(), id), row))
    }
}
fn api_token(h: &HeaderMap) -> Option<&str> {
    header(h, "authorization")
        .strip_prefix("Bearer ")
        .or_else(|| {
            let key = header(h, "x-api-key").trim();
            (!key.is_empty()).then_some(key)
        })
        .map(str::trim)
        .filter(|t| t.starts_with("mh-"))
}
async fn authorize(s: &App, h: &HeaderMap) -> Result<(i32, Option<String>)> {
    let token = api_token(h).ok_or(Error(401, "需要应用密钥"))?;
    sqlx::query_as("SELECT id,CASE WHEN gateway_secret IS NULL THEN alias END FROM apps WHERE enabled AND digest=$1 AND (NOT $2 OR gateway_secret IS NULL)")
        .bind(secret::hash(token)).bind(s.runtime.production)
        .fetch_optional(&s.db)
        .await?
        .ok_or(Error(401, "密钥无效或已撤销"))
}
pub async fn models(State(s): State<Shared>, h: HeaderMap) -> Result<Json<Value>> {
    let (_, alias) = authorize(&s, &h).await?;
    let ids:Vec<String>=sqlx::query_scalar("SELECT DISTINCT alias FROM routes WHERE enabled AND ($1::text IS NULL OR alias=$1) ORDER BY alias")
        .bind(alias).fetch_all(&s.db).await?;
    let rows: Vec<_> = ids
        .into_iter()
        .map(|id| json!({"id":id,"object":"model","owned_by":"modelharbor","created":0}))
        .collect();
    Ok(Json(json!({"object":"list","data":rows})))
}
pub async fn model(
    State(s): State<Shared>,
    h: HeaderMap,
    Path(alias): Path<String>,
) -> Result<Json<Value>> {
    let (_, scope) = authorize(&s, &h).await?;
    if scope.as_ref().is_some_and(|a| a != &alias) {
        return Err(Error(403, "模型未授权"));
    }
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM routes WHERE alias=$1 AND enabled)")
            .bind(&alias)
            .fetch_one(&s.db)
            .await?;
    if !exists {
        return Err(Error(404, "模型不存在或未发布"));
    }
    Ok(Json(json!({
        "id": alias,
        "object": "model",
        "owned_by": "modelharbor",
        "created": 0
    })))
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
}
impl Trace {
    fn record(&mut self, v: &Value) {
        let u = &v["usage"];
        if !u.is_object() {
            return;
        }
        self.tokens = tokens(v).or(self.tokens);
        for (name, value) in [
            ("input", &u["prompt_tokens"]),
            ("output", &u["completion_tokens"]),
            ("cached", &u["prompt_tokens_details"]["cached_tokens"]),
        ] {
            if let Some(n) = value.as_i64().filter(|n| *n >= 0) {
                self.meter[name] = json!(n)
            }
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

    async fn finish(&mut self, status: u16) {
        let result = sqlx::query(
            "UPDATE requests SET status=$1,elapsed_ms=$2,first_ms=$3,tokens=$4,detail=$6,meter=$7
            WHERE id=$5 AND status=0",
        )
        .bind(status as i32)
        .bind(self.start.elapsed().as_millis() as i64)
        .bind(self.first)
        .bind(self.tokens)
        .bind(&self.id)
        .bind(self.detail)
        .bind(&self.meter)
        .execute(&self.db)
        .await;
        if result.is_err() {
            eprintln!("request metadata persistence failed");
        } else {
            self.finished = true;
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
async fn next(r: &mut reqwest::Response) -> Result<Option<axum::body::Bytes>> {
    tokio::time::timeout(Duration::from_secs(60), r.chunk())
        .await
        .map_err(|_| Error(504, "上游空闲超时"))?
        .map_err(|_| Error(502, "上游中断"))
}
async fn forward(s: &Shared, r: &PgRow, mut v: Value, stream: bool) -> Result<reqwest::Response> {
    let base = r.get::<&str, _>("base");
    let name = r.get::<&str, _>("name");
    let secret = s
        .vault
        .open(&format!("{base}|{name}"), r.get("secret"))
        .ok_or(Error(503, "无法读取凭据"))?;
    v["model"] = json!(r.get::<&str, _>("upstream"));
    let mut reason = "上游拒绝请求，未自动重放";
    let resp = if base == qodercn::BASE || providers::native(base) {
        match tokio::time::timeout(Duration::from_secs(60), async {
            if base == qodercn::BASE {
                qodercn::send(s, r, &secret, &v, stream).await
            } else {
                providers::send(s, r, &secret, &v, stream).await
            }
        })
        .await
        .map_err(|_| Error(504, "等待上游超时"))?
        {
            Ok(r) => r,
            Err(Error(status @ (401 | 403 | 429), message)) => {
                reason = message;
                axum::http::Response::builder()
                    .status(status)
                    .body(String::new())
                    .unwrap()
                    .into()
            }
            Err(e) => return Err(e),
        }
    } else {
        let request = s
            .client
            .post(format!("{base}/chat/completions"))
            .bearer_auth(secret)
            .json(&v);
        tokio::time::timeout(Duration::from_secs(60), request.send())
            .await
            .map_err(|_| Error(504, "等待上游超时"))?
            .map_err(|_| Error(502, "连接上游失败"))?
    };
    let status = resp.status().as_u16();
    if status != 200 {
        let id = r.get::<i32, _>("id");
        if status == 429 {
            let wait = header(resp.headers(), "retry-after")
                .parse::<i32>()
                .unwrap_or(60)
                .max(1);
            sqlx::query(
                "UPDATE accounts SET cooldown=GREATEST(cooldown,now()+$1*interval
            '1 second'),reason=$4,quota_due=CASE WHEN $4::text IS NOT NULL THEN now() ELSE quota_due END WHERE id=$2 AND secret=$3 AND enabled",
            )
            .bind(wait as f64)
            .bind(id)
            .bind(r.get::<Vec<u8>, _>("secret"))
            .bind((reason == qodercn::QUOTA_MESSAGE).then_some("额度已达上限"))
            .execute(&s.db)
            .await?;
        } else if matches!(status, 401 | 403) {
            sqlx::query(
                "UPDATE accounts SET enabled=false,reason='授权异常' WHERE id=$1 AND
            secret=$2 AND enabled",
            )
            .bind(id)
            .bind(r.get::<Vec<u8>, _>("secret"))
            .execute(&s.db)
            .await?;
        }
        return Err(Error(
            match status {
                400 | 422 | 429 | 503 | 504 => status,
                _ => 502,
            },
            reason,
        ));
    }
    if stream && !header(resp.headers(), "content-type").starts_with("text/event-stream") {
        return Err(Error(502, "上游未返回事件流"));
    }

    Ok(resp)
}
async fn plain(
    mut r: reqwest::Response,
    alias: &str,
    t: &mut Trace,
    mode: translate::Mode,
) -> Result<Response> {
    let mut buf = vec![];
    while let Some(part) = next(&mut r).await? {
        t.first.get_or_insert(t.start.elapsed().as_millis() as i64);
        if buf.len() + part.len() > 16 * 1024 * 1024 {
            return Err(Error(502, "上游响应过大"));
        }
        buf.extend_from_slice(&part)
    }
    let mut v: Value = serde_json::from_slice(&buf).map_err(|_| Error(502, "响应格式无效"))?;
    if !v["choices"].is_array() {
        return Err(Error(502, "上游未返回对话结果"));
    }
    t.record(&v);
    match mode {
        translate::Mode::Chat => {
            v["model"] = json!(alias);
            Ok(Json(v).into_response())
        }
        translate::Mode::Responses => {
            let acc = translate::Accum::from_chat(&v);
            let id = format!("resp_{}", &secret::token()[..24]);
            let out = translate::responses_response(&acc, alias, &id, translate::unix_now());
            Ok(Json(out).into_response())
        }
        translate::Mode::Messages => {
            let acc = translate::Accum::from_chat(&v);
            let id = format!("msg_{}", &secret::token()[..24]);
            let out = translate::messages_response(&acc, alias, &id);
            Ok(Json(out).into_response())
        }
    }
}
fn sse_chat(mut r: reqwest::Response, alias: String, mut t: Trace, ticket: Ticket) -> Response {
    let stream = async_stream::stream! {
    let _ticket=ticket;
    let mut buffer=Vec::new();
    let mut status=502;
    'read:loop{
    let chunk=match next(&mut r).await{Ok(Some(c))=>c,Ok(None)=>break,Err(e) => {status=e.0;break}};
    t.first.get_or_insert(t.start.elapsed().as_millis() as i64);
    for &b in &chunk{
    if b!=b'\n'{if buffer.len()>=1024*1024{break 'read}buffer.push(b);continue}
    if let Some(data)=buffer.strip_prefix(b"data:"){
    let Ok(data)=std::str::from_utf8(data) else{break 'read};
    if data.trim()=="[DONE]"{status=200;break 'read}
    let Ok(mut v)=serde_json::from_str::<Value>(data) else{break 'read};
    if !v.is_object()||v.get("error").is_some(){break 'read}
    if t.meter.get("first_text_ms").is_none() && has_text(&v) {
        t.meter["first_text_ms"]=json!(t.start.elapsed().as_millis() as i64);
    }
    t.record(&v);
    v["model"]=json!(alias);
    yield Ok::<_,std::io::Error>(format!("data: {v}\n\n"));
    }
    buffer.clear();
    }
    }
    if status!=200{t.detail=Some(if status==504{"上游事件流超时"}else{"上游事件流中断，未收到完整结果"})}
    t.finish(status).await;
    if status==200{yield Ok("data: [DONE]\n\n".to_string());} else {yield Err(std::io::Error::other("incomplete event stream"));}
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
fn sse_translate(
    mut r: reqwest::Response,
    mode: translate::Mode,
    alias: String,
    mut t: Trace,
    ticket: Ticket,
) -> Response {
    let id = match mode {
        translate::Mode::Responses => format!("resp_{}", &secret::token()[..24]),
        translate::Mode::Messages => format!("msg_{}", &secret::token()[..24]),
        translate::Mode::Chat => String::new(),
    };
    let created = translate::unix_now();
    let stream = async_stream::stream! {
        let _ticket = ticket;
        let mut buffer = Vec::new();
        let mut status = 502u16;
        let mut acc = translate::Accum::default();
        let mut responses = translate::ResponsesEncoder::new(id.clone(), alias.clone(), created);
        let mut messages = translate::AnthropicEncoder::new(id.clone(), alias.clone());
        let start = match mode {
            translate::Mode::Responses => responses.start_events(),
            translate::Mode::Messages => messages.start_events(),
            translate::Mode::Chat => vec![],
        };
        for ev in start {
            yield Ok::<_, std::io::Error>(ev);
        }
        'read: loop {
            let chunk = match next(&mut r).await {
                Ok(Some(c)) => c,
                Ok(None) => break,
                Err(e) => {
                    status = e.0;
                    break;
                }
            };
            t.first.get_or_insert(t.start.elapsed().as_millis() as i64);
            for &b in &chunk {
                if b != b'\n' {
                    if buffer.len() >= 1024 * 1024 {
                        break 'read;
                    }
                    buffer.push(b);
                    continue;
                }
                if let Some(data) = buffer.strip_prefix(b"data:") {
                    let Ok(data) = std::str::from_utf8(data) else {
                        break 'read;
                    };
                    if data.trim() == "[DONE]" {
                        status = 200;
                        break 'read;
                    }
                    let Ok(v) = serde_json::from_str::<Value>(data) else {
                        break 'read;
                    };
                    if !v.is_object() || v.get("error").is_some() {
                        break 'read;
                    }
                    if t.meter.get("first_text_ms").is_none() && has_text(&v) {
                        t.meter["first_text_ms"] = json!(t.start.elapsed().as_millis() as i64);
                    }
                    t.record(&v);
                    let delta = acc.push_chunk(&v);
                    let events = match mode {
                        translate::Mode::Responses => responses.delta_events(&acc, &delta),
                        translate::Mode::Messages => messages.delta_events(&acc, &delta),
                        translate::Mode::Chat => vec![],
                    };
                    for ev in events {
                        yield Ok(ev);
                    }
                }
                buffer.clear();
            }
        }
        let detail = if status == 504 {
            "上游事件流超时"
        } else {
            "上游事件流中断，未收到完整结果"
        };
        if status != 200 {
            t.detail = Some(detail);
        }
        t.finish(status).await;
        if status == 200 {
            let events = match mode {
                translate::Mode::Responses => responses.finish_events(&acc),
                translate::Mode::Messages => messages.finish_events(&acc),
                translate::Mode::Chat => vec![],
            };
            for ev in events {
                yield Ok(ev);
            }
        } else {
            let ev = match mode {
                translate::Mode::Responses => responses.error_event(detail),
                translate::Mode::Messages => messages.error_event(detail),
                translate::Mode::Chat => String::new(),
            };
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
    let lock = s.config.read().await;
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
    let (payload, stream) = translate::request(mode, v)?;
    let rows = sqlx::query(
        "SELECT
            a.id,a.name,a.capacity,a.secret,p.base,r.priority,r.upstream FROM
            routes r JOIN providers p ON r.provider=p.id JOIN accounts a ON
            p.id=a.provider WHERE r.alias=$1 AND r.enabled AND a.enabled AND a.reason IS DISTINCT FROM '额度已达上限' AND
            (a.cooldown IS NULL OR a.cooldown<=now()) AND p.base=ANY($2)",
    )
    .bind(&alias)
    .bind(&s.bases)
    .fetch_all(&s.db)
    .await?;
    if scope.is_none() && rows.is_empty() {
        let published: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM routes WHERE alias=$1 AND enabled)")
                .bind(&alias)
                .fetch_one(&s.db)
                .await?;
        if !published {
            return Err(Error(403, "模型未发布"));
        }
    }
    let quota_cooling = if rows.is_empty() {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM accounts a JOIN routes r ON a.provider=r.provider
            WHERE r.alias=$1 AND r.enabled AND a.enabled AND a.reason='额度已达上限')",
        )
        .bind(&alias)
        .fetch_one(&s.db)
        .await?
    } else {
        false
    };
    let pick = s.pool.acquire(rows);
    drop(lock);
    let id = secret::token()[..24].to_string();
    sqlx::query(
        "INSERT INTO requests(id,app,model,account,streaming)
            VALUES($1,$2,$3,$4,$5)",
    )
    .bind(&id)
    .bind(app)
    .bind(&alias)
    .bind(pick.as_ref().map(|p| p.0.1))
    .bind(stream)
    .execute(&s.db)
    .await?;
    let mut t = Trace {
        _slot: slot,
        db: s.db.clone(),
        id: id.clone(),
        start,
        first: None,
        tokens: None,
        detail: None,
        meter: json!({}),
        finished: false,
    };
    let result = match pick {
        None if quota_cooling => Err(Error(429, qodercn::QUOTA_MESSAGE)),
        None => Err(Error(503, "没有可用账号或容量已满")),
        Some((ticket, row)) => match forward(&s, &row, payload, stream).await {
            Err(e) => Err(e),
            Ok(resp) if stream => {
                let mut res = match mode {
                    translate::Mode::Chat => sse_chat(resp, alias, t, ticket),
                    _ => sse_translate(resp, mode, alias, t, ticket),
                };
                res.headers_mut()
                    .insert("x-request-id", id.parse().unwrap());
                return Ok(res);
            }
            Ok(resp) => plain(resp, &alias, &mut t, mode).await,
        },
    };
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
