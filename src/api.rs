use super::*;
use axum::{body::to_bytes, extract::State, http::Method, middleware::Next};
use serde_json::{Map, Value, json};
use sqlx::{Row, postgres::PgRow};
use std::collections::{HashMap, HashSet};
use subtle::ConstantTimeEq;

type ApiResult<T> = std::result::Result<T, ApiError>;

pub struct ApiError(pub u16, pub String);

impl From<Error> for ApiError {
    fn from(e: Error) -> Self {
        Self(e.0, e.1.to_owned())
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(e: sqlx::Error) -> Self {
        Self::from(Error::from(e))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.0).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        (
            status,
            [("content-type", "application/json; charset=utf-8")],
            json!({"error": self.1}).to_string(),
        )
            .into_response()
    }
}

fn json_reply(status: u16, value: Value) -> Response {
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (
        status,
        [("content-type", "application/json; charset=utf-8")],
        value.to_string(),
    )
        .into_response()
}

fn ok(value: Value) -> ApiResult<Response> {
    Ok(json_reply(200, value))
}

fn err<T>(status: u16, message: impl Into<String>) -> ApiResult<T> {
    Err(ApiError(status, message.into()))
}

async fn body_bytes(req: Request) -> Vec<u8> {
    to_bytes(req.into_body(), 1024 * 1024)
        .await
        .map(|b| b.to_vec())
        .unwrap_or_default()
}

