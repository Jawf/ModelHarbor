use super::*;
use crate::proxy::{ImageError, image_err};
use axum::{
    extract::{Path, State},
    http::Method,
};
use ring::rand::{SecureRandom, SystemRandom};
use sqlx::Row;
use std::collections::HashSet;
use std::sync::{Mutex as StdMutex, OnceLock};

const VIDEO_UNSUPPORTED: &str = "所选渠道均不支持视频生成（当前仅豆包 Seedance 提供）";
const VIDEO_TIMEOUT: &str = "视频生成超时（20 分钟）";
const VIDEO_POLL_MS: u64 = 5_000;
const VIDEO_DEADLINE: Duration = Duration::from_secs(20 * 60);

#[derive(Debug)]
struct VideoAttemptError {
    status: u16,
    message: String,
}

#[derive(Debug)]
struct VideoCreateRequest {
    model: String,
    prompt: String,
    ratio: String,
    duration: i64,
}

fn video_base_supported(base: &str) -> bool {
    base == "cpa://doubao"
}

fn provider_key(base: &str) -> String {
    routing::provider_id(base)
}

fn is_flag_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

/// Strip Ark-style prompt flags (`--ratio 16:9 --duration 5`), backfilling
/// ratio/duration and preserving unknown flags in the prompt.
fn parse_video_flags(prompt: &str, ratio: &mut String, duration: &mut i64) -> String {
    let bytes = prompt.as_bytes();
    let mut out = String::new();
    let mut pos = 0usize;
    let mut copied = 0usize;
    while pos + 2 < bytes.len() {
        if bytes[pos] != b'-' || bytes[pos + 1] != b'-' {
            pos += 1;
            continue;
        }
        let mut j = pos + 2;
        while j < bytes.len() && (bytes[j].is_ascii_alphabetic() || bytes[j] == b'_') {
            j += 1;
        }
        if j == pos + 2 {
            pos += 1;
            continue;
        }
        let key = prompt[pos + 2..j].to_ascii_lowercase();
        let mut end = j;
        let mut val = "";
        if j < bytes.len() && (bytes[j] == b'=' || is_flag_space(bytes[j])) {
            while end < bytes.len() && (bytes[end] == b'=' || is_flag_space(bytes[end])) {
                end += 1;
            }
            if end < bytes.len() {
                let val_start = end;
                while end < bytes.len() && !is_flag_space(bytes[end]) {
                    end += 1;
                }
                val = &prompt[val_start..end];
            } else {
                end = j;
            }
        }
        let matched = &prompt[pos..end];
        out.push_str(&prompt[copied..pos]);
        match key.as_str() {
            "ratio" | "aspectratio" | "ar" => {
                if !val.is_empty() {
                    *ratio = val.to_owned();
                }
            }
            "duration" => {
                if let Ok(d) = val.parse::<i64>() {
                    *duration = d;
                }
            }
            "resolution" | "fps" | "watermark" | "seed" | "camerafixed" => {}
            _ => out.push_str(matched),
        }
        copied = end;
        pos = end;
    }
    out.push_str(&prompt[copied..]);
    out.trim().to_owned()
}

fn opt_string(obj: &Value, key: &str) -> std::result::Result<String, ImageError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(s)) => Ok(s.clone()),
        _ => Err(image_err(400, "invalid_json", "请求体不是合法 JSON")),
    }
}

