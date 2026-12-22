// One short-lived process per operation. Never put account data in argv, env or logs.
use super::*;
use sqlx::{Row, postgres::PgRow};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdout, Command};
use tokio::sync::{Semaphore, SemaphorePermit};

pub const BASES: [&str; 8] = [
    "cpa://workbuddy",
    "cpa://workbuddy-intl",
    "cpa://qwen",
    "cpa://trae",
    "cpa://trae-legacy",
    "cpa://qoder-intl",
    "cpa://qwenwork",
    "cpa://doubao",
];
pub fn installed() -> bool {
    std::env::current_exe().is_ok_and(|path| path.with_file_name("mh-providers").is_file())
}
pub fn native(base: &str) -> bool {
    BASES.contains(&base)
}
const FAILED: Error = Error(502, "服务商未返回有效结果，请检查授权和网络");
static SLOTS: Semaphore = Semaphore::const_new(12);
pub struct Worker {
    child: Child,
    output: BufReader<ChildStdout>,
    _slot: SemaphorePermit<'static>,
    _home: tempfile::TempDir,
}
impl Worker {
    async fn start(base: &str, mut v: Value) -> Result<Self> {
        if !native(base) {
            return Err(Error(400, "未知供应商"));
        }
        let slot = SLOTS
            .try_acquire()
            .map_err(|_| Error(503, "服务商进程繁忙，请稍后重试"))?;
        v["id"] = json!(base.trim_start_matches("cpa://"));
        let home = tempfile::tempdir().map_err(|_| FAILED)?;
        let path = if test_mode() {
            std::fs::canonicalize("tests/mock-providers").map_err(|_| FAILED)?
        } else {
            std::env::current_exe()
                .map_err(|_| FAILED)?
                .with_file_name("mh-providers")
        };
        let mut command = Command::new(path);
        command
            .env_clear()
            .env("HOME", home.path())
            .env("TMPDIR", home.path())
            .current_dir(home.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        for key in [
            "QODER_SIGNATURE_SECRET",
            "CHINACPA_DOUBAO_CLIENT",
            "CHINACPA_BROWSER",
            "TRAE_DEBUG",
            "CHINACPA_QW_DUMP",
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "NO_PROXY",
            "http_proxy",
            "https_proxy",
            "no_proxy",
        ] {
            if let Ok(value) = std::env::var(key) {
                command.env(key, value);
            }
        }
        let mut child = command
            .spawn()
            .map_err(|_| Error(503, "服务商适配器未安装，请先构建 mh-providers"))?;
        child
            .stdin
            .take()
            .ok_or(FAILED)?
            .write_all(&serde_json::to_vec(&v).map_err(|_| FAILED)?)
            .await
            .map_err(|_| FAILED)?;
        let output = BufReader::new(child.stdout.take().ok_or(FAILED)?);
        Ok(Self {
            child,
            output,
            _slot: slot,
            _home: home,
        })
    }
    async fn frame(&mut self) -> Result<Value> {
        let mut line = Vec::new();
        (&mut self.output)
            .take(4194304)
            .read_until(b'\n', &mut line)
            .await
            .map_err(|_| FAILED)?;
        if line.last() != Some(&b'\n') {
            return Err(FAILED);
        }
        serde_json::from_slice(&line).map_err(|_| FAILED)
    }
    pub async fn finish(mut self) -> Result<String> {
        let v = self.frame().await?;
        if !v["account"].is_object() {
            return Err(FAILED);
        }
        Ok(v["account"].to_string())
    }
    async fn persist_account(s: &Shared, row: &PgRow, base: &str, account: &Value) -> Result<()> {
        let next = s
            .vault
            .seal(
                &format!("{base}|{}", row.get::<&str, _>("name")),
                &account.to_string(),
            )
            .ok_or(FAILED)?;
        sqlx::query("UPDATE accounts SET secret=$1 WHERE id=$2 AND secret=$3")
            .bind(next)
            .bind(row.get::<i32, _>("id"))
            .bind(row.get::<Vec<u8>, _>("secret"))
            .execute(&s.db)
            .await?;
        Ok(())
    }
    fn refresh_due(account: &Value) -> bool {
        let refresh = account["refresh_token"].as_str().unwrap_or("");
        if refresh.is_empty() {
            return false;
        }
        let expires = account["expires_at"].as_i64().unwrap_or(0);
        if expires <= 0 {
            return true;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        now + 1800 >= expires
    }
    async fn fresh_account(
        s: &Shared,
        row: &PgRow,
        base: &str,
        account: &Value,
    ) -> Option<Value> {
        if !Self::refresh_due(account)
            || (base == "cpa://qwen" && account["source"] == "web")
            || (base == "cpa://qoder-intl" && account["source"] != "oauth")
        {
            return None;
        }
        let id: i32 = row.get("id");
        let lock = {
            let mut map = s.refresh_locks.lock().unwrap();
            map.entry(id)
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
                .clone()
        };
        let _guard = lock.lock().await;
        let fresh = sqlx::query("SELECT * FROM accounts WHERE id=$1")
            .bind(id)
            .fetch_optional(&s.db)
            .await
            .ok()??;
        let name: String = fresh.try_get("name").ok()?;
        let secret: Vec<u8> = fresh.try_get("secret").ok()?;
        let plain = s.vault.open(&format!("{base}|{name}"), secret)?;
        let current: Value = serde_json::from_str(&plain).ok()?;
        if !Self::refresh_due(&current) {
            return Some(current);
        }
        let refreshed = tokio::time::timeout(Duration::from_secs(30), async {
            let mut worker = Worker::start(base, json!({"op":"refresh","account":current})).await.ok()?;
            let v = worker.frame().await.ok()?;
            let next = v["account"]
                .as_object()
                .or_else(|| v["refresh"].as_object())?;
            Some(Value::Object(next.clone()))
        })
        .await
        .ok()??;
        Self::persist_account(s, &fresh, base, &refreshed).await.ok()?;
        Some(refreshed)
    }
    async fn request_extra(
        s: &Shared,
        row: &PgRow,
        key: &str,
        op: &str,
        body: Option<&Value>,
        extra: Option<&Value>,
    ) -> Result<(Self, Value)> {
        let base = row.get::<&str, _>("base");
        let mut account: Value = serde_json::from_str(key).map_err(|_| FAILED)?;
        if let Some(current) = Self::fresh_account(s, row, base, &account).await {
            account = current;
        }
        let mut input = json!({"op":op,"account":account,"body":body});
        if let Some(Value::Object(extra)) = extra {
            for (k, v) in extra {
                input[k] = v.clone();
            }
        }
        let mut worker = Self::start(base, input).await?;
        let mut v = worker.frame().await?;
        let mut refreshed = false;
        if v["refresh"].is_object() {
            Self::persist_account(s, row, base, &v["refresh"]).await?;
            refreshed = true;
            v = worker.frame().await?;
        }
        if !refreshed && v["account"].is_object() {
            Self::persist_account(s, row, base, &v["account"]).await?;
        }
        Ok((worker, v))
    }
    async fn request(
        s: &Shared,
        row: &PgRow,
        key: &str,
        op: &str,
        body: Option<&Value>,
    ) -> Result<(Self, Value)> {
        Self::request_extra(s, row, key, op, body, None).await
    }
}
pub async fn import(base: &str, token: &str) -> Result<String> {
    if !native(base)
        || token.is_empty()
        || token.len() > 8192
        || !token
            .bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b'@' | b'{' | b';'))
    {
        return Err(Error(400, "请填写有效的上游凭据，或使用浏览器授权"));
    }
    tokio::time::timeout(Duration::from_secs(30), async {
        Worker::start(base, json!({"op":"import","token":token}))
            .await?
            .finish()
            .await
    })
    .await
    .map_err(|_| FAILED)?
}
/// Relaxed credential import used by the panel API. Keeps the legacy strict
/// `import` used by the admin console unchanged while accepting cookie/JSON
/// credentials that Go's ImportCredential handled.
pub async fn import_detailed(
    base: &str,
    credential: &str,
) -> std::result::Result<Value, (u16, String, bool)> {
    if !native(base) {
        return Err((400, "未知平台".to_owned(), false));
    }
    let token = credential.trim();
    if token.is_empty() || token.len() > 8192 || token.chars().any(|c| c.is_control() && !c.is_whitespace()) {
        return Err((400, "请填写有效的上游凭据，或使用浏览器授权".to_owned(), false));
    }
    tokio::time::timeout(Duration::from_secs(30), async {
        let mut worker = Worker::start(base, json!({"op":"import","token":token}))
            .await
            .map_err(|e| (e.0, e.1.to_owned(), false))?;
        let v = worker.frame().await.map_err(|_| {
            (
                400u16,
                "上游凭据导入失败，请检查凭据格式".to_owned(),
                false,
            )
        })?;
        if v.get("status").and_then(Value::as_u64).is_some_and(|s| s >= 400) {
            return Err(detailed_error(&v));
        }
        if !v["account"].is_object() {
            return Err((400, "上游未返回账号信息".to_owned(), false));
        }
        Ok(v["account"].clone())
    })
    .await
    .map_err(|_| (504u16, "等待上游超时".to_owned(), false))?
}
pub async fn login(base: &str) -> Result<(Worker, String)> {
    login_mode(base, None).await
}
pub async fn login_detailed(
    base: &str,
    mode: Option<&str>,
) -> std::result::Result<(Worker, String, String), (u16, String, bool)> {
    if base == "cpa://qwen" {
        return Err((400, "Qwen 请使用令牌接入".to_owned(), false));
    }
    let mut input = json!({"op":"login"});
    if let Some(mode) = mode.filter(|m| matches!(*m, "doubao" | "legacy")) {
        input["mode"] = json!(mode);
    }
    let mut worker = Worker::start(base, input)
        .await
        .map_err(|e| (e.0, e.1.to_owned(), false))?;
    let result = tokio::time::timeout(Duration::from_secs(35), worker.frame())
        .await
        .map_err(|_| (504u16, "生成登录链接超时".to_owned(), false))?
        .map_err(|_| (502u16, "服务商未返回有效结果".to_owned(), false))?;
    if result.get("status").and_then(Value::as_u64).is_some_and(|s| s >= 400) {
        return Err(detailed_error(&result));
    }
    let url = reqwest::Url::parse(result["url"].as_str().ok_or((
        502u16,
        "服务商未返回登录链接".to_owned(),
        false,
    ))?)
    .map_err(|_| (502u16, "服务商未返回有效登录链接".to_owned(), false))?;
    if !(url.scheme() == "https"
        || base == "cpa://doubao" && url.scheme() == "http" && url.host_str() == Some("127.0.0.1"))
    {
        return Err((502u16, "服务商返回的登录链接无效".to_owned(), false));
    }
    let user_code = result["user_code"]
        .as_str()
        .or_else(|| result["userCode"].as_str())
        .unwrap_or("")
        .to_owned();
    Ok((worker, url.into(), user_code))
}
pub async fn login_mode(base: &str, mode: Option<&str>) -> Result<(Worker, String)> {
    login_detailed(base, mode)
        .await
        .map(|(w, url, _)| (w, url))
        .map_err(|(status, _message, _)| match status {
            400 => Error(400, "Qwen 请使用令牌接入"),
            504 => Error(504, "生成登录链接超时"),
            _ => Error(502, "服务商未返回有效结果，请检查授权和网络"),
        })
}
fn detailed_error(v: &Value) -> (u16, String, bool) {
    let att = provider_error(v);
    let message = v["error"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| att.message.to_owned());
    (att.status, message, att.retryable)
}
pub async fn op_detailed(
    s: &Shared,
    row: &PgRow,
    key: &str,
    op: &str,
    timeout_secs: u64,
    extra: Option<&Value>,
) -> std::result::Result<Value, (u16, String, bool)> {
    let (_, v) = tokio::time::timeout(
        Duration::from_secs(timeout_secs),
        Worker::request_extra(s, row, key, op, None, extra),
    )
    .await
    .map_err(|_| (504u16, "等待上游超时".to_owned(), false))?
    .map_err(|e| (e.0, e.1.to_owned(), false))?;
    if v.get("status").and_then(Value::as_u64).is_some_and(|s| s >= 400) {
        return Err(detailed_error(&v));
    }
    Ok(v)
}
pub async fn call_detailed(
    s: &Shared,
    row: &PgRow,
    key: &str,
    op: &str,
    body: &Value,
    timeout_secs: u64,
    extra: Option<&Value>,
) -> std::result::Result<Value, (u16, String, bool)> {
    let (_, v) = tokio::time::timeout(
        Duration::from_secs(timeout_secs),
        Worker::request_extra(s, row, key, op, Some(body), extra),
    )
    .await
    .map_err(|_| (504u16, "等待上游超时".to_owned(), false))?
    .map_err(|e| (e.0, e.1.to_owned(), false))?;
    if v.get("status").and_then(Value::as_u64).is_some_and(|s| s >= 400) {
        return Err(detailed_error(&v));
    }
    Ok(v)
}
pub async fn models(s: &Shared, row: &PgRow, key: &str) -> Result<Value> {
    let (_, v) = tokio::time::timeout(
        Duration::from_secs(35),
        Worker::request(s, row, key, "models", None),
    )
    .await
    .map_err(|_| FAILED)??;
    Ok(v)
}
fn risk_gate(text: &str) -> bool {
    text.contains("11128") || text.to_ascii_lowercase().contains("illegal api invocation")
}
fn provider_error(header: &Value) -> AttemptError {
    let status = header["status"].as_u64().unwrap_or(502) as u16;
    let retryable = header["retryable"] == true
        || header["code"].as_str() == Some("11128")
        || header["error"].as_str().is_some_and(risk_gate);
    let message = if retryable {
        "上游风控拦截，退避重试后仍失败"
    } else {
        match status {
            403 | 401 => "服务商授权已失效，请轮换凭据",
            429 => "服务商限流或额度不足",
            400 | 404 | 422 => "服务商拒绝请求",
            503 => "上游服务暂不可用",
            504 => "等待上游超时",
            _ => "服务商未返回有效结果，请检查授权和网络",
        }
    };
    AttemptError {
        status,
        message,
        retryable,
    }
}
pub async fn send(
    s: &Shared,
    row: &PgRow,
    key: &str,
    v: &Value,
    stream: bool,
    extra: Option<&Value>,
) -> std::result::Result<reqwest::Response, AttemptError> {
    let (worker, header) = Worker::request_extra(s, row, key, "chat", Some(v), extra)
        .await
        .map_err(AttemptError::from)?;
    match header["status"].as_u64() {
        Some(200) => {}
        _ => return Err(provider_error(&header)),
    }
    let body = async_stream::stream! {
        // Retain the permit and private working directory until the stream ends.
        let mut worker = worker;
        let mut buf = [0u8; 16384];
        loop {
            match worker.output.read(&mut buf).await {
                Ok(0) => break,
                Ok(n) => yield Ok(axum::body::Bytes::copy_from_slice(&buf[..n])),
                Err(e) => { yield Err(e); return }
            }
        }
        if !worker.child.wait().await.is_ok_and(|s| s.success()) {
            yield Err(std::io::Error::other("服务商响应中断"));
        }
    };
    Ok(axum::http::Response::builder()
        .header(
            "content-type",
            if stream {
                "text/event-stream"
            } else {
                "application/json"
            },
        )
        .body(reqwest::Body::wrap_stream(body))
        .unwrap()
        .into())
}
pub async fn image(
    s: &Shared,
    row: &PgRow,
    key: &str,
    v: &Value,
    extra: Option<&Value>,
) -> std::result::Result<Value, AttemptError> {
    let (_, header) = tokio::time::timeout(
        Duration::from_secs(600),
        Worker::request_extra(s, row, key, "image", Some(v), extra),
    )
    .await
    .map_err(|_| AttemptError {
        status: 504,
        message: "等待上游超时",
        retryable: false,
    })?
    .map_err(AttemptError::from)?;
    match header["status"].as_u64() {
        Some(200) => Ok(header),
        _ => Err(provider_error(&header)),
    }
}