async fn body_json(req: Request) -> Option<Value> {
    let bytes = body_bytes(req).await;
    if bytes.is_empty() {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

fn query_map(req: &Request) -> HashMap<String, String> {
    let raw = req.uri().query().unwrap_or("");
    let mut out = HashMap::new();
    if let Ok(url) = reqwest::Url::parse(&format!("http://x/?{raw}")) {
        for (k, v) in url.query_pairs() {
            out.insert(k.into_owned(), v.into_owned());
        }
    }
    out
}

fn sfield<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

pub async fn require(
    State(s): State<Shared>,
    req: Request,
    next: Next,
) -> std::result::Result<Response, ApiError> {
    let token = admin::sid(req.headers()).to_owned();
    let valid = {
        let sessions = s.sessions.lock().unwrap();
        sessions
            .get(&token)
            .is_some_and(|expires| *expires > Instant::now())
    };
    if !valid {
        return Err(ApiError(401, "未登录".to_owned()));
    }
    Ok(next.run(req).await)
}

pub async fn auth(State(s): State<Shared>, req: Request) -> ApiResult<Response> {
    if req.method() != Method::POST {
        return err(405, "POST only");
    }
    let password = body_json(req)
        .await
        .and_then(|v| {
            v.get("password")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_default();
    let matches = bool::from(password.as_bytes().ct_eq(s.admin.as_bytes()));
    if !matches {
        return err(401, "密码错误");
    }
    let token = admin::new_session(&s);
    let mut res = json_reply(200, json!({"ok": true}));
    res.headers_mut().insert(
        "set-cookie",
        format!("ccpa_session={token}; Path=/; HttpOnly; Max-Age=604800")
            .parse()
            .unwrap(),
    );
    Ok(res)
}

struct ProviderRef {
    id: i32,
    base: String,
    canonical: String,
}

fn canonical_provider(base: &str) -> String {
    routing::provider_id(base)
}

async fn provider_rows(s: &Shared) -> ApiResult<Vec<ProviderRef>> {
    let rows = sqlx::query("SELECT id, name, base FROM providers ORDER BY id")
        .fetch_all(&s.db)
        .await?;
    Ok(rows
        .iter()
        .map(|row| {
            let base: String = row.get("base");
            let canonical = canonical_provider(&base);
            ProviderRef {
                id: row.get("id"),
                base,
                canonical,
            }
        })
        .collect())
}

async fn find_provider(s: &Shared, target: &str) -> ApiResult<Option<ProviderRef>> {
    let target = target.trim();
    if target.is_empty() {
        return Ok(None);
    }
    let all = provider_rows(s).await?;
    for row in &all {
        let name = routing::provider_id(&row.base);
        if routing::provider_matches(&row.base, &name, row.id, target)
            || row.canonical.eq_ignore_ascii_case(target)
        {
            return Ok(Some(ProviderRef {
                id: row.id,
                base: row.base.clone(),
                canonical: row.canonical.clone(),
            }));
        }
    }
    Ok(None)
}

fn candidate_base(target: &str) -> String {
    let t = target.trim();
    let lower = t.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "qoder" | "qodercn" | "qoder-cn" | "qoder_cn" | "qoder cn"
    ) {
        return qodercn::BASE.to_owned();
    }
    if t.starts_with("cpa://") || t.starts_with("http://") || t.starts_with("https://") {
        t.to_owned()
    } else {
        format!("cpa://{lower}")
    }
}

async fn ensure_provider(s: &Shared, target: &str) -> ApiResult<Option<ProviderRef>> {
    if let Some(found) = find_provider(s, target).await? {
        return Ok(Some(found));
    }
    let base = candidate_base(target);
    if !s
        .bases
        .iter()
        .any(|b| b == &base || *b == base.trim_end_matches('/'))
    {
        return Ok(None);
    }
    let slug = canonical_provider(&base);
    let mut name = slug.clone();
    for attempt in 0..16 {
        if attempt > 0 {
            name = format!("{slug}-{attempt}");
        }
        let _ = sqlx::query("INSERT INTO providers(name,base) VALUES($1,$2) ON CONFLICT DO NOTHING")
            .bind(&name)
            .bind(&base)
            .execute(&s.db)
            .await?;
        let row = sqlx::query("SELECT id, base FROM providers WHERE base=$1")
            .bind(&base)
            .fetch_optional(&s.db)
            .await?;
        if let Some(row) = row {
            return Ok(Some(ProviderRef {
                id: row.get("id"),
                base: row.get("base"),
                canonical: slug,
            }));
        }
    }
    Ok(None)
}

fn account_uid(row: &PgRow) -> String {
    let upstream: Option<String> = row.try_get("upstream_id").ok().flatten();
    if let Some(uid) = upstream.filter(|s| !s.is_empty()) {
        return uid;
    }
    let login: Option<String> = row.try_get("login_name").ok().flatten();
    if let Some(login) = login.filter(|s| !s.is_empty()) {
        return login;
    }
    row.get("name")
}

fn extract_uid(v: &Value) -> Option<String> {
    for key in [
        "uid",
        "user_id",
        "userId",
        "sub",
        "id",
        "account_id",
        "accountId",
    ] {
        match v.get(key) {
            Some(Value::String(text)) if !text.trim().is_empty() => {
                return Some(text.trim().to_owned());
            }
            Some(Value::Number(n)) => return Some(n.to_string()),
            _ => {}
        }
    }
    None
}

fn extract_nickname(v: &Value) -> Option<String> {
    for key in [
        "nickname",
        "user_name",
        "userName",
        "username",
        "name",
        "displayName",
    ] {
        if let Some(text) = v.get(key).and_then(Value::as_str) {
            let text = text.trim();
            if !text.is_empty() {
                return Some(text.to_owned());
            }
        }
    }
    None
}

fn extract_email(v: &Value) -> Option<String> {
    for key in ["email", "mail", "user_email", "userEmail"] {
        if let Some(text) = v.get(key).and_then(Value::as_str) {
            let text = text.trim();
            if !text.is_empty() {
                return Some(text.to_owned());
            }
        }
    }
    None
}

fn extract_expires(v: &Value) -> i64 {
    for key in ["expires_at", "expiresAt", "expire_at", "expires"] {
        match v.get(key) {
            Some(Value::Number(n)) => {
                if let Some(i) = n.as_i64() {
                    return i;
                }
                if let Some(f) = n.as_f64() {
                    return f as i64;
                }
            }
            Some(Value::String(text)) => {
                if let Ok(i) = text.trim().parse::<i64>() {
                    return i;
                }
            }
            _ => {}
        }
    }
    0
}

fn fallback_uid(text: &str) -> String {
    let mut hash = 0xcbf29ce484222325u64;
    for b in text.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("acct-{hash:016x}")
}

fn sanitize_name(uid: &str) -> String {
    let trimmed = uid.trim();
    let cleaned: String = trimmed
        .chars()
        .map(|c| {
            if c.is_control() || c == '/' || c == '\\' {
                '_'
            } else {
                c
            }
        })
        .collect();
    if cleaned.is_empty() {
        "account".to_owned()
    } else if cleaned.len() > 128 {
        cleaned.chars().take(128).collect()
    } else {
        cleaned
    }
}

struct AccountFields {
    uid: String,
    nickname: Option<String>,
    email: Option<String>,
    expires_at: i64,
    source: String,
}

fn account_fields_native(raw: &str) -> AccountFields {
    let value: Value = serde_json::from_str(raw).unwrap_or(Value::Null);
    let nickname = extract_nickname(&value);
    let email = extract_email(&value);
    let uid = extract_uid(&value)
        .or_else(|| email.clone())
        .or_else(|| nickname.clone())
        .unwrap_or_else(|| fallback_uid(raw));
    let expires_at = extract_expires(&value);
    let source = sfield(&value, "source").trim().to_owned();
    AccountFields {
        uid,
        nickname,
        email,
        expires_at,
        source,
    }
}

fn account_view_fields(
    provider: &str,
    fields: &AccountFields,
    disabled: bool,
    needs_relogin: bool,
) -> Value {
    let mut v = Map::new();
    v.insert("provider".to_owned(), json!(provider));
    v.insert("uid".to_owned(), json!(fields.uid));
    let nickname = fields
        .nickname
        .clone()
        .or_else(|| fields.email.clone())
        .unwrap_or_default();
    if !nickname.is_empty() {
        v.insert("nickname".to_owned(), json!(nickname));
    }
    let email = fields.email.clone().or_else(|| {
        if fields.uid.contains('@') {
            Some(fields.uid.clone())
        } else {
            None
        }
    });
    if let Some(email) = email {
        v.insert("email".to_owned(), json!(email));
    }
    if fields.expires_at > 0 {
        v.insert("expires_at".to_owned(), json!(fields.expires_at));
    }
    if !fields.source.is_empty() {
        v.insert("source".to_owned(), json!(fields.source));
    }
    if disabled {
        v.insert("disabled".to_owned(), json!(true));
    }
    if needs_relogin {
        v.insert("needs_relogin".to_owned(), json!(true));
    }
    Value::Object(v)
}

fn row_account_view(row: &PgRow, provider: &str) -> Value {
    let disabled = !row.get::<bool, _>("enabled");
    let needs_relogin = row.get::<bool, _>("needs_relogin");
    let login_name: Option<String> = row.try_get("login_name").ok().flatten();
    let source: String = row.try_get("source").ok().unwrap_or_default();
    let uid = account_uid(row);
    let nickname = login_name
        .clone()
        .filter(|s| !s.is_empty())
        .or_else(|| Some(uid.clone()));
    let email = login_name.filter(|s| s.contains('@'));
    let expires_at = row
        .try_get::<Option<i64>, _>("expires_at")
        .ok()
        .flatten()
        .unwrap_or(0);
    let fields = AccountFields {
        uid,
        nickname,
        email,
        expires_at,
        source,
    };
    let mut view = account_view_fields(provider, &fields, disabled, needs_relogin);
    if let Ok(Some(epoch)) = row.try_get::<Option<i64>, _>("last_used_epoch") {
        if epoch > 0 {
            view["last_used_at"] = json!(epoch);
        }
    }
    view
}

async fn save_account(
    s: &Shared,
    provider: &ProviderRef,
    raw_key: String,
    fields: AccountFields,
) -> ApiResult<Value> {
    let existing = sqlx::query(
        "SELECT id, name FROM accounts WHERE provider=$1 AND (upstream_id=$2 OR name=$2)
         ORDER BY CASE WHEN upstream_id=$2 THEN 0 ELSE 1 END, id LIMIT 1",
    )
    .bind(provider.id)
    .bind(&fields.uid)
    .fetch_optional(&s.db)
    .await?;
    let login_name = fields
        .nickname
        .clone()
        .or_else(|| fields.email.clone())
        .unwrap_or_else(|| fields.uid.clone());
    if let Some(row) = existing {
        let name: String = row.get("name");
        let id: i32 = row.get("id");
        let sealed = s
            .vault
            .seal(&format!("{}|{name}", provider.base), &raw_key)
            .ok_or(ApiError(500, "凭据加密失败".to_owned()))?;
        sqlx::query(
            "UPDATE accounts SET secret=$1, upstream_id=$2, login_name=$3, enabled=true,
             needs_relogin=false, cooldown=NULL, reason=NULL, source=$4, expires_at=$5 WHERE id=$6",
        )
        .bind(sealed)
        .bind(&fields.uid)
        .bind(&login_name)
        .bind(&fields.source)
        .bind(fields.expires_at)
        .bind(id)
        .execute(&s.db)
        .await?;
        sqlx::query("DELETE FROM model_cooldowns WHERE account=$1")
            .bind(id)
            .execute(&s.db)
            .await?;
    } else {
        let base_name = sanitize_name(&fields.uid);
        let mut inserted = None;
        for attempt in 0..32 {
            let name = if attempt == 0 {
                base_name.clone()
            } else {
                format!("{base_name}-{attempt}")
            };
            let sealed = s
                .vault
                .seal(&format!("{}|{name}", provider.base), &raw_key)
                .ok_or(ApiError(500, "凭据加密失败".to_owned()))?;
            let result = sqlx::query(
                "INSERT INTO accounts(name,provider,secret,capacity,enabled,upstream_id,login_name,source,needs_relogin,expires_at)
                 VALUES($1,$2,$3,4,true,$4,$5,$6,false,$7)
                 ON CONFLICT (name) DO NOTHING RETURNING id",
            )
            .bind(&name)
            .bind(provider.id)
            .bind(sealed)
            .bind(&fields.uid)
            .bind(&login_name)
            .bind(&fields.source)
            .bind(fields.expires_at)
            .fetch_optional(&s.db)
            .await?;
            if let Some(row) = result {
                inserted = Some(row.get::<i32, _>("id"));
                break;
            }
        }
        inserted.ok_or(ApiError(500, "保存账号失败".to_owned()))?;
    }
    s.notify();
    Ok(account_view_fields(
        &provider.canonical,
        &fields,
        false,
        false,
    ))
}

fn spawn_account_maintenance(s: &Shared, provider_id: i32, uid: &str) {
    let state = s.clone();
    let uid = uid.to_owned();
    tokio::spawn(async move {
        let id: std::result::Result<Option<i32>, _> = sqlx::query_scalar(
            "SELECT id FROM accounts WHERE provider=$1 AND (upstream_id=$2 OR name=$2)
             ORDER BY id DESC LIMIT 1",
        )
        .bind(provider_id)
        .bind(&uid)
        .fetch_optional(&state.db)
        .await;
        if let Ok(Some(id)) = id {
            let _ = scheduler::refresh_quota(&state, id, false).await;
            let _ = scheduler::checkin_account(&state, id).await;
        }
    });
}

async fn persist_native_result(
    s: &Shared,
    provider: &ProviderRef,
    raw: String,
) -> ApiResult<Value> {
    let fields = account_fields_native(&raw);
    let uid = fields.uid.clone();
    let view = save_account(s, provider, raw, fields).await?;
    spawn_account_maintenance(s, provider.id, &uid);
    Ok(view)
}

pub struct LoginTicket {
    provider: String,
    created: Instant,
    waiter: Option<tokio::sync::oneshot::Receiver<std::result::Result<String, String>>>,
    done: Option<Value>,
}

fn prune_logins(s: &Shared) {
    let mut map = s.api_logins.lock().unwrap();
    map.retain(|_, ticket| ticket.created.elapsed() < Duration::from_secs(1800));
}

fn spawn_login_waiter<F>(
    s: &Shared,
    id: &str,
    provider: &str,
    future: F,
) -> ApiResult<Response>
where
    F: std::future::Future<Output = std::result::Result<String, String>> + Send + 'static,
{
    let (mut tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let future = future;
        tokio::pin!(future);
        tokio::select! {
            result = &mut future => {
                let _ = tx.send(result);
            }
            _ = tx.closed() => {}
        }
    });
    s.api_logins.lock().unwrap().insert(
        id.to_owned(),
        LoginTicket {
            provider: provider.to_owned(),
            created: Instant::now(),
            waiter: Some(rx),
            done: None,
        },
    );
    Ok(json_reply(200, json!({})))
}

pub async fn login_start(State(s): State<Shared>, req: Request) -> ApiResult<Response> {
    if req.method() != Method::POST {
        return err(405, "POST only");
    }
    prune_logins(&s);
    let body = body_json(req).await.unwrap_or(Value::Null);
    let target = sfield(&body, "provider").trim().to_owned();
    let mode = body.get("mode").and_then(Value::as_str).map(str::to_owned);
    let Some(provider) = ensure_provider(&s, &target).await? else {
        return err(400, format!("未知平台: {target}"));
    };
    let id = secret::token();
    if provider.base == qodercn::BASE {
        let (login, url) = qodercn::Login::start()
            .await
            .map_err(|e| ApiError(e.0, e.1.to_owned()))?;
        spawn_login_waiter(&s, &id, &provider.canonical, async move {
            login.finish().await.map_err(|e| e.1.to_owned())
        })?;
        return ok(json!({
            "id": id,
            "url": url,
            "user_code": "",
            "provider": provider.canonical,
        }));
    }
    let (worker, url, user_code) = providers::login_detailed(&provider.base, mode.as_deref())
        .await
        .map_err(|(status, message, _)| ApiError(status, message))?;
    spawn_login_waiter(&s, &id, &provider.canonical, async move {
        worker.finish().await.map_err(|e| e.1.to_owned())
    })?;
    ok(json!({
        "id": id,
        "url": url,
        "user_code": user_code,
        "provider": provider.canonical,
    }))
}

pub async fn login_poll(State(s): State<Shared>, req: Request) -> ApiResult<Response> {
    if req.method() != Method::POST {
        return err(405, "POST only");
    }
    prune_logins(&s);
    let body = body_json(req).await.unwrap_or(Value::Null);
    let id = sfield(&body, "id").trim().to_owned();
    let snapshot = {
        let map = s.api_logins.lock().unwrap();
        map.get(&id).map(|ticket| {
            (
                ticket.provider.clone(),
                ticket.created,
                ticket.done.clone(),
            )
        })
    };
    let Some((provider_name, created, done)) = snapshot else {
        return err(400, "登录会话不存在或已过期");
    };
    if let Some(done) = done {
        return ok(done);
    }
    if created.elapsed() >= Duration::from_secs(1800) {
        s.api_logins.lock().unwrap().remove(&id);
        return err(400, "登录会话不存在或已过期");
    }
    let Some(provider) = find_provider(&s, &provider_name).await? else {
        let done = json!({"status": "failed", "message": "平台不存在"});
        if let Some(t) = s.api_logins.lock().unwrap().get_mut(&id) {
            t.done = Some(done.clone());
        }
        return ok(done);
    };
    let rx = {
        let mut map = s.api_logins.lock().unwrap();
        let Some(t) = map.get_mut(&id) else {
            return err(400, "登录会话不存在或已过期");
        };
        t.waiter.take()
    };
    let Some(mut rx) = rx else {
        return ok(json!({"status": "pending"}));
    };
    match rx.try_recv() {
        Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {
            if let Some(t) = s.api_logins.lock().unwrap().get_mut(&id) {
                t.waiter = Some(rx);
            }
            ok(json!({"status": "pending"}))
        }
        Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
            let done = json!({"status": "failed", "message": "登录进程已退出"});
            if let Some(t) = s.api_logins.lock().unwrap().get_mut(&id) {
                t.done = Some(done.clone());
            }
            ok(done)
        }
        Ok(Err(message)) => {
            let done = json!({"status": "failed", "message": message});
            if let Some(t) = s.api_logins.lock().unwrap().get_mut(&id) {
                t.done = Some(done.clone());
            }
            ok(done)
        }
        Ok(Ok(raw)) => {
            let result = if provider.base == qodercn::BASE {
                persist_qoder_key(&s, &provider, raw)
                    .await
                    .map(|view| json!({"status": "ok", "account": view}))
            } else {
                persist_native_result(&s, &provider, raw)
                    .await
                    .map(|view| json!({"status": "ok", "account": view}))
            };
            let done = match result {
                Ok(payload) => payload,
                Err(e) => json!({"status": "failed", "message": e.1}),
            };
            if let Some(t) = s.api_logins.lock().unwrap().get_mut(&id) {
                t.done = Some(done.clone());
            }
            ok(done)
        }
    }
}

async fn persist_qoder_key(s: &Shared, provider: &ProviderRef, raw: String) -> ApiResult<Value> {
    let key = qodercn::pat(&raw).map_err(|e| ApiError(e.0, e.1.to_owned()))?;
    let lookup = tokio::time::timeout(Duration::from_secs(25), qodercn::lookup(&key))
        .await
        .map_err(|_| ApiError(504, "等待上游超时".to_owned()))?
        .map_err(|e| ApiError(e.0, e.1.to_owned()))?;
    let nickname = lookup.0;
    let email = lookup.1;
    let uid = email
        .clone()
        .or_else(|| nickname.clone())
        .unwrap_or_else(|| fallback_uid(&key));
    let fields = AccountFields {
        uid,
        nickname,
        email,
        expires_at: 0,
        source: "pat".to_owned(),
    };
    save_account(s, provider, key, fields).await
}

pub async fn import(State(s): State<Shared>, req: Request) -> ApiResult<Response> {
    if req.method() != Method::POST {
        return err(405, "POST only");
    }
    let body = body_json(req).await.unwrap_or(Value::Null);
    let target = sfield(&body, "provider").trim().to_owned();
    let mut credential = sfield(&body, "credential").trim().to_owned();
    if credential.is_empty() {
        credential = sfield(&body, "key").trim().to_owned();
    }
    if target.is_empty() || credential.is_empty() {
        return err(400, "参数错误");
    }
    let Some(provider) = ensure_provider(&s, &target).await? else {
        return err(400, "未知平台");
    };
    if provider.base == qodercn::BASE {
        let view = persist_qoder_key(&s, &provider, credential)
            .await
            .map_err(|e| ApiError(400, e.1))?;
        let uid = view["uid"].as_str().unwrap_or("").to_owned();
        let nickname = view["nickname"].as_str().unwrap_or("").to_owned();
        spawn_account_maintenance(&s, provider.id, &uid);
        return ok(json!({"ok": true, "uid": uid, "nickname": nickname}));
    }
    let account = providers::import_detailed(&provider.base, &credential)
        .await
        .map_err(|(status, message, _)| ApiError(status, message))?;
    let raw = account.to_string();
    let fields = account_fields_native(&raw);
    let uid = fields.uid.clone();
    let nickname = fields.nickname.clone().unwrap_or_default();
    save_account(&s, &provider, raw, fields).await?;
    spawn_account_maintenance(&s, provider.id, &uid);
    ok(json!({"ok": true, "uid": uid, "nickname": nickname}))
}

pub async fn accounts(State(s): State<Shared>, req: Request) -> ApiResult<Response> {
    if req.method() == Method::DELETE {
        let body = body_json(req).await.unwrap_or(Value::Null);
        let provider = sfield(&body, "provider").trim().to_owned();
        let uid = sfield(&body, "uid").trim().to_owned();
        if provider.is_empty() || uid.is_empty() {
            return err(400, "provider/uid 必填");
        }
        let Some(pref) = find_provider(&s, &provider).await? else {
            return ok(json!({"ok": true}));
        };
        let rows = sqlx::query(
            "SELECT a.id, a.name, a.upstream_id FROM accounts a WHERE a.provider=$1 ORDER BY a.id",
        )
        .bind(pref.id)
        .fetch_all(&s.db)
        .await?;
        for row in rows {
            if account_uid(&row) == uid || row.get::<String, _>("name") == uid {
                let id: i32 = row.get("id");
                let mut tx = s.db.begin().await?;
                sqlx::query("UPDATE requests SET account=NULL WHERE account=$1")
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("UPDATE inspections SET account=NULL WHERE account=$1")
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM model_catalogs WHERE account=$1")
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM model_cooldowns WHERE account=$1")
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM video_tasks WHERE account=$1")
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("DELETE FROM accounts WHERE id=$1")
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
                tx.commit().await?;
                s.notify();
                break;
            }
        }
        return ok(json!({"ok": true}));
    }
    let rows = sqlx::query(
        "SELECT a.*, p.base, p.name AS provider_name,
         extract(epoch from a.last_used_at)::bigint AS last_used_epoch
         FROM accounts a JOIN providers p ON p.id=a.provider ORDER BY a.id",
    )
    .fetch_all(&s.db)
    .await?;
    let mut list = Vec::new();
    for row in &rows {
        let base: String = row.get("base");
        list.push(row_account_view(row, &canonical_provider(&base)));
    }
    ok(json!({"accounts": list}))
}

pub async fn account_action(State(s): State<Shared>, req: Request) -> ApiResult<Response> {
    if req.method() != Method::POST {
        return err(405, "POST only");
    }
    let body = body_json(req).await.unwrap_or(Value::Null);
    let provider = sfield(&body, "provider").trim().to_owned();
    let uid = sfield(&body, "uid").trim().to_owned();
    let action = sfield(&body, "action").trim().to_owned();
    if provider.is_empty() || uid.is_empty() {
        return err(400, "参数错误");
    }
    let Some(pref) = find_provider(&s, &provider).await? else {
        return err(404, "账号不存在");
    };
    let candidates = sqlx::query(
        "SELECT a.id, a.upstream_id, a.name, a.enabled, a.needs_relogin, a.login_name
         FROM accounts a WHERE a.provider=$1 ORDER BY a.id",
    )
    .bind(pref.id)
    .fetch_all(&s.db)
    .await?;
    let mut found = None;
    for row in &candidates {
        if account_uid(row) == uid || row.get::<String, _>("name") == uid {
            found = Some(row.get::<i32, _>("id"));
            break;
        }
    }
    let Some(id) = found else {
        return err(404, "账号不存在");
    };
    match action.as_str() {
        "checkin" => {
            let result = scheduler::checkin_account(&s, id)
                .await
                .map_err(ApiError::from)?;
            s.notify();
            ok(result)
        }
        "quota" => {
            if providers::native(&pref.base) {
                if let Err(e) = scheduler::refresh_token_account(&s, id).await {
                    return err(500, format!("token 刷新失败: {}", e.1));
                }
            }
            let quota = scheduler::refresh_quota(&s, id, false)
                .await
                .map_err(|e| ApiError(500, e.1.to_owned()))?;
            s.notify();
            ok(quota)
        }
        "refresh_token" => {
            let value = scheduler::refresh_token_account(&s, id)
                .await
                .map_err(|e| ApiError(500, e.1.to_owned()))?;
            s.notify();
            ok(value)
        }
        "toggle" => {
            let row = sqlx::query("SELECT enabled FROM accounts WHERE id=$1")
                .bind(id)
                .fetch_optional(&s.db)
                .await?
                .ok_or(ApiError(404, "账号不存在".to_owned()))?;
            let enabled: bool = row.get("enabled");
            let new_disabled = enabled;
            sqlx::query("UPDATE accounts SET enabled=$1 WHERE id=$2")
                .bind(!new_disabled)
                .bind(id)
                .execute(&s.db)
                .await?;
            s.notify();
            ok(json!({"ok": true, "disabled": new_disabled}))
        }
        "resume" => {
            let row = sqlx::query("SELECT needs_relogin FROM accounts WHERE id=$1")
                .bind(id)
                .fetch_optional(&s.db)
                .await?
                .ok_or(ApiError(404, "账号不存在".to_owned()))?;
            let needs: bool = row.get("needs_relogin");
            if !needs {
                return err(400, "账号无需恢复");
            }
            sqlx::query(
                "UPDATE accounts SET needs_relogin=false, enabled=true, cooldown=NULL, reason=NULL WHERE id=$1",
            )
            .bind(id)
            .execute(&s.db)
            .await?;
            sqlx::query("DELETE FROM model_cooldowns WHERE account=$1")
                .bind(id)
                .execute(&s.db)
                .await?;
            s.notify();
            ok(json!({"ok": true, "needs_relogin": false}))
        }
        _ => err(400, "未知 action"),
    }
}

pub async fn checkin_all(State(s): State<Shared>, req: Request) -> ApiResult<Response> {
    if req.method() != Method::POST {
        return err(405, "POST only");
    }
    scheduler::spawn_all_checkins(&s);
    s.notify();
    ok(json!({"ok": true, "message": "已发起全账号签到"}))
}

pub async fn refresh_all_quotas(State(s): State<Shared>, req: Request) -> ApiResult<Response> {
    if req.method() != Method::POST {
        return err(405, "POST only");
    }
    scheduler::spawn_refresh_all_quotas(&s);
    s.notify();
    ok(json!({"ok": true, "message": "已触发全账号额度刷新"}))
}

pub async fn models(State(s): State<Shared>, req: Request) -> ApiResult<Response> {
    let query = query_map(&req);
    let force = query.get("refresh").is_some_and(|v| v == "1");
    let list = catalog::panel_models(&s, force)
        .await
        .map_err(ApiError::from)?;
    ok(list)
}

pub async fn live(State(s): State<Shared>) -> ApiResult<Response> {
    ok(json!({"links": s.pool.live_snapshot()}))
}

pub async fn stream_events(State(s): State<Shared>) -> Response {
    let mut rx = s.events.subscribe();
    let stream = async_stream::stream! {
        yield Ok::<_, std::io::Error>(axum::body::Bytes::from_static(b"event: connected\ndata: ok\n\n"));
        let mut ticker = tokio::time::interval_at(
            tokio::time::Instant::now() + Duration::from_secs(20),
            Duration::from_secs(20),
        );
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                received = rx.recv() => match received {
                    Ok(()) => yield Ok(axum::body::Bytes::from_static(b"event: update\ndata: refresh\n\n")),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        yield Ok(axum::body::Bytes::from_static(b"event: update\ndata: refresh\n\n"));
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                },
                _ = ticker.tick() => {
                    yield Ok(axum::body::Bytes::from_static(b": ping\n\n"));
                }
            }
        }
    };
    Response::builder()
        .status(200)
        .header("content-type", "text/event-stream")
        .header("cache-control", "no-cache")
        .header("connection", "keep-alive")
        .header("x-accel-buffering", "no")
        .body(axum::body::Body::from_stream(stream))
        .unwrap()
}