fn parse_video_create(body: &Value) -> std::result::Result<VideoCreateRequest, ImageError> {
    let invalid = || image_err(400, "invalid_json", "请求体不是合法 JSON");
    if !body.is_object() {
        return Err(invalid());
    }
    let model = opt_string(body, "model")?;
    let flat_prompt = opt_string(body, "prompt")?;
    let mut ratio = opt_string(body, "ratio")?;
    let mut duration = match body.get("duration") {
        None | Some(Value::Null) => 0i64,
        Some(v) => v.as_i64().ok_or_else(invalid)?,
    };
    let mut texts: Vec<String> = Vec::new();
    let mut has_image = false;
    if let Some(content) = body.get("content")
        && !content.is_null()
    {
        let items = content.as_array().ok_or_else(invalid)?;
        for item in items {
            if item.is_null() {
                continue;
            }
            if !item.is_object() {
                return Err(invalid());
            }
            let typ = opt_string(item, "type")?;
            let text = opt_string(item, "text")?;
            match typ.as_str() {
                "text" | "" => {
                    if !text.is_empty() {
                        texts.push(text);
                    }
                }
                "image_url" => match item.get("image_url") {
                    None | Some(Value::Null) => {}
                    Some(url_obj) => {
                        if !url_obj.is_object() {
                            return Err(invalid());
                        }
                        let url = opt_string(url_obj, "url")?;
                        if !url.is_empty() {
                            has_image = true;
                        }
                    }
                },
                _ => {}
            }
        }
    }
    let mut prompt = texts.join(" ");
    if prompt.is_empty() {
        prompt = flat_prompt;
    }
    if has_image {
        return Err(image_err(
            400,
            "unsupported",
            "图生视频 / 参考图暂不支持（上游附件上传通道未接入），当前仅文生视频",
        ));
    }
    if prompt.trim().is_empty() {
        return Err(image_err(400, "missing_prompt", "缺少 prompt"));
    }
    let prompt = parse_video_flags(&prompt, &mut ratio, &mut duration);
    Ok(VideoCreateRequest {
        model,
        prompt,
        ratio,
        duration,
    })
}

fn new_video_task_id() -> String {
    let mut bytes = [0u8; 12];
    let rng = SystemRandom::new();
    if rng.fill(&mut bytes).is_err() {
        let fallback = secret::token();
        return format!("cgt-{}", &fallback[..24]);
    }
    format!("cgt-{}", hex::encode(bytes))
}

fn task_field<'a>(obj: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().find_map(|k| obj.get(*k))
}