async fn gateway_key(s: &Shared) -> ApiResult<String> {
    if s.runtime.production {
        return Ok(String::new());
    }
    let row = sqlx::query(
        "SELECT gateway_secret FROM apps WHERE gateway_secret IS NOT NULL AND enabled LIMIT 1",
    )
    .fetch_optional(&s.db)
    .await?;
    let Some(row) = row else {
        return Ok(String::new());
    };
    let cipher: Vec<u8> = row.get("gateway_secret");
    Ok(s.vault.open("gateway-key-v1", cipher).unwrap_or_default())
}

async fn open_mode(s: &Shared) -> bool {
    if s.runtime.production {
        return false;
    }
    sqlx::query_scalar::<_, bool>(
        "SELECT COALESCE((value #>> '{}')::boolean, false) FROM settings WHERE key='api_open'",
    )
    .fetch_optional(&s.db)
    .await
    .ok()
    .flatten()
    .unwrap_or(false)
}

pub async fn settings(State(s): State<Shared>, req: Request) -> ApiResult<Response> {
    match *req.method() {
        Method::GET | Method::HEAD => {
            let api_key = gateway_key(&s).await?;
            let open = open_mode(&s).await;
            let mut v = json!({"api_key": api_key});
            if open {
                v["auth_disabled"] = json!(true);
            }
            ok(v)
        }
        Method::POST => {
            if s.runtime.production {
                return err(403, "生产模式请在应用接入中管理单模型密钥");
            }
            let body = body_json(req).await.unwrap_or(Value::Null);
            let Some(raw_key) = body.get("api_key").and_then(Value::as_str) else {
                return err(400, "请求体需为 {\"api_key\":\"...\"}");
            };
            let key = raw_key.trim();
            if !key.is_empty()
                && (key.len() < 8
                    || key
                        .chars()
                        .any(|c| c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '"'))
            {
                return err(400, "密钥需为 8 位以上且不含空格/引号（留空 = 关闭鉴权）");
            }
            let sealed = s
                .vault
                .seal("gateway-key-v1", key)
                .ok_or(ApiError(500, "密钥加密失败".to_owned()))?;
            let digest = secret::hash(key);
            let mut tx = s.db.begin().await?;
            let existing =
                sqlx::query("SELECT id FROM apps WHERE gateway_secret IS NOT NULL LIMIT 1")
                    .fetch_optional(&mut *tx)
                    .await?;
            if let Some(row) = existing {
                let id: i32 = row.get("id");
                sqlx::query(
                    "UPDATE apps SET digest=$1, gateway_secret=$2, enabled=true WHERE id=$3",
                )
                .bind(&digest)
                .bind(sealed)
                .bind(id)
                .execute(&mut *tx)
                .await?;
            } else {
                let name = format!("默认网关 · {}", &key.chars().take(12).collect::<String>());
                sqlx::query(
                    "INSERT INTO apps(name,alias,digest,enabled,gateway_secret) VALUES($1,'',$2,true,$3)",
                )
                .bind(name)
                .bind(&digest)
                .bind(sealed)
                .execute(&mut *tx)
                .await?;
            }
            let open = key.is_empty();
            sqlx::query(
                "INSERT INTO settings(key,value,updated_at) VALUES('api_open',$1,now())
                 ON CONFLICT(key) DO UPDATE SET value=EXCLUDED.value, updated_at=now()",
            )
            .bind(json!(open))
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            s.notify();
            ok(json!({"ok": true, "auth_disabled": open}))
        }
        _ => err(405, "GET/POST only"),
    }
}

struct Bounds {
    today: i64,
    yesterday: i64,
    d7: i64,
    d30: i64,
    now: i64,
    next_midnight: i64,
}

async fn bounds(s: &Shared) -> ApiResult<Bounds> {
    let row = sqlx::query(
        "SELECT extract(epoch from date_trunc('day',now()))::bigint AS today,
         extract(epoch from date_trunc('day',now()) - interval '1 day')::bigint AS yesterday,
         extract(epoch from date_trunc('day',now()) - interval '6 days')::bigint AS d7,
         extract(epoch from date_trunc('day',now()) - interval '29 days')::bigint AS d30,
         extract(epoch from now())::bigint AS now_ts,
         extract(epoch from date_trunc('day',now()) + interval '1 day')::bigint AS next_midnight",
    )
    .fetch_one(&s.db)
    .await?;
    Ok(Bounds {
        today: row.get("today"),
        yesterday: row.get("yesterday"),
        d7: row.get("d7"),
        d30: row.get("d30"),
        now: row.get("now_ts"),
        next_midnight: row.get("next_midnight"),
    })
}

struct PricingCtx {
    map: HashMap<String, Value>,
    usd_cny: f64,
}

async fn pricing_ctx(s: &Shared) -> ApiResult<PricingCtx> {
    let rows = sqlx::query("SELECT id, pricing FROM published_models")
        .fetch_all(&s.db)
        .await?;
    let mut map = HashMap::new();
    for row in rows {
        let id: String = row.get("id");
        let pricing: Value = row.get("pricing");
        let positive = ["input", "output", "per_call"]
            .iter()
            .any(|k| pricing.get(*k).and_then(Value::as_f64).is_some_and(|n| n > 0.0));
        if positive {
            map.insert(id.to_ascii_lowercase(), pricing);
        }
    }
    let usd_cny = s.config.read().await.effective_usd_cny();
    Ok(PricingCtx { map, usd_cny })
}

impl PricingCtx {
    fn cost(&self, model: &str, prompt: i64, completion: i64, cached: i64, calls: i64) -> f64 {
        let normalized = config::normalize_model(model);
        let published = self.map.get(&normalized);
        config::cost_cny(
            model,
            prompt,
            completion,
            cached,
            calls,
            published,
            self.usd_cny,
        )
    }
}

async fn today_usage(s: &Shared, ctx: &PricingCtx) -> ApiResult<(Vec<Value>, Value)> {
    let rows = sqlx::query(
        "SELECT r.model, COALESCE(p.base,'') AS base,
         COALESCE(a.upstream_id, a.name, '') AS account,
         count(*)::bigint AS requests,
         COALESCE(sum(COALESCE(r.prompt_tokens,0)),0)::bigint AS prompt_tokens,
         COALESCE(sum(COALESCE(r.completion_tokens,0)),0)::bigint AS completion_tokens,
         COALESCE(sum(COALESCE(r.tokens, COALESCE(r.prompt_tokens,0)+COALESCE(r.completion_tokens,0), 0)),0)::bigint AS total_tokens,
         COALESCE(sum(COALESCE(r.cache_tokens,0)),0)::bigint AS cache_tokens,
         COALESCE(sum(COALESCE(r.calls,0)),0)::bigint AS calls,
         COALESCE(max(NULLIF(r.unit,'')),'') AS unit
         FROM requests r
         LEFT JOIN providers p ON p.id=r.provider
         LEFT JOIN accounts a ON a.id=r.account
         WHERE r.status=200 AND r.started >= date_trunc('day',now())
         GROUP BY r.model, p.base, COALESCE(a.upstream_id, a.name, '')
         ORDER BY requests DESC, r.model, account",
    )
    .fetch_all(&s.db)
    .await?;
    let mut list = Vec::new();
    let (mut reqs, mut pr, mut cp, mut tt, mut ca, mut calls) =
        (0i64, 0i64, 0i64, 0i64, 0i64, 0i64);
    let mut cost_sum = 0.0f64;
    for row in rows {
        let model: String = row.get("model");
        let base: String = row.get("base");
        let account: String = row.get("account");
        let provider = canonical_provider(&base);
        let requests: i64 = row.get("requests");
        let prompt_tokens: i64 = row.get("prompt_tokens");
        let completion_tokens: i64 = row.get("completion_tokens");
        let total_tokens: i64 = row.get("total_tokens");
        let cache_tokens: i64 = row.get("cache_tokens");
        let row_calls: i64 = row.get("calls");
        let unit: String = row.get("unit");
        let cost = ctx.cost(
            &model,
            prompt_tokens,
            completion_tokens,
            cache_tokens,
            row_calls,
        );
        let mut v = json!({
            "provider": provider,
            "account": account,
            "model": model,
            "requests": requests,
            "prompt_tokens": prompt_tokens,
            "completion_tokens": completion_tokens,
            "total_tokens": total_tokens,
            "cache_tokens": cache_tokens,
            "cost_cny": cost,
        });
        if row_calls != 0 {
            v["calls"] = json!(row_calls);
        }
        if !unit.is_empty() {
            v["unit"] = json!(unit);
        }
        list.push(v);
        reqs += requests;
        pr += prompt_tokens;
        cp += completion_tokens;
        tt += total_tokens;
        ca += cache_tokens;
        calls += row_calls;
        cost_sum += cost;
    }
    let mut total = json!({
        "requests": reqs,
        "prompt_tokens": pr,
        "completion_tokens": cp,
        "total_tokens": tt,
        "cache_tokens": ca,
        "cost_cny": cost_sum,
    });
    if calls != 0 {
        total["calls"] = json!(calls);
    }
    Ok((list, total))
}

async fn history_days(s: &Shared, days: i32) -> ApiResult<Vec<Value>> {
    let rows = sqlx::query(
        "SELECT to_char(d::date,'YYYY-MM-DD') AS day,
         count(r.id)::bigint AS requests,
         COALESCE(sum(COALESCE(r.prompt_tokens,0)),0)::bigint AS prompt_tokens,
         COALESCE(sum(COALESCE(r.completion_tokens,0)),0)::bigint AS completion_tokens,
         COALESCE(sum(COALESCE(r.tokens, COALESCE(r.prompt_tokens,0)+COALESCE(r.completion_tokens,0), 0)),0)::bigint AS total_tokens,
         COALESCE(sum(COALESCE(r.cache_tokens,0)),0)::bigint AS cache_tokens,
         COALESCE(sum(COALESCE(r.calls,0)),0)::bigint AS calls
         FROM generate_series(current_date - ($1::int - 1), current_date, interval '1 day') d
         LEFT JOIN requests r ON r.status=200
            AND r.started >= d AND r.started < d + interval '1 day'
         GROUP BY d ORDER BY d",
    )
    .bind(days)
    .fetch_all(&s.db)
    .await?;
    Ok(rows
        .iter()
        .map(|row| {
            let calls: i64 = row.get("calls");
            let mut v = json!({
                "day": row.get::<String, _>("day"),
                "requests": row.get::<i64, _>("requests"),
                "prompt_tokens": row.get::<i64, _>("prompt_tokens"),
                "completion_tokens": row.get::<i64, _>("completion_tokens"),
                "total_tokens": row.get::<i64, _>("total_tokens"),
                "cache_tokens": row.get::<i64, _>("cache_tokens"),
            });
            if calls != 0 {
                v["calls"] = json!(calls);
            }
            v
        })
        .collect())
}

fn sum_days(days: &[Value]) -> Value {
    let (mut reqs, mut pr, mut cp, mut tt, mut ca) = (0i64, 0i64, 0i64, 0i64, 0i64);
    for d in days {
        reqs += d["requests"].as_i64().unwrap_or(0);
        pr += d["prompt_tokens"].as_i64().unwrap_or(0);
        cp += d["completion_tokens"].as_i64().unwrap_or(0);
        tt += d["total_tokens"].as_i64().unwrap_or(0);
        ca += d["cache_tokens"].as_i64().unwrap_or(0);
    }
    json!({
        "requests": reqs,
        "prompt_tokens": pr,
        "completion_tokens": cp,
        "total_tokens": tt,
        "cache_tokens": ca,
    })
}

fn display_provider(canonical: &str, fallback: &str) -> String {
    match canonical {
        "workbuddy" => "WorkBuddy".to_owned(),
        "workbuddy-intl" => "WorkBuddy 国际".to_owned(),
        "qwen" => "Qwen".to_owned(),
        "qwenwork" => "QwenWork".to_owned(),
        "trae" => "Trae".to_owned(),
        "trae-legacy" => "Trae Legacy".to_owned(),
        "qoder" => "Qoder".to_owned(),
        "qoder-intl" => "Qoder 国际".to_owned(),
        "doubao" => "豆包".to_owned(),
        "qodercn" => "Qoder CN".to_owned(),
        other => {
            if other.is_empty() {
                fallback.to_owned()
            } else {
                other.to_owned()
            }
        }
    }
}