fn task_text(obj: &Value, keys: &[&str]) -> String {
    task_field(obj, keys)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

fn task_bool(obj: &Value, keys: &[&str]) -> bool {
    task_field(obj, keys)
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn video_task_view(row: &sqlx::postgres::PgRow) -> Value {
    let id: String = row.get("id");
    let model: String = row.get("model");
    let status: String = row.get("status");
    let video_url: String = row.get("video_url");
    let cover_url: String = row.get("cover_url");
    let unwatermarked: bool = row.get("unwatermarked");
    let error: String = row.get("error");
    let created_at: i64 = row.get("created_at");
    let updated_at: i64 = row.get("updated_at");
    let mut view = json!({
        "id": id,
        "model": model,
        "status": status,
        "created_at": created_at,
        "updated_at": updated_at,
        "unwatermarked": unwatermarked,
    });
    if !video_url.is_empty() {
        view["content"] = json!({"video_url": video_url});
        view["cover_url"] = json!(cover_url);
    } else {
        view["content"] = Value::Null;
    }
    if status == "failed" {
        view["error"] = json!({"code": "VideoGenerationFailed", "message": error});
    }
    view
}

async fn attempt_video_create(
    s: &Shared,
    row: &sqlx::postgres::PgRow,
    req: &VideoCreateRequest,
    cfg: &config::GatewayConfig,
) -> std::result::Result<Value, VideoAttemptError> {
    let base: &str = row.get("base");
    let name: &str = row.get("name");
    let acct: i32 = row.get("id");
    let upstream: String = row.get("upstream");
    let secret = s
        .vault
        .open(&format!("{base}|{name}"), row.get("secret"))
        .ok_or_else(|| VideoAttemptError {
            status: 503,
            message: "无法读取凭据".to_owned(),
        })?;
    let mut body = json!({"model": upstream, "prompt": req.prompt});
    if !req.ratio.is_empty() {
        body["ratio"] = json!(req.ratio);
    }
    if req.duration > 0 {
        body["duration"] = json!(req.duration);
    }
    let extra = config::provider_extra(
        &s.db,
        acct,
        cfg,
        None,
        cfg.schedule.tasks_enabled,
    )
    .await
    .unwrap_or_else(|_| json!({}));
    let result =
        providers::call_detailed(s, row, &secret, "video_create", &body, 90, Some(&extra)).await;
    match result {
        Ok(v) => {
            let Some(handle) = v.get("handle").filter(|h| h.is_object()) else {
                return Err(VideoAttemptError {
                    status: 502,
                    message: "上游未返回视频任务句柄".to_owned(),
                });
            };
            proxy::note_success(s, row).await;
            if providers::native(base) {
                let _ = config::record_counter(&s.db, acct, "video", &upstream, 1).await;
            }
            Ok(handle.clone())
        }
        Err((status, message, _retryable)) => {
            let _ = proxy::punish(s, row, status, None, &message, "").await;
            Err(VideoAttemptError { status, message })
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn create_failure_log(
    s: &Shared,
    app: i32,
    model: &str,
    client: &str,
    account: Option<i32>,
    provider: Option<i32>,
    attempts: &Value,
    message: &str,
    elapsed_ms: i64,
) {
    let id = secret::token()[..24].to_string();
    let _ = sqlx::query(
        "INSERT INTO requests(id,app,model,account,streaming,status,elapsed_ms,protocol,client,
            provider,detail,attempts,unit)
         VALUES($1,$2,$3,$4,false,502,$5,'video',$6,$7,$8,$9,'video')",
    )
    .bind(&id)
    .bind(app)
    .bind(model)
    .bind(account)
    .bind(elapsed_ms)
    .bind(client)
    .bind(provider)
    .bind(message)
    .bind(attempts)
    .execute(&s.db)
    .await;
}

async fn video_create_inner(
    s: Shared,
    request: Request,
) -> std::result::Result<Response, ImageError> {
    let started = Instant::now();
    let _slot = s.runtime.admit().map_err(ImageError::from)?;
    let h = request.headers().clone();
    let (app, scope) = proxy::authorize(&s, &h).await.map_err(ImageError::from)?;
    if request.method() != Method::POST {
        return Err(image_err(405, "method_not_allowed", "POST only"));
    }
    let bytes = tokio::time::timeout(
        Duration::from_secs(15),
        axum::body::to_bytes(request.into_body(), 4 * 1024 * 1024),
    )
    .await
    .map_err(|_| image_err(408, "timeout", "读取请求超时"))?
    .map_err(|_| image_err(413, "payload_too_large", "请求体无效或过大"))?;
    let body_value: Value = serde_json::from_slice(&bytes)
        .map_err(|_| image_err(400, "invalid_json", "请求体不是合法 JSON"))?;
    let req = parse_video_create(&body_value)?;
    if scope.as_ref().is_some_and(|a| a != &req.model) {
        return Err(image_err(403, "forbidden", "模型未授权"));
    }
    if s.runtime
        .draining
        .load(std::sync::atomic::Ordering::Acquire)
    {
        return Err(image_err(503, "service_unavailable", "网关正在排空"));
    }
    let cfg = s.config.read().await.clone();
    let route = match routing::resolve(&s, &req.model, &cfg, "").await {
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
    if route.kind == "image" {
        return Err(image_err(
            400,
            "wrong_endpoint",
            format!(
                "模型 {} 是图片生成模型：请用 POST /v1/images/generations，不是视频任务接口",
                route.public
            ),
        ));
    }
    let video_bases: Vec<String> = s
        .bases
        .iter()
        .filter(|b| video_base_supported(b))
        .cloned()
        .collect();
    let rows = routing::candidate_rows(&s, &route, Some(&video_bases))
        .await
        .map_err(ImageError::from)?;
    let quota_cooling = if rows.is_empty() {
        routing::quota_cooling(&s, &route, Some(&video_bases))
            .await
            .map_err(ImageError::from)?
    } else {
        false
    };
    if rows.is_empty() {
        if quota_cooling {
            return Err(image_err(
                429,
                "rate_limit_exceeded",
                qodercn::QUOTA_MESSAGE,
            ));
        }
        return Err(image_err(502, "video_create_failed", VIDEO_UNSUPPORTED));
    }
    let client = config::client_from_ua(header(&h, "user-agent"));
    let mut tried: HashSet<i32> = HashSet::new();
    let mut attempts = Vec::new();
    let mut last_err: Option<VideoAttemptError> = None;
    let mut last_account: Option<i32> = None;
    let mut last_provider: Option<i32> = None;
    loop {
        let Some((ticket, index)) = s.pool.acquire(&rows, &tried, "") else {
            break;
        };
        let row = &rows[index];
        let acct: i32 = row.get("id");
        let pid: i32 = row.get("provider");
        let upstream: String = row.get("upstream");
        let base: &str = row.get("base");
        let public = route.public.clone();
        let provider = provider_key(base);
        tried.insert(acct);
        let attempt_started = Instant::now();
        match attempt_video_create(&s, row, &req, &cfg).await {
            Ok(handle) => {
                let ms = attempt_started.elapsed().as_millis() as i64;
                attempts.push(json!({
                    "account": acct,
                    "provider": pid,
                    "upstream": upstream,
                    "status": 200,
                    "ms": ms,
                    "error": null,
                }));
                if route.published {
                    proxy::bump_channel(&s, &public, &provider, &upstream, true).await;
                }
                let task_id = new_video_task_id();
                let attempts_value = Value::Array(attempts.clone());
                sqlx::query(
                    "INSERT INTO requests(id,app,model,account,streaming,status,protocol,client,
                        provider,attempts,unit)
                     VALUES($1,$2,$3,$4,false,0,'video',$5,$6,$7,'video')",
                )
                .bind(&task_id)
                .bind(app)
                .bind(&route.public)
                .bind(acct)
                .bind(&client)
                .bind(pid)
                .bind(&attempts_value)
                .execute(&s.db)
                .await
                .map_err(ImageError::from)?;
                sqlx::query(
                    "INSERT INTO video_tasks(id,model,provider,account,upstream,prompt,status,handle)
                     VALUES($1,$2,$3,$4,$5,$6,'running',$7)",
                )
                .bind(&task_id)
                .bind(&route.public)
                .bind(pid)
                .bind(acct)
                .bind(&upstream)
                .bind(&req.prompt)
                .bind(&handle)
                .execute(&s.db)
                .await
                .map_err(ImageError::from)?;
                drop(ticket);
                let now = translate::unix_now();
                let view = json!({
                    "id": task_id,
                    "model": route.public,
                    "status": "running",
                    "created_at": now,
                    "updated_at": now,
                    "unwatermarked": false,
                    "content": Value::Null,
                });
                let poll_s = s.clone();
                let poll_id = task_id.clone();
                tokio::spawn(async move {
                    poll_video_task(poll_s, poll_id).await;
                });
                let mut response = Json(view).into_response();
                response
                    .headers_mut()
                    .insert("x-request-id", task_id.parse().unwrap());
                return Ok(response);
            }
            Err(err) => {
                let ms = attempt_started.elapsed().as_millis() as i64;
                attempts.push(json!({
                    "account": acct,
                    "provider": pid,
                    "upstream": upstream,
                    "status": err.status,
                    "ms": ms,
                    "error": err.message,
                }));
                if route.published {
                    proxy::bump_channel(&s, &route.public, &provider, &upstream, false).await;
                }
                last_account = Some(acct);
                last_provider = Some(pid);
                last_err = Some(err);
                drop(ticket);
            }
        }
    }
    let message = last_err
        .as_ref()
        .map(|e| e.message.clone())
        .unwrap_or_else(|| VIDEO_UNSUPPORTED.to_owned());
    let attempts_value = Value::Array(attempts);
    create_failure_log(
        &s,
        app,
        &route.public,
        &client,
        last_account,
        last_provider,
        &attempts_value,
        &message,
        started.elapsed().as_millis() as i64,
    )
    .await;
    Err(image_err(502, "video_create_failed", message))
}

pub async fn video_create(State(s): State<Shared>, request: Request) -> Response {
    match video_create_inner(s, request).await {
        Ok(response) => response,
        Err(e) => e.into_response(),
    }
}

async fn load_video_task_row(
    db: &PgPool,
    id: &str,
) -> std::result::Result<Option<sqlx::postgres::PgRow>, sqlx::Error> {
    sqlx::query(
        "SELECT id,model,provider,account,upstream,status,video_url,cover_url,unwatermarked,
                error,handle,
                EXTRACT(EPOCH FROM created_at)::bigint AS created_at,
                EXTRACT(EPOCH FROM updated_at)::bigint AS updated_at
         FROM video_tasks WHERE id=$1",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

async fn video_get_inner(
    s: &App,
    h: &HeaderMap,
    method: &Method,
    raw_id: &str,
) -> std::result::Result<Response, ImageError> {
    let _ = proxy::authorize(s, h).await.map_err(ImageError::from)?;
    if method != Method::GET {
        return Err(image_err(405, "method_not_allowed", "GET only"));
    }
    let id = raw_id.trim();
    if id.is_empty() || id.contains('/') {
        return Err(image_err(400, "invalid_task_id", "任务 ID 为空"));
    }
    let Some(row) = load_video_task_row(&s.db, id)
        .await
        .map_err(ImageError::from)?
    else {
        return Err(image_err(
            404,
            "task_not_found",
            "任务不存在（服务重启后进行中的任务会丢失）",
        ));
    };
    Ok(Json(video_task_view(&row)).into_response())
}

pub async fn video_get(
    State(s): State<Shared>,
    Path(raw_id): Path<String>,
    request: Request,
) -> Response {
    let h = request.headers().clone();
    match video_get_inner(&s, &h, request.method(), &raw_id).await {
        Ok(response) => response,
        Err(e) => e.into_response(),
    }
}

pub async fn video_get_root(State(s): State<Shared>, request: Request) -> Response {
    let h = request.headers().clone();
    match video_get_inner(&s, &h, request.method(), "").await {
        Ok(response) => response,
        Err(e) => e.into_response(),
    }
}

async fn request_pricing(s: &Shared, model: &str) -> (Option<Value>, f64) {
    let cfg = s.config.read().await.clone();
    let pricing: Option<Value> = sqlx::query_scalar(
        "SELECT pricing FROM published_models
         WHERE lower(id)=lower($1) ORDER BY (id=$1) DESC LIMIT 1",
    )
    .bind(model)
    .fetch_optional(&s.db)
    .await
    .ok()
    .flatten();
    let pricing = pricing.filter(|v| {
        !v.is_null()
            && ["input", "output", "per_call"]
                .iter()
                .any(|k| v[*k].as_f64().is_some_and(|n| n > 0.0))
    });
    (pricing, cfg.effective_usd_cny())
}

async fn finalize_success(
    s: &Shared,
    id: &str,
    video_url: &str,
    cover_url: &str,
    unwatermarked: bool,
) {
    let _ = sqlx::query(
        "UPDATE video_tasks SET status='succeeded',video_url=$2,cover_url=$3,
            unwatermarked=$4,error='',updated_at=now()
         WHERE id=$1",
    )
    .bind(id)
    .bind(video_url)
    .bind(cover_url)
    .bind(unwatermarked)
    .execute(&s.db)
    .await;
    if let Ok(Some(row)) = load_video_task_row(&s.db, id).await {
        let model: String = row.get("model");
        let account: Option<i32> = row.get("account");
        let upstream: String = row.get("upstream");
        if let Some(acct) = account {
            let _ = sqlx::query("UPDATE accounts SET last_used_at=now() WHERE id=$1")
                .bind(acct)
                .execute(&s.db)
                .await;
            let _ = sqlx::query("DELETE FROM model_cooldowns WHERE account=$1 AND model=$2")
                .bind(acct)
                .bind(&upstream)
                .execute(&s.db)
                .await;
        }
        let (pricing, usd_cny) = request_pricing(s, &model).await;
        let cost = config::cost_cny(&model, 0, 0, 0, 1, pricing.as_ref(), usd_cny);
        let meter = json!({"calls": 1, "unit": "video"});
        let _ = sqlx::query(
            "UPDATE requests SET status=200,elapsed_ms=(EXTRACT(EPOCH FROM (now()-started))*1000)::bigint,
                detail=NULL,calls=1,unit='video',cost_cny=$2,meter=$3
             WHERE id=$1",
        )
        .bind(id)
        .bind(cost)
        .bind(&meter)
        .execute(&s.db)
        .await;
        s.notify();
    }
}

async fn finalize_failed(s: &Shared, id: &str, status: i32, message: &str) {
    let _ = sqlx::query(
        "UPDATE video_tasks SET status='failed',error=$2,updated_at=now() WHERE id=$1",
    )
    .bind(id)
    .bind(message)
    .execute(&s.db)
    .await;
    let _ = sqlx::query(
        "UPDATE requests SET status=$2,elapsed_ms=(EXTRACT(EPOCH FROM (now()-started))*1000)::bigint,
            detail=$3,calls=0,unit='video',cost_cny=0
         WHERE id=$1",
    )
    .bind(id)
    .bind(status)
    .bind(message)
    .execute(&s.db)
    .await;
    s.notify();
}

static POLLING: OnceLock<StdMutex<HashSet<String>>> = OnceLock::new();

struct PollGuard(String);
impl Drop for PollGuard {
    fn drop(&mut self) {
        if let Some(set) = POLLING.get()
            && let Ok(mut guard) = set.lock()
        {
            guard.remove(&self.0);
        }
    }
}

async fn poll_video_task(s: Shared, id: String) {
    let set = POLLING.get_or_init(|| StdMutex::new(HashSet::new()));
    {
        let Ok(mut guard) = set.lock() else {
            return;
        };
        if !guard.insert(id.clone()) {
            return;
        }
    }
    let _poll_guard = PollGuard(id.clone());
    let deadline = Instant::now() + VIDEO_DEADLINE;
    let mut handle = Value::Null;
    loop {
        if Instant::now() >= deadline {
            finalize_failed(&s, &id, 504, VIDEO_TIMEOUT).await;
            return;
        }
        tokio::time::sleep(Duration::from_millis(VIDEO_POLL_MS)).await;
        let Ok(Some(task)) = load_video_task_row(&s.db, &id).await else {
            return;
        };
        let status: String = task.get("status");
        if !matches!(status.as_str(), "running" | "queued") {
            return;
        }
        let stored_handle: Value = task.get("handle");
        if handle.is_null() {
            handle = stored_handle;
        }
        let Some(account) = task.get::<Option<i32>, _>("account") else {
            finalize_failed(&s, &id, 502, "视频任务账号已删除").await;
            return;
        };
        let row = match sqlx::query(
            "SELECT a.id,a.name,a.capacity,a.secret,p.base,p.id AS provider,a.upstream_id
             FROM accounts a JOIN providers p ON p.id=a.provider WHERE a.id=$1",
        )
        .bind(account)
        .fetch_optional(&s.db)
        .await
        {
            Ok(Some(row)) => row,
            Ok(None) => {
                finalize_failed(&s, &id, 502, "视频任务账号已删除").await;
                return;
            }
            Err(_) => continue,
        };
        let base: &str = row.get("base");
        let name: &str = row.get("name");
        let Some(secret) = s
            .vault
            .open(&format!("{base}|{name}"), row.get("secret"))
        else {
            finalize_failed(&s, &id, 502, "无法读取凭据").await;
            return;
        };
        match providers::call_detailed(&s, &row, &secret, "video_poll", &handle, 90, None).await {
            Ok(v) => {
                if let Some(updated) = v.get("handle").filter(|h| h.is_object()) {
                    handle = updated.clone();
                    let _ = sqlx::query(
                        "UPDATE video_tasks SET handle=$2,updated_at=now() WHERE id=$1",
                    )
                    .bind(&id)
                    .bind(&handle)
                    .execute(&s.db)
                    .await;
                }
                let Some(st) = v.get("task_status").filter(|v| v.is_object()) else {
                    continue;
                };
                let st_status = task_text(st, &["Status", "status"]);
                match st_status.as_str() {
                    "succeeded" => {
                        let video_url = task_text(st, &["VideoURL", "video_url"]);
                        let cover_url = task_text(st, &["CoverURL", "cover_url"]);
                        let unwatermarked =
                            task_bool(st, &["Unwatermarked", "unwatermarked"]);
                        finalize_success(&s, &id, &video_url, &cover_url, unwatermarked).await;
                        return;
                    }
                    "failed" => {
                        let message = task_text(st, &["Error", "error"]);
                        finalize_failed(&s, &id, 502, &message).await;
                        return;
                    }
                    _ => {}
                }
            }
            Err((code, message, _)) => {
                if code == 401 || code == 403 {
                    let text = format!("凭证失效: {message}");
                    finalize_failed(&s, &id, 502, &text).await;
                    return;
                }
            }
        }
    }
}

async fn cleanup_and_resume(s: &Shared) {
    let _ = sqlx::query("DELETE FROM video_tasks WHERE created_at < now()-interval '6 hours'")
        .execute(&s.db)
        .await;
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM video_tasks WHERE status IN ('running','queued') ORDER BY created_at",
    )
    .fetch_all(&s.db)
    .await
    .unwrap_or_default();
    for id in ids {
        let s2 = s.clone();
        tokio::spawn(async move {
            poll_video_task(s2, id).await;
        });
    }
}

pub fn schedule(s: &Shared) {
    let s = s.clone();
    tokio::spawn(async move {
        loop {
            cleanup_and_resume(&s).await;
            tokio::time::sleep(Duration::from_secs(300)).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_strip_known_and_keep_unknown() {
        let mut ratio = String::new();
        let mut duration = 0i64;
        let out = parse_video_flags(
            "一只猫 --ratio 16:9 --duration=5 --resolution 1080p --mystery foo 结尾",
            &mut ratio,
            &mut duration,
        );
        assert_eq!(ratio, "16:9");
        assert_eq!(duration, 5);
        assert_eq!(out, "一只猫    --mystery foo 结尾");
    }

    #[test]
    fn flags_override_and_bad_duration() {
        let mut ratio = "1:1".to_owned();
        let mut duration = 10i64;
        let out = parse_video_flags(
            "场景 --ar 9:16 --duration abc --aspectratio=4:3 --fps 24",
            &mut ratio,
            &mut duration,
        );
        assert_eq!(ratio, "4:3");
        assert_eq!(duration, 10);
        assert_eq!(out, "场景");
        let mut ratio2 = "1:1".to_owned();
        let mut duration2 = 4i64;
        let out2 = parse_video_flags("x --ratio --duration=7", &mut ratio2, &mut duration2);
        assert_eq!(ratio2, "--duration=7");
        assert_eq!(duration2, 4);
        assert_eq!(out2, "x");
        let mut ratio3 = "1:1".to_owned();
        let mut duration3 = 4i64;
        let out3 = parse_video_flags("x --ratio", &mut ratio3, &mut duration3);
        assert_eq!(ratio3, "1:1");
        assert_eq!(out3, "x");
    }

    #[test]
    fn create_body_normalizes_content_and_flags() {
        let v = json!({
            "model": "m",
            "content": [{"type":"text","text":"hello --ratio 16:9"},{"type":"","text":"world --duration 6"}]
        });
        let req = parse_video_create(&v).unwrap();
        assert_eq!(req.prompt, "hello  world");
        assert_eq!(req.ratio, "16:9");
        assert_eq!(req.duration, 6);
        let plain = parse_video_create(&json!({"model":"m","prompt":"p --ar 1:1","ratio":"3:4","duration":8})).unwrap();
        assert_eq!(plain.prompt, "p");
        assert_eq!(plain.ratio, "1:1");
        assert_eq!(plain.duration, 8);
    }

    #[test]
    fn create_body_rejects_bad_inputs() {
        let e = parse_video_create(&json!({"model":"m"})).unwrap_err();
        assert_eq!(e.code, "missing_prompt");
        let e = parse_video_create(&json!({"model":"m","prompt":"p","content":[{"type":"image_url","image_url":{"url":"http://x"}}]}))
            .unwrap_err();
        assert_eq!(e.code, "unsupported");
        let e = parse_video_create(&json!({"model":"m","prompt":"p","duration":1.5})).unwrap_err();
        assert_eq!(e.code, "invalid_json");
        let e = parse_video_create(&json!("no")).unwrap_err();
        assert_eq!(e.code, "invalid_json");
        let e = parse_video_create(&json!({"model":"m","prompt":"p","content":"x"})).unwrap_err();
        assert_eq!(e.code, "invalid_json");
    }

    #[test]
    fn task_id_and_field_extraction() {
        let id = new_video_task_id();
        assert!(id.starts_with("cgt-"));
        assert_eq!(id.len(), 28);
        let st = json!({"Status":"succeeded","VideoURL":"http://v","CoverURL":"http://c","Unwatermarked":true});
        assert_eq!(task_text(&st, &["Status", "status"]), "succeeded");
        assert_eq!(task_text(&st, &["VideoURL", "video_url"]), "http://v");
        assert!(task_bool(&st, &["Unwatermarked", "unwatermarked"]));
        assert_eq!(task_text(&st, &["Error", "error"]), "");
    }
}