fn next_checkin_unix(schedule: &Value, now: i64) -> i64 {
    if !schedule["checkin_enabled"].as_bool().unwrap_or(false) {
        return 0;
    }
    let mut hours: Vec<i64> = schedule["checkin_hours"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_i64).collect())
        .unwrap_or_default();
    if hours.is_empty() {
        return 0;
    }
    hours.sort_unstable();
    let day = 86400;
    let day_start = now - now.rem_euclid(day);
    for hour in &hours {
        let candidate = day_start + (*hour) * 3600;
        if candidate > now {
            return candidate;
        }
    }
    day_start + hours[0] * 3600 + day
}

pub async fn overview(State(s): State<Shared>) -> ApiResult<Response> {
    let cfg = s.config.read().await.clone();
    let b = bounds(&s).await?;
    let ctx = pricing_ctx(&s).await?;
    let (today_rows, today_total) = today_usage(&s, &ctx).await?;
    let history = history_days(&s, 30).await?;
    let history_len = history.len();
    let d7_part = if history_len >= 7 {
        &history[history_len - 7..]
    } else {
        &history[..]
    };
    let mut d7 = sum_days(d7_part);
    let mut d30 = sum_days(&history);
    let (c7, c30) = historical_costs(&s, b.d7, b.d30).await?;
    d7["cost_cny"] = json!(c7);
    d30["cost_cny"] = json!(c30);

    let rows = sqlx::query(
        "SELECT a.id, a.name, a.upstream_id, a.enabled, a.needs_relogin, a.login_name,
         a.quota, a.source,
         p.base, p.name AS provider_name,
         extract(epoch from a.cooldown)::bigint AS cooldown_epoch,
         extract(epoch from a.last_used_at)::bigint AS last_used_epoch
         FROM accounts a JOIN providers p ON p.id=a.provider ORDER BY a.id",
    )
    .fetch_all(&s.db)
    .await?;
    let mut quota_rows = HashMap::new();
    for qrow in sqlx::query(
        "SELECT id, quota, extract(epoch from quota_at)::bigint AS epoch
         FROM accounts WHERE quota IS NOT NULL",
    )
    .fetch_all(&s.db)
    .await?
    {
        let id: i32 = qrow.get("id");
        let quota: Value = qrow.get("quota");
        let epoch: Option<i64> = qrow.try_get("epoch").ok().flatten();
        quota_rows.insert(id, (quota, epoch.unwrap_or(0)));
    }
    let mut cooldown_rows: HashMap<i32, Vec<(String, i64)>> = HashMap::new();
    for crow in sqlx::query(
        "SELECT account, model, extract(epoch from until)::bigint AS until
         FROM model_cooldowns WHERE until > now()",
    )
    .fetch_all(&s.db)
    .await?
    {
        let id: i32 = crow.get("account");
        let model: String = crow.get("model");
        let until: i64 = crow.get("until");
        cooldown_rows.entry(id).or_default().push((model, until));
    }
    let mut checkin_rows: HashMap<i32, Value> = HashMap::new();
    for ci in sqlx::query(
        "SELECT DISTINCT ON (account) account, ok, already, info, message, credits
         FROM checkins WHERE created >= date_trunc('day',now())
         ORDER BY account, id DESC",
    )
    .fetch_all(&s.db)
    .await?
    {
        let id: i32 = ci.get("account");
        checkin_rows.insert(
            id,
            json!({
                "ok": ci.get::<bool, _>("ok"),
                "already": ci.get::<bool, _>("already"),
                "info": ci.get::<bool, _>("info"),
                "message": ci.get::<String, _>("message"),
                "credits_earned": ci.get::<i64, _>("credits"),
            }),
        );
    }

    let mut views = Vec::new();
    let mut provider_count: HashMap<String, i64> = HashMap::new();
    let (
        mut total_credits,
        mut total_ide_credits,
        mut qwen_remaining,
        mut qoder_remaining,
        mut qwenwork_remaining,
    ) = (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for row in &rows {
        let id: i32 = row.get("id");
        let base: String = row.get("base");
        let canonical = canonical_provider(&base);
        let provider_name = display_provider(&canonical, &row.get::<String, _>("provider_name"));
        let enabled: bool = row.get("enabled");
        let needs_relogin: bool = row.get("needs_relogin");
        let disabled = !enabled;
        let uid = account_uid(row);
        *provider_count.entry(canonical.clone()).or_insert(0) += 1;
        let login_name: Option<String> = row.try_get("login_name").ok().flatten();
        let source: String = row.try_get("source").ok().unwrap_or_default();
        let view_account = row_account_view(row, &canonical);
        let expires_at = view_account["expires_at"].as_i64().unwrap_or(0);
        let cooldown_epoch: Option<i64> = row.try_get("cooldown_epoch").ok().flatten();
        let cooldown = cooldown_epoch.filter(|v| *v > b.now);
        let mut status = String::new();
        let mut token_days_left = 0.0f64;
        if needs_relogin {
            status = "relogin".to_owned();
        }
        if expires_at > 0 {
            token_days_left = (expires_at - b.now) as f64 / 86400.0;
            if expires_at < b.now {
                status = "expired".to_owned();
            }
        }
        if cooldown.is_some() && status.is_empty() {
            status = "cooldown".to_owned();
        }
        if disabled {
            status = "disabled".to_owned();
        }
        if status.is_empty() {
            status = "ok".to_owned();
        }
        let mut view = json!({
            "provider": canonical,
            "provider_name": provider_name,
            "uid": uid,
            "nickname": login_name.clone().unwrap_or_default(),
            "disabled": disabled,
            "needs_relogin": needs_relogin,
            "expires_at": expires_at,
            "token_days_left": token_days_left,
            "cooldown_until": cooldown.unwrap_or(0),
            "inflight": s.pool.active(id),
            "status": status,
        });
        if !source.is_empty() {
            view["source"] = json!(source);
        }
        if let Some(login) = login_name.as_deref() {
            if login.contains('@') {
                view["email"] = json!(login);
            }
        }
        if let Some(list) = cooldown_rows.get(&id) {
            let mut latest = 0i64;
            let mut labels = Vec::new();
            for (model, until) in list {
                latest = latest.max(*until);
                labels.push(if model.is_empty() {
                    "全部模型".to_owned()
                } else {
                    model.clone()
                });
            }
            if latest > b.now {
                view["cooldown_until"] = json!(latest);
                labels.sort();
                view["cooldown_models"] = json!(labels);
                if view["status"].as_str() == Some("ok") && !disabled && !needs_relogin {
                    view["status"] = json!("cooldown");
                }
            }
        }
        if let Some((quota, epoch)) = quota_rows.get(&id) {
            let mut q = quota.clone();
            if let Some(obj) = q.as_object_mut() {
                obj.entry("provider").or_insert(json!(canonical));
                obj.entry("uid").or_insert(json!(uid));
                obj.entry("fetched_at").or_insert(json!(epoch));
                let daily = obj.get("daily").and_then(Value::as_bool).unwrap_or(false);
                let resets = obj
                    .get("detail")
                    .and_then(|d| d.get("resets_at_unix"))
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                if resets > b.now {
                    obj.entry("resets_at_unix").or_insert(json!(resets));
                } else if daily {
                    obj.insert("resets_at_unix".to_owned(), json!(b.next_midnight));
                    obj.insert("window_seconds".to_owned(), json!(86400));
                }
                obj.entry("remaining").or_insert(json!(0));
                obj.entry("used").or_insert(json!(0));
                obj.entry("limit").or_insert(json!(0));
                obj.entry("unit").or_insert(json!(""));
                obj.entry("healthy").or_insert(json!(true));
            }
            let credits = q["credits"].as_f64().unwrap_or(0.0);
            let remaining = q["remaining"].as_f64().unwrap_or(0.0);
            match canonical.as_str() {
                "workbuddy" | "workbuddy-intl" => total_credits += credits,
                "trae" => total_ide_credits += remaining,
                "qwen" => qwen_remaining += remaining,
                "qoder" | "qoder-intl" => qoder_remaining += remaining,
                "qwenwork" => qwenwork_remaining += remaining,
                _ => {}
            }
            view["quota"] = q;
        }
        if let Some(ci) = checkin_rows.get(&id) {
            view["checkin_today"] = ci.clone();
        }
        views.push(view);
    }

    let mut model_count = Map::new();
    if let Ok(Value::Object(all)) = catalog::panel_models(&s, false).await {
        for (pid, models) in all {
            if let Some(arr) = models.as_array() {
                if !arr.is_empty() {
                    model_count.insert(pid, json!(arr.len()));
                }
            }
        }
    }

    let schedule_cfg = cfg.to_json();
    let schedule = json!({
        "checkin_enabled": schedule_cfg["schedule"]["checkin_enabled"],
        "checkin_hours": schedule_cfg["schedule"]["checkin_hours"],
        "tasks_enabled": schedule_cfg["schedule"]["tasks_enabled"],
        "next_checkin": next_checkin_unix(&schedule_cfg["schedule"], b.now),
        "quota_refresh_minutes": schedule_cfg["schedule"]["quota_refresh_minutes"],
        "token_refresh_hours": schedule_cfg["schedule"]["token_refresh_hours"],
    });
    let api_key = gateway_key(&s).await?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(b.now);
    ok(json!({
        "accounts": views,
        "account_total": views.len(),
        "provider_count": provider_count,
        "model_count": model_count,
        "today": today_total,
        "today_by_model": today_rows,
        "usage_days": {"d7": d7, "d30": d30},
        "schedule": schedule,
        "total_credits": total_credits,
        "total_ide_credits": total_ide_credits,
        "qwen_remaining": qwen_remaining,
        "qoder_remaining": qoder_remaining,
        "qwenwork_remaining": qwenwork_remaining,
        "usd_cny": ctx.usd_cny,
        "gateway_url": "/v1",
        "listen": host(),
        "api_key": api_key,
        "data_dir": ".local",
        "now": now,
    }))
}

async fn historical_costs(s: &Shared, from7: i64, from30: i64) -> ApiResult<(f64, f64)> {
    let ctx = pricing_ctx(s).await?;
    let sum_for = |rows: Vec<PgRow>| -> f64 {
        rows.iter()
            .map(|row| {
                ctx.cost(
                    &row.get::<String, _>("model"),
                    row.get("prompt_tokens"),
                    row.get("completion_tokens"),
                    row.get("cache_tokens"),
                    0,
                )
            })
            .sum()
    };
    let query = "SELECT r.model,
         COALESCE(sum(COALESCE(r.prompt_tokens,0)),0)::bigint AS prompt_tokens,
         COALESCE(sum(COALESCE(r.completion_tokens,0)),0)::bigint AS completion_tokens,
         COALESCE(sum(COALESCE(r.cache_tokens,0)),0)::bigint AS cache_tokens
         FROM requests r WHERE r.status<>0 AND extract(epoch from r.started)::bigint >= $1
         GROUP BY r.model";
    let rows7 = sqlx::query(query)
        .bind(from7)
        .fetch_all(&s.db)
        .await?;
    let rows30 = sqlx::query(query)
        .bind(from30)
        .fetch_all(&s.db)
        .await?;
    Ok((sum_for(rows7), sum_for(rows30)))
}

struct LogEntry {
    id: String,
    ts: i64,
    protocol: String,
    model: String,
    provider: String,
    account: String,
    stream: bool,
    prompt: i64,
    completion: i64,
    total: i64,
    cache: i64,
    calls: i64,
    unit: String,
    first_ms: i64,
    elapsed_ms: i64,
    status: i32,
    ok: bool,
    error: String,
    attempts: Vec<String>,
    client: String,
}

impl LogEntry {
    fn cost(&self, ctx: &PricingCtx) -> f64 {
        ctx.cost(
            &self.model,
            self.prompt,
            self.completion,
            self.cache,
            self.calls,
        )
    }
}

async fn fetch_entries(
    s: &Shared,
    from: Option<i64>,
    to: Option<i64>,
    model_filter: &str,
    status_filter: &str,
) -> ApiResult<Vec<LogEntry>> {
    let rows = sqlx::query(
        "SELECT r.id,
         extract(epoch from r.started)::bigint AS ts,
         r.protocol, r.model, COALESCE(p.base,'') AS base,
         COALESCE(a.upstream_id, a.name, '') AS account,
         r.streaming, COALESCE(r.prompt_tokens,0)::bigint AS prompt_tokens,
         COALESCE(r.completion_tokens,0)::bigint AS completion_tokens,
         COALESCE(r.tokens, COALESCE(r.prompt_tokens,0)+COALESCE(r.completion_tokens,0), 0)::bigint AS total_tokens,
         COALESCE(r.cache_tokens,0)::bigint AS cache_tokens,
         COALESCE(r.calls,0)::bigint AS calls,
         r.unit, COALESCE(r.first_ms,0)::bigint AS first_ms,
         COALESCE(r.elapsed_ms,0)::bigint AS elapsed_ms,
         r.status, r.detail, r.attempts, r.client
         FROM requests r
         LEFT JOIN providers p ON p.id=r.provider
         LEFT JOIN accounts a ON a.id=r.account
         WHERE r.status<>0
           AND ($1::bigint IS NULL OR extract(epoch from r.started)::bigint >= $1)
           AND ($2::bigint IS NULL OR extract(epoch from r.started)::bigint < $2)
           AND ($3::text = '' OR position(lower($3) in lower(r.model)) > 0)
           AND ($4::text = '' OR ($4='ok' AND r.status=200) OR ($4='fail' AND r.status<>200))
         ORDER BY r.started DESC, r.id DESC",
    )
    .bind(from)
    .bind(to)
    .bind(model_filter)
    .bind(status_filter)
    .fetch_all(&s.db)
    .await?;
    let providers = provider_rows(s).await?;
    let id_to_base: HashMap<i32, String> =
        providers.iter().map(|p| (p.id, p.base.clone())).collect();
    let mut out = Vec::new();
    for row in rows {
        let raw_status: i32 = row.get("status");
        let ok = raw_status == 200;
        let protocol: String = row.try_get("protocol").unwrap_or_default();
        let base: String = row.get("base");
        let canonical = canonical_provider(&base);
        let media = protocol == "image" || protocol == "video";
        let provider = if ok || media { canonical } else { String::new() };
        let mut account: String = row.get("account");
        if !ok {
            account.clear();
        }
        let attempts_value: Value = row.try_get("attempts").unwrap_or_else(|_| json!([]));
        let attempts = format_attempts(&attempts_value, &id_to_base);
        let detail: Option<String> = row.try_get("detail").ok();
        let error = if ok {
            String::new()
        } else {
            detail
                .unwrap_or_default()
                .lines()
                .next()
                .unwrap_or("")
                .trim()
                .to_owned()
        };
        let elapsed_ms: i64 = row.get("elapsed_ms");
        let total_tokens: i64 = row.get("total_tokens");
        let prompt_tokens: i64 = row.get("prompt_tokens");
        let completion_tokens: i64 = row.get("completion_tokens");
        let total = if total_tokens > 0 {
            total_tokens
        } else {
            prompt_tokens + completion_tokens
        };
        out.push(LogEntry {
            id: row.get("id"),
            ts: row.get("ts"),
            protocol,
            model: row.get("model"),
            provider,
            account,
            stream: row.get("streaming"),
            prompt: prompt_tokens,
            completion: completion_tokens,
            total,
            cache: row.get("cache_tokens"),
            calls: row.get("calls"),
            unit: row.try_get("unit").unwrap_or_default(),
            first_ms: row.get("first_ms"),
            elapsed_ms,
            status: raw_status,
            ok,
            error,
            attempts,
            client: row.try_get("client").unwrap_or_default(),
        });
    }
    Ok(out)
}

fn format_attempts(value: &Value, providers: &HashMap<i32, String>) -> Vec<String> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        if let Some(text) = item.as_str() {
            out.push(text.to_owned());
            continue;
        }
        let Some(obj) = item.as_object() else {
            continue;
        };
        let provider = obj
            .get("provider")
            .and_then(|v| match v {
                Value::String(s) => Some(s.clone()),
                Value::Number(n) => n
                    .as_i64()
                    .and_then(|id| {
                        providers
                            .get(&(id as i32))
                            .map(|base| canonical_provider(base))
                    })
                    .or_else(|| Some(n.to_string())),
                _ => None,
            })
            .unwrap_or_default();
        let model = obj
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let ok = obj.get("ok").and_then(Value::as_bool).unwrap_or(false);
        let note = obj
            .get("error")
            .or_else(|| obj.get("note"))
            .or_else(|| obj.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        if ok {
            out.push(format!("{provider}/{model} ✓"));
        } else if note.is_empty() {
            out.push(format!("{provider}/{model} ✗"));
        } else {
            out.push(format!("{provider}/{model} ✗ {note}"));
        }
    }
    out
}

fn percentile(sorted: &[i64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    if sorted.len() == 1 {
        return sorted[0] as f64;
    }
    let pos = p * (sorted.len() - 1) as f64;
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    let frac = pos - lo as f64;
    sorted[lo] as f64 + (sorted[hi] - sorted[lo]) as f64 * frac
}

fn round_1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn compute_stats(entries: &[LogEntry], ctx: &PricingCtx) -> Value {
    let oks: Vec<&LogEntry> = entries.iter().filter(|e| e.ok).collect();
    let total_requests = entries.len() as i64;
    let ok_count = oks.len() as i64;
    let fail_count = total_requests - ok_count;
    let mut durations: Vec<i64> = Vec::new();
    let mut firsts: Vec<i64> = Vec::new();
    for e in &oks {
        if e.elapsed_ms > 0 {
            durations.push(e.elapsed_ms);
        }
        if e.first_ms > 0 {
            firsts.push(e.first_ms);
        }
    }
    durations.sort_unstable();
    firsts.sort_unstable();
    let total_ms: i64 = oks.iter().map(|e| e.elapsed_ms).sum();
    let avg_ms = if total_requests > 0 {
        total_ms as f64 / total_requests as f64
    } else {
        0.0
    };
    let avg_first_ms = if ok_count > 0 {
        firsts.iter().sum::<i64>() as f64 / ok_count as f64
    } else {
        0.0
    };
    let p50 = percentile(&durations, 0.5);
    let p90 = percentile(&durations, 0.9);
    let p99 = percentile(&durations, 0.99);
    let max_ms = durations.last().copied().unwrap_or(0);

    let mut by_model: std::collections::BTreeMap<String, i64> = std::collections::BTreeMap::new();
    let mut by_line: std::collections::BTreeMap<String, i64> = std::collections::BTreeMap::new();
    let mut by_status: std::collections::BTreeMap<String, i64> = std::collections::BTreeMap::new();
    let mut by_client: std::collections::BTreeMap<String, i64> = std::collections::BTreeMap::new();
    let mut latency_samples: HashMap<String, Vec<(i64, i64)>> = HashMap::new();
    let mut gap_samples: HashMap<String, Vec<(i64, i64)>> = HashMap::new();
    let mut usage_map: HashMap<(String, String, String), (i64, i64, i64, i64, i64, i64)> =
        HashMap::new();
    let mut cost_tokens: HashMap<String, (i64, i64, i64)> = HashMap::new();
    let mut prev_by_client: HashMap<String, (i64, i64)> = HashMap::new();

    for e in entries {
        *by_model.entry(e.model.clone()).or_insert(0) += 1;
        let line = if e.provider.is_empty() {
            e.model.clone()
        } else {
            format!("{}/{}", e.provider, e.model)
        };
        *by_line.entry(line).or_insert(0) += 1;
        *by_status.entry(e.status.to_string()).or_insert(0) += 1;
        let client = if e.client.trim().is_empty() {
            "未知".to_owned()
        } else {
            e.client.clone()
        };
        *by_client.entry(client.clone()).or_insert(0) += 1;
        let gap_value = prev_by_client
            .get(&client)
            .map(|(prev_ts, prev_ms)| (*prev_ts - e.ts) * 1000 - *prev_ms);
        if let Some(gap) = gap_value {
            if (1000..=1_800_000).contains(&gap) {
                gap_samples
                    .entry(client.clone())
                    .or_default()
                    .push((e.ts, gap));
            }
        }
        prev_by_client.insert(client, (e.ts, e.elapsed_ms));
        if e.ok && e.stream && e.first_ms > 0 && e.elapsed_ms > e.first_ms {
            latency_samples
                .entry(e.model.clone())
                .or_default()
                .push((e.first_ms, e.elapsed_ms));
        }
        let key = (e.model.clone(), e.provider.clone(), e.account.clone());
        let slot = usage_map.entry(key).or_insert((0, 0, 0, 0, 0, 0));
        slot.0 += 1;
        slot.1 += e.prompt;
        slot.2 += e.completion;
        slot.3 += e.total;
        slot.4 += e.cache;
        if !e.ok {
            slot.5 += 1;
        }
        let ct = cost_tokens.entry(e.model.clone()).or_insert((0, 0, 0));
        ct.0 += e.prompt;
        ct.1 += e.completion;
        ct.2 += e.cache;
    }
    let mut cost_by_model = Vec::new();
    for (model, (p, c, ca)) in &cost_tokens {
        cost_by_model.push(json!({
            "model": model,
            "cost_cny": ctx.cost(model, *p, *c, *ca, 0),
        }));
    }

    let mut latency_by_model = Vec::new();
    let mut lat_list: Vec<(String, Vec<i64>, Vec<i64>)> = latency_samples
        .into_iter()
        .filter(|(_, values)| values.len() >= 5)
        .map(|(model, values)| {
            let mut generation = values.iter().map(|(_, total)| *total).collect::<Vec<_>>();
            let mut first = values.iter().map(|(first, _)| *first).collect::<Vec<_>>();
            generation.sort_unstable();
            first.sort_unstable();
            (model, generation, first)
        })
        .collect();
    lat_list.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.cmp(&b.0)));
    for (model, generation, first) in lat_list.into_iter().take(12) {
        latency_by_model.push(json!({
            "model": model,
            "samples": generation.len(),
            "p50_ms": round_1(percentile(&generation, 0.5)),
            "p90_ms": round_1(percentile(&generation, 0.9)),
            "first_p50_ms": round_1(percentile(&first, 0.5)),
            "first_p90_ms": round_1(percentile(&first, 0.9)),
        }));
    }

    let mut gap_by_client = Vec::new();
    for (client, mut samples) in gap_samples {
        if samples.len() < 5 {
            continue;
        }
        samples.sort_by(|a, b| a.0.cmp(&b.0));
        let mut values: Vec<i64> = samples.iter().map(|(_, gap)| *gap).collect();
        values.sort_unstable();
        gap_by_client.push(json!({
            "client": client,
            "samples": values.len(),
            "p50_ms": round_1(percentile(&values, 0.5)),
            "p90_ms": round_1(percentile(&values, 0.9)),
        }));
    }
    gap_by_client.sort_by(|a, b| {
        b["samples"]
            .as_i64()
            .cmp(&a["samples"].as_i64())
            .then(a["client"].as_str().cmp(&b["client"].as_str()))
    });
    gap_by_client.truncate(402);

    let mut usage_rows: Vec<Value> = usage_map
        .into_iter()
        .map(|((model, provider, account), (requests, p, c, t, ca, fail))| {
            json!({
                "model": model,
                "provider": provider,
                "account": account,
                "requests": requests,
                "prompt_tokens": p,
                "completion_tokens": c,
                "total_tokens": t,
                "cache_tokens": ca,
                "fail": fail,
                "cost_cny": ctx.cost(&model, p, c, ca, 0),
            })
        })
        .collect();
    usage_rows.sort_by(|a, b| {
        b["requests"]
            .as_i64()
            .cmp(&a["requests"].as_i64())
            .then(a["model"].as_str().cmp(&b["model"].as_str()))
    });
    usage_rows.truncate(60);

    let map_to_json = |m: std::collections::BTreeMap<String, i64>| -> Value {
        let mut obj = Map::new();
        for (k, v) in m {
            obj.insert(k, json!(v));
        }
        Value::Object(obj)
    };
    json!({
        "total": total_requests,
        "ok": ok_count,
        "fail": fail_count,
        "avg_ms": round_1(avg_ms),
        "p50_ms": round_1(p50),
        "p90_ms": round_1(p90),
        "p99_ms": round_1(p99),
        "max_ms": max_ms,
        "avg_first_ms": round_1(avg_first_ms),
        "latency_by_model": latency_by_model,
        "gap_by_client": gap_by_client,
        "by_model": map_to_json(by_model),
        "by_line": map_to_json(by_line),
        "by_status": map_to_json(by_status),
        "by_client": map_to_json(by_client),
        "cost_by_model": cost_by_model,
        "usage_rows": usage_rows,
    })
}

pub async fn requests(State(s): State<Shared>, req: Request) -> ApiResult<Response> {
    let query = query_map(&req);
    let b = bounds(&s).await?;
    let range = query
        .get("range")
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "all".to_owned());
    let range_norm = match range.as_str() {
        "today" | "yesterday" | "7d" | "30d" | "all" => range.as_str(),
        _ => "today",
    };
    let (from, to) = match range_norm {
        "today" => (Some(b.today), None),
        "yesterday" => (Some(b.yesterday), Some(b.today)),
        "7d" => (Some(b.d7), None),
        "30d" => (Some(b.d30), None),
        _ => (None, None),
    };
    let model_filter = query.get("model").cloned().unwrap_or_default();
    let status_filter = query
        .get("status")
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let limit = query
        .get("limit")
        .and_then(|v| v.trim().parse::<i64>().ok())
        .filter(|v| (1..=1000).contains(v))
        .unwrap_or(50) as usize;
    let offset = query
        .get("offset")
        .and_then(|v| v.trim().parse::<i64>().ok())
        .filter(|v| *v >= 0)
        .unwrap_or(0) as usize;
    let entries = fetch_entries(&s, from, to, &model_filter, &status_filter).await?;
    let ctx = pricing_ctx(&s).await?;
    let stats = compute_stats(&entries, &ctx);
    let total = entries.len();
    let page: Vec<Value> = entries
        .into_iter()
        .skip(offset)
        .take(limit)
        .map(|e| {
            let cost = e.cost(&ctx);
            let mut obj = Map::new();
            obj.insert("id".to_owned(), json!(e.id));
            obj.insert("ts".to_owned(), json!(e.ts));
            obj.insert("time".to_owned(), json!(format_time(e.ts)));
            obj.insert("protocol".to_owned(), json!(e.protocol));
            obj.insert("model".to_owned(), json!(e.model));
            obj.insert("provider".to_owned(), json!(e.provider));
            obj.insert("account".to_owned(), json!(e.account));
            obj.insert("stream".to_owned(), json!(e.stream));
            obj.insert("status".to_owned(), json!(e.status));
            obj.insert("ok".to_owned(), json!(e.ok));
            obj.insert("prompt_tokens".to_owned(), json!(e.prompt));
            obj.insert("completion_tokens".to_owned(), json!(e.completion));
            obj.insert("tokens".to_owned(), json!(e.total));
            obj.insert("cache_tokens".to_owned(), json!(e.cache));
            if e.calls != 0 {
                obj.insert("calls".to_owned(), json!(e.calls));
            }
            if !e.unit.is_empty() {
                obj.insert("unit".to_owned(), json!(e.unit));
            }
            obj.insert("first_ms".to_owned(), json!(e.first_ms));
            obj.insert("elapsed_ms".to_owned(), json!(e.elapsed_ms));
            obj.insert("total_ms".to_owned(), json!(e.elapsed_ms));
            obj.insert("error".to_owned(), json!(e.error));
            obj.insert("attempts".to_owned(), json!(e.attempts));
            obj.insert("cost_cny".to_owned(), json!(cost));
            obj.insert("client".to_owned(), json!(e.client));
            Value::Object(obj)
        })
        .collect();
    ok(json!({
        "entries": page,
        "stats": stats,
        "query": {"range": range_norm, "limit": limit, "offset": offset, "total": total},
    }))
}

fn format_time(ts: i64) -> String {
    let secs = ts.rem_euclid(86400);
    let hour = secs / 3600;
    let min = (secs % 3600) / 60;
    let sec = secs % 60;
    let days = ts.div_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02} {hour:02}:{min:02}:{sec:02}")
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub async fn usage(State(s): State<Shared>, req: Request) -> ApiResult<Response> {
    let query = query_map(&req);
    let days = query
        .get("days")
        .and_then(|v| v.trim().parse::<i64>().ok())
        .filter(|v| (1..=90).contains(v))
        .unwrap_or(7) as i32;
    let range = query
        .get("range")
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "today".to_owned());
    let range_norm = match range.as_str() {
        "today" | "7d" | "30d" | "all" => range.as_str(),
        _ => "today",
    };
    let history = history_days(&s, days).await?;
    let ctx = pricing_ctx(&s).await?;
    if range_norm == "today" {
        let (rows, totals) = today_usage(&s, &ctx).await?;
        return ok(json!({
            "history": history,
            "range": range_norm,
            "rows": rows,
            "totals": totals,
        }));
    }
    let b = bounds(&s).await?;
    let from = match range_norm {
        "7d" => Some(b.d7),
        "30d" => Some(b.d30),
        _ => None,
    };
    let entries = fetch_entries(&s, from, None, "", "").await?;
    let mut map: HashMap<(String, String, String), (i64, i64, i64, i64, i64, i64)> = HashMap::new();
    for e in &entries {
        let key = (e.model.clone(), e.provider.clone(), e.account.clone());
        let slot = map.entry(key).or_insert((0, 0, 0, 0, 0, 0));
        slot.0 += 1;
        slot.1 += e.prompt;
        slot.2 += e.completion;
        slot.3 += e.total;
        slot.4 += e.cache;
        if !e.ok {
            slot.5 += 1;
        }
    }
    let mut rows: Vec<Value> = map
        .into_iter()
        .map(|((model, provider, account), (requests, p, c, t, ca, fail))| {
            json!({
                "model": model,
                "provider": provider,
                "account": account,
                "requests": requests,
                "prompt_tokens": p,
                "completion_tokens": c,
                "total_tokens": t,
                "cache_tokens": ca,
                "fail": fail,
                "cost_cny": ctx.cost(&model, p, c, ca, 0),
            })
        })
        .collect();
    rows.sort_by(|a, b| {
        b["requests"]
            .as_i64()
            .cmp(&a["requests"].as_i64())
            .then(a["model"].as_str().cmp(&b["model"].as_str()))
    });
    let (mut reqs, mut pr, mut cp, mut tt, mut ca, mut fail, mut cost) =
        (0i64, 0i64, 0i64, 0i64, 0i64, 0i64, 0.0f64);
    for row in &rows {
        reqs += row["requests"].as_i64().unwrap_or(0);
        pr += row["prompt_tokens"].as_i64().unwrap_or(0);
        cp += row["completion_tokens"].as_i64().unwrap_or(0);
        tt += row["total_tokens"].as_i64().unwrap_or(0);
        ca += row["cache_tokens"].as_i64().unwrap_or(0);
        fail += row["fail"].as_i64().unwrap_or(0);
        cost += row["cost_cny"].as_f64().unwrap_or(0.0);
    }
    ok(json!({
        "history": history,
        "range": range_norm,
        "rows": rows,
        "totals": {
            "requests": reqs,
            "prompt_tokens": pr,
            "completion_tokens": cp,
            "total_tokens": tt,
            "cache_tokens": ca,
            "fail": fail,
            "cost_cny": cost,
        },
    }))
}

pub async fn publish(State(s): State<Shared>, req: Request) -> ApiResult<Response> {
    match *req.method() {
        Method::GET | Method::HEAD => publish_get(&s).await,
        Method::POST => {
            let bytes = body_bytes(req).await;
            let value: Value = if bytes.is_empty() {
                Value::Null
            } else {
                serde_json::from_slice(&bytes)
                    .map_err(|_| ApiError(400, "请求体不是合法 JSON".to_owned()))?
            };
            publish_post(&s, value).await
        }
        _ => err(405, "GET/POST only"),
    }
}

async fn publish_get(s: &Shared) -> ApiResult<Response> {
    let rows = sqlx::query(
        "SELECT id, note, type, strategy, pricing, channels FROM published_models
         ORDER BY lower(id), id",
    )
    .fetch_all(&s.db)
    .await?;
    let mut list = Vec::new();
    for row in rows {
        let id: String = row.get("id");
        let note: String = row.get("note");
        let kind: String = row.get("type");
        let strategy: String = row.get("strategy");
        let pricing: Value = row.get("pricing");
        let channels: Value = row.get("channels");
        let mut item = Map::new();
        item.insert("id".to_owned(), json!(id));
        if !note.is_empty() {
            item.insert("note".to_owned(), json!(note));
        }
        if !kind.is_empty() && kind != "chat" {
            item.insert("type".to_owned(), json!(kind));
        }
        item.insert("strategy".to_owned(), json!(strategy));
        if !pricing.is_null()
            && !(pricing.is_object()
                && pricing.as_object().is_some_and(|o| o.is_empty()))
        {
            item.insert("pricing".to_owned(), pricing);
        }
        let mut ch_list = Vec::new();
        if let Some(arr) = channels.as_array() {
            for ch in arr {
                let mut c = Map::new();
                c.insert("provider".to_owned(), ch["provider"].clone());
                c.insert("model".to_owned(), ch["model"].clone());
                if let Some(note) = ch["note"].as_str().filter(|s| !s.is_empty()) {
                    c.insert("note".to_owned(), json!(note));
                }
                if let Some(accounts) = ch.get("accounts").and_then(Value::as_array) {
                    if !accounts.is_empty() {
                        c.insert("accounts".to_owned(), Value::Array(accounts.clone()));
                    }
                }
                ch_list.push(Value::Object(c));
            }
        }
        item.insert("channels".to_owned(), Value::Array(ch_list));
        list.push(Value::Object(item));
    }
    let usd: f64 = sqlx::query_scalar::<_, f64>(
        "SELECT COALESCE((value #>> '{}')::double precision, 0) FROM settings WHERE key='pub_usd_cny'",
    )
    .fetch_optional(&s.db)
    .await?
    .unwrap_or(0.0);
    let stats_rows = sqlx::query("SELECT model, provider, upstream, ok, fail FROM channel_stats")
        .fetch_all(&s.db)
        .await?;
    let mut stats = Map::new();
    for row in stats_rows {
        let model: String = row.get("model");
        let provider: String = row.get("provider");
        let upstream: String = row.get("upstream");
        let key = format!("{}|{}|{}", model.to_ascii_lowercase(), provider, upstream);
        stats.insert(
            key,
            json!({"ok": row.get::<i64, _>("ok"), "fail": row.get::<i64, _>("fail")}),
        );
    }
    ok(json!({
        "models": list,
        "usd_cny": usd,
        "channel_stats": Value::Object(stats),
    }))
}

struct NormalizedModel {
    id: String,
    note: String,
    kind: String,
    strategy: String,
    pricing: Value,
    channels: Value,
}

fn parse_published(value: &Value) -> ApiResult<(Vec<NormalizedModel>, f64)> {
    let obj = match value {
        Value::Null => {
            return Ok((Vec::new(), 0.0));
        }
        Value::Object(obj) => obj,
        _ => return err(400, "请求体不是合法 JSON"),
    };
    let usd_cny = match obj.get("usd_cny") {
        None | Some(Value::Null) => 0.0,
        Some(Value::Number(n)) => n
            .as_f64()
            .ok_or_else(|| ApiError(400, "请求体不是合法 JSON".to_owned()))?,
        _ => return err(400, "请求体不是合法 JSON"),
    };
    let raw_models: Vec<Value> = match obj.get("models") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(arr)) => arr.clone(),
        _ => return err(400, "请求体不是合法 JSON"),
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in raw_models {
        let Some(item) = raw.as_object() else {
            return err(400, "请求体不是合法 JSON");
        };
        let id_raw = match item.get("id") {
            None | Some(Value::Null) => "",
            Some(Value::String(s)) => s.as_str(),
            _ => return err(400, "请求体不是合法 JSON"),
        };
        let note = match item.get("note") {
            None | Some(Value::Null) => "",
            Some(Value::String(s)) => s.as_str(),
            _ => return err(400, "请求体不是合法 JSON"),
        };
        let kind_raw = match item.get("type") {
            None | Some(Value::Null) => "",
            Some(Value::String(s)) => s.as_str(),
            _ => return err(400, "请求体不是合法 JSON"),
        };
        let strategy_raw = match item.get("strategy") {
            None | Some(Value::Null) => "",
            Some(Value::String(s)) => s.as_str(),
            _ => return err(400, "请求体不是合法 JSON"),
        };
        let pricing = match item.get("pricing") {
            None | Some(Value::Null) => Value::Null,
            Some(Value::Object(p)) => {
                let read_num = |key: &str| -> ApiResult<f64> {
                    match p.get(key) {
                        None | Some(Value::Null) => Ok(0.0),
                        Some(Value::Number(n)) => n
                            .as_f64()
                            .ok_or_else(|| ApiError(400, "请求体不是合法 JSON".to_owned())),
                        _ => Err(ApiError(400, "请求体不是合法 JSON".to_owned())),
                    }
                };
                let input = read_num("input")?;
                let output = read_num("output")?;
                let cache = read_num("cache")?;
                let per_call = read_num("per_call")?;
                let mut po = Map::new();
                po.insert("input".to_owned(), json!(input));
                po.insert("output".to_owned(), json!(output));
                if cache != 0.0 {
                    po.insert("cache".to_owned(), json!(cache));
                }
                if per_call != 0.0 {
                    po.insert("per_call".to_owned(), json!(per_call));
                }
                Value::Object(po)
            }
            _ => return err(400, "请求体不是合法 JSON"),
        };
        let raw_channels: Vec<Value> = match item.get("channels") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(arr)) => arr.clone(),
            _ => return err(400, "请求体不是合法 JSON"),
        };
        let id = id_raw.trim();
        if id.is_empty() {
            return err(400, "存在未填名称的模型");
        }
        if !seen.insert(id.to_ascii_lowercase()) {
            return err(400, format!("模型 {id:?} 重复"));
        }
        if raw_channels.is_empty() {
            return err(400, format!("模型 {id:?} 至少需要一个渠道"));
        }
        let mut channels = Vec::new();
        for raw_ch in raw_channels {
            let Some(ch) = raw_ch.as_object() else {
                return err(400, "请求体不是合法 JSON");
            };
            let provider_raw = match ch.get("provider") {
                None | Some(Value::Null) => "",
                Some(Value::String(s)) => s.as_str(),
                _ => return err(400, "请求体不是合法 JSON"),
            };
            let model_raw = match ch.get("model") {
                None | Some(Value::Null) => "",
                Some(Value::String(s)) => s.as_str(),
                _ => return err(400, "请求体不是合法 JSON"),
            };
            let ch_note = match ch.get("note") {
                None | Some(Value::Null) => "",
                Some(Value::String(s)) => s.as_str(),
                _ => return err(400, "请求体不是合法 JSON"),
            };
            let accounts: Vec<String> = match ch.get("accounts") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(arr)) => {
                    let mut vals = Vec::new();
                    for a in arr {
                        match a {
                            Value::String(s) => vals.push(s.clone()),
                            _ => return err(400, "请求体不是合法 JSON"),
                        }
                    }
                    vals
                }
                _ => return err(400, "请求体不是合法 JSON"),
            };
            let provider = provider_raw.trim();
            let model = model_raw.trim();
            if provider.is_empty() || model.is_empty() {
                return err(400, format!("模型 {id:?} 存在未选平台/模型的渠道"));
            }
            let mut deduped = Vec::new();
            let mut seen_accounts = HashSet::new();
            for a in accounts {
                let a = a.trim();
                if !a.is_empty() && seen_accounts.insert(a.to_owned()) {
                    deduped.push(a.to_owned());
                }
            }
            let mut ch_obj = Map::new();
            ch_obj.insert("provider".to_owned(), json!(provider));
            ch_obj.insert("model".to_owned(), json!(model));
            if !ch_note.trim().is_empty() {
                ch_obj.insert("note".to_owned(), json!(ch_note));
            }
            if !deduped.is_empty() {
                ch_obj.insert("accounts".to_owned(), json!(deduped));
            }
            channels.push(Value::Object(ch_obj));
        }
        let lower_kind = kind_raw.trim().to_ascii_lowercase();
        let kind = if lower_kind == "image" || lower_kind == "video" {
            lower_kind
        } else {
            String::new()
        };
        let strategy = if strategy_raw.trim().eq_ignore_ascii_case("round_robin") {
            "round_robin".to_owned()
        } else {
            "priority".to_owned()
        };
        out.push(NormalizedModel {
            id: id.to_owned(),
            note: note.to_owned(),
            kind,
            strategy,
            pricing,
            channels: Value::Array(channels),
        });
    }
    out.sort_by(|a, b| a.id.to_ascii_lowercase().cmp(&b.id.to_ascii_lowercase()));
    Ok((out, usd_cny))
}

async fn publish_post(s: &Shared, value: Value) -> ApiResult<Response> {
    let (models, usd_cny) = parse_published(&value)?;
    let mut tx = s.db.begin().await?;
    sqlx::query("DELETE FROM published_models")
        .execute(&mut *tx)
        .await?;
    for m in &models {
        sqlx::query(
            "INSERT INTO published_models(id,note,type,strategy,pricing,channels,updated_at)
             VALUES($1,$2,$3,$4,$5,$6,now())",
        )
        .bind(&m.id)
        .bind(&m.note)
        .bind(&m.kind)
        .bind(&m.strategy)
        .bind(if m.pricing.is_null() {
            json!({})
        } else {
            m.pricing.clone()
        })
        .bind(&m.channels)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query(
        "INSERT INTO settings(key,value,updated_at) VALUES('pub_usd_cny',$1,now())
         ON CONFLICT(key) DO UPDATE SET value=EXCLUDED.value, updated_at=now()",
    )
    .bind(json!(usd_cny))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    s.config.write().await.published_usd_cny = if usd_cny > 0.0 { usd_cny } else { 0.0 };
    s.notify();
    ok(json!({"ok": true, "count": models.len()}))
}
