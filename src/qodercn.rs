// Qoder CN is a local transport. The database marker is never a network URL.
use super::{Error, Result, test_mode};
use axum::http::Response;
use serde_json::{Value, json};
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdout, Command},
    sync::{Semaphore, SemaphorePermit},
    time::timeout,
};

mod identity;
mod login;
use super::Shared;
pub use identity::{backfill, sync_id, usage};
pub(crate) async fn lookup(key: &str) -> Result<(Option<String>, Option<String>)> {
    identity::lookup(key).await
}
pub use login::Login;
use sqlx::{Row, postgres::PgRow};
pub const BASE: &str = "qodercn://cn";
const CLI_PATH: &str = "adapters/qodercn/node_modules/@qodercn-ai/qoderclicn/bundle/qoderclicn.js";
pub fn installed() -> bool {
    std::path::Path::new(CLI_PATH).is_file() && std::path::Path::new(".tools/qoder-node").is_file()
}
pub const CLI_LIMIT: usize = 4;
static SLOTS: Semaphore = Semaphore::const_new(CLI_LIMIT);
pub fn free_slots() -> usize {
    SLOTS.available_permits()
}
const LIMIT: u64 = 4 * 1024 * 1024;
const FAILED: Error = Error(502, "Qoder CN 调用失败，请检查登录授权、模型和网络");
const TIMEOUT: Error = Error(504, "Qoder CN 等待超时");

pub fn pat(raw: &str) -> Result<String> {
    let bad = || Error(400, "请输入 Qoder 国内版 PAT（16–512 个字符）");
    let parsed: Value;
    let token = if raw.starts_with('{') {
        parsed = serde_json::from_str(raw).map_err(|_| bad())?;
        if parsed
            .get("region")
            .is_some_and(|v| !v.as_str().is_some_and(|s| s.eq_ignore_ascii_case("cn")))
        {
            return Err(bad());
        }
        parsed["api_key"]
            .as_str()
            .filter(|v| !v.is_empty())
            .or_else(|| parsed["pat"].as_str())
            .ok_or_else(bad)?
    } else if raw.get(..3).is_some_and(|v| v.eq_ignore_ascii_case("cn:")) {
        &raw[3..]
    } else {
        raw
    };
    let token = token.trim();
    if !(16..=512).contains(&token.len())
        || token.contains(':')
        || !token.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(bad());
    }
    Ok(token.into())
}

// Older --list-models directories contained display names. Only translate
// unambiguous names from the selected account; never change the public alias.
async fn resolve_model(s: &Shared, row: &PgRow, raw: &str) -> Result<(String, Option<i64>)> {
    let id: Option<String> = sqlx::query_scalar(
        "SELECT CASE WHEN bool_or(m->>'id'=$2) THEN $2
          WHEN count(*)=1 THEN min(m->>'id') END
         FROM model_catalogs c CROSS JOIN LATERAL jsonb_array_elements(c.models) m
         WHERE c.account=$1 AND (m->>'id'=$2 OR m->>'name'=$2)",
    )
    .bind(row.get::<i32, _>("id"))
    .bind(raw)
    .fetch_one(&s.db)
    .await?;
    let model = id.unwrap_or_else(|| raw.to_owned());
    let context: Option<i64> = sqlx::query_scalar::<_, Option<i64>>(
        "SELECT (m->>'context')::bigint FROM model_catalogs c
         CROSS JOIN LATERAL jsonb_array_elements(c.models) m
         WHERE c.account=$1 AND m->>'id'=$2 LIMIT 1",
    )
    .bind(row.get::<i32, _>("id"))
    .bind(&model)
    .fetch_optional(&s.db)
    .await?
    .flatten();
    Ok((model, context))
}

pub const QUOTA_MESSAGE: &str =
    "Qoder CN 账号额度已达上限（112），请检查套餐用量或切换有额度的账号";
fn quota_exceeded(v: &Value) -> bool {
    let code = &v["error_code"];
    (v["is_error"] == true
        || v["type"] == "error"
        || v["type"] == "error_notification"
        || v["error"].is_string())
        && (code == "112" || code == 112)
}

// CLI errors may echo user data. Return only fixed diagnostic categories.
fn diagnostic(text: &str) -> Option<Error> {
    let text = text.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| text.contains(w));
    if has(&[
        "invalid model",
        "model_not_found",
        "unknown model",
        "model not found",
        "unsupported model",
    ]) {
        Some(Error(
            502,
            "Qoder CN 不识别该模型，请刷新目录并检查上游模型 ID",
        ))
    } else if has(&[
        "not logged in",
        "authentication_failed",
        "unauthorized",
        "login required",
        "token expired",
        "invalid token",
    ]) {
        Some(Error(502, "Qoder CN 登录失效，请在账号池重新授权"))
    } else if has(&[
        "insufficient credits",
        "insufficient_quota",
        "quota exceeded",
        "quota_exceeded",
        "out of credits",
        "余额不足",
        "额度不足",
    ]) {
        Some(Error(502, "Qoder CN 账号额度不足，请检查账户用量"))
    } else if has(&["rate limit", "too many requests", "rate_limit"]) {
        Some(Error(502, "Qoder CN 请求受限，请稍后重试"))
    } else if has(&[
        "permission denied",
        "forbidden",
        "access denied",
        "not authorized",
    ]) {
        Some(Error(502, "Qoder CN 拒绝访问，请检查模型权限"))
    } else if has(&[
        "econn",
        "enotfound",
        "timed out",
        "etimedout",
        "fetch failed",
        "network error",
        "certificate",
        "socket hang up",
    ]) {
        Some(Error(502, "Qoder CN 网络连接异常，请检查网络或代理配置"))
    } else if has(&[
        "invalid option",
        "unknown option",
        "invalid argument",
        "requires --",
        "invalid value",
    ]) {
        Some(Error(502, "Qoder CN CLI 参数不兼容，请检查适配器版本"))
    } else {
        None
    }
}

struct Run {
    child: Child,
    diagnostic: Option<tokio::task::JoinHandle<Option<Error>>>,
    reader: BufReader<tokio::io::Take<ChildStdout>>,
    home: tempfile::TempDir,
    refresh: Option<login::Refresh>,
    _slot: SemaphorePermit<'static>,
}
impl Run {
    fn start(key: &str, args: &[&str]) -> Result<Self> {
        let slot = SLOTS
            .try_acquire()
            .map_err(|_| Error(503, "Qoder CN 并发已满"))?;
        let missing = Error(503, "请先安装 Qoder CN 适配器");
        let root = std::env::current_dir().map_err(|_| FAILED)?;
        let script = root.join(if test_mode() {
            "tests/qoder-fixture.cjs"
        } else {
            CLI_PATH
        });
        if !script.is_file() {
            return Err(missing);
        }
        let home = tempfile::tempdir().map_err(|_| FAILED)?;
        let oauth = login::restore(home.path(), key)?;
        let mut command = Command::new(root.join(".tools/qoder-node"));
        command
            .arg(script)
            .args(args)
            .current_dir(home.path())
            .env_clear()
            .env("HOME", home.path())
            .env("TMPDIR", home.path())
            .env("PATH", "/usr/bin:/bin")
            .env("CI", "1")
            .env("BROWSER", "/usr/bin/false");
        if !oauth && !key.is_empty() && !args.contains(&"--sdk") {
            command.env("QODERCN_PERSONAL_ACCESS_TOKEN", key);
        }
        let chat = args.contains(&"-p");
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(if chat { Stdio::piped() } else { Stdio::null() })
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| missing)?;
        let diagnostic = child.stderr.take().map(|mut stderr| {
            tokio::spawn(async move {
                let mut bytes = vec![];
                (&mut stderr)
                    .take(32768)
                    .read_to_end(&mut bytes)
                    .await
                    .ok()?;
                let result = diagnostic(&String::from_utf8_lossy(&bytes));
                let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
                result
            })
        });
        let reader = BufReader::new(child.stdout.take().ok_or(FAILED)?.take(LIMIT + 1));
        Ok(Self {
            child,
            diagnostic,
            reader,
            home,
            refresh: None,
            _slot: slot,
        })
    }
    fn account(s: &Shared, row: &PgRow, key: &str, args: &[&str]) -> Result<Self> {
        let mut run = Self::start(key, args)?;
        run.refresh = login::Refresh::new(s, row, key);
        Ok(run)
    }
    async fn persist(&self) -> Result<()> {
        if let Some(refresh) = &self.refresh {
            refresh.save(self.home.path()).await?
        }
        Ok(())
    }
    async fn line(&mut self) -> Result<Option<String>> {
        let mut line = String::new();
        let n = self.reader.read_line(&mut line).await.map_err(|_| FAILED)?;
        if self.reader.get_ref().limit() == 0 {
            return Err(Error(502, "Qoder CN 输出超过 4 MiB 限制"));
        }
        if n == 0 {
            let status = self.child.wait().await.map_err(|_| FAILED)?;
            if let Some(task) = self.diagnostic.take() {
                let hint = task.await.ok().flatten();
                if !status.success() {
                    return Err(hint.unwrap_or(Error(502, "Qoder CN CLI 异常退出，未返回完整结果")));
                }
            } else if !status.success() {
                return Err(FAILED);
            }
            return Ok(None);
        }
        Ok(Some(line.trim().into()))
    }
}
fn model_ok(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && !id.starts_with('-') && !id.chars().any(char::is_control)
}
pub async fn models(s: &Shared, row: &PgRow, key: &str) -> Result<Value> {
    timeout(Duration::from_secs(20), async {
        if let Ok(data) = identity::catalog(key).await {
            return Ok(data);
        }
        // Older clients only expose the text catalog.
        let mut run = Run::account(s, row, key, &["--list-models"])?;
        drop(run.child.stdin.take());
        if run.line().await?.as_deref() != Some("MODEL") {
            return Err(FAILED);
        }
        let mut models = vec![];
        while let Some(id) = run.line().await? {
            if model_ok(&id) && models.len() < 1000 {
                models.push(id)
            }
        }
        run.persist().await?;
        if models.is_empty() {
            return Err(FAILED);
        }
        Ok(json!({"models":models}))
    })
    .await
    .map_err(|_| TIMEOUT)?
}

fn text_content(v: Option<&Value>) -> Option<String> {
    fn part(v: &Value) -> Option<String> {
        match v {
            Value::String(s) => Some(s.clone()),
            Value::Object(o) => {
                let kind = o.get("type").and_then(Value::as_str);
                matches!(kind, Some("text" | "input_text" | "output_text"))
                    .then(|| o.get("text").and_then(Value::as_str).map(str::to_owned))
                    .flatten()
            }
            Value::Array(parts) if !parts.is_empty() => parts
                .iter()
                .map(part)
                .collect::<Option<Vec<_>>>()
                .map(|parts| parts.join("\n")),
            _ => None,
        }
    }
    v.and_then(part)
}

fn prompt(v: &Value) -> Result<String> {
    let bad = || Error(400, "Qoder CN 仅支持纯文本对话");
    let messages = v["messages"]
        .as_array()
        .filter(|m| !m.is_empty())
        .ok_or_else(bad)?;
    let mut normalized = Vec::with_capacity(messages.len());
    for (i, m) in messages.iter().enumerate() {
        let obj = m.as_object().ok_or_else(bad)?;
        let role = obj
            .get("role")
            .and_then(Value::as_str)
            .filter(|r| matches!(*r, "system" | "developer" | "user" | "assistant"))
            .ok_or_else(bad)?;
        let content = text_content(obj.get("content")).ok_or_else(bad)?;
        if i + 1 == messages.len() && (role != "user" || content.trim().is_empty()) {
            return Err(Error(400, "Qoder CN 需要非空的最终 user 文本"));
        }
        normalized.push(json!({"role": role, "content": content}));
    }
    // Never start CLI input with a user-controlled slash command. Escape
    // file mentions while retaining the original value as JSON.
    let conversation = Value::Array(normalized)
        .to_string()
        .replace('@', r"\u0040");
    Ok(format!(
        "Respond to the final user request in this JSON conversation.\n{}",
        conversation
    ))
}

fn estimate_tokens(text: &str) -> u64 {
    let (mut cjk, mut other) = (0u64, 0u64);
    for c in text.chars() {
        if matches!(
            c as u32,
            0x3400..=0x4DBF
                | 0x4E00..=0x9FFF
                | 0xF900..=0xFAFF
                | 0x3040..=0x30FF
                | 0xAC00..=0xD7AF
        ) {
            cjk += 1;
        } else if !c.is_whitespace() {
            other += 1;
        }
    }
    cjk.saturating_add(other.div_ceil(4))
}

// Qoder CN CLI 1.2.1 reports zero token placeholders on successful calls.
// Recover input from the context ratio and estimate output from final text,
// while keeping both values explicitly marked as estimated.
fn result_usage(v: &Value, context: Option<i64>, prompt_tokens: u64) -> Value {
    let u = &v["usage"];
    let mut usage = json!({});
    let exact = match (u["input_tokens"].as_u64(), u["output_tokens"].as_u64()) {
        (Some(a), Some(b)) => a
            .checked_add(b)
            .filter(|total| *total > 0 && *total <= i64::MAX as u64)
            .map(|total| (a, b, total)),
        _ => None,
    };
    if let Some((a, b, total)) = exact {
        usage = json!({"prompt_tokens":a,"completion_tokens":b,"total_tokens":total});
        if let Some(n) = u["cache_read_input_tokens"].as_u64() {
            usage["prompt_tokens_details"] = json!({"cached_tokens":n});
        }
    } else if let Some(ratio) = u["context_usage_ratio"]
        .as_f64()
        .filter(|r| r.is_finite() && *r > 0.0 && *r <= 1.0)
    {
        let input = match context.filter(|c| *c > 0) {
            Some(c) => (ratio * c as f64).round().clamp(0.0, i64::MAX as f64) as u64,
            None => prompt_tokens,
        };
        let output = estimate_tokens(v["result"].as_str().unwrap_or(""));
        if let Some(total) = input
            .checked_add(output)
            .filter(|t| *t > 0 && *t <= i64::MAX as u64)
        {
            usage = json!({"prompt_tokens":input,"completion_tokens":output,
                "total_tokens":total,"estimated":true});
        }
    }
    for (key, field) in [("cost_usd", "total_cost_usd"), ("credits", "total_credits")] {
        if let Some(n) = v[field].as_f64().filter(|n| n.is_finite() && *n >= 0.0) {
            usage[key] = json!(n);
        }
    }
    if usage == json!({}) {
        Value::Null
    } else {
        usage
    }
}
#[test]
fn unknown_tokens_retain_independent_costs() {
    for usage in [
        Value::Null,
        json!({"input_tokens":0,"output_tokens":0}),
        json!({"input_tokens":3}),
    ] {
        let result = result_usage(&json!({"usage":usage,"total_credits":0.25}), None, 0);
        assert_eq!(result, json!({"credits":0.25}));
    }
    assert_eq!(
        result_usage(
            &json!({"usage":{"input_tokens":2,"output_tokens":0}}),
            None,
            0
        )["total_tokens"],
        2
    );
}
#[test]
fn zero_placeholder_tokens_use_context_ratio_estimate() {
    let v = json!({"usage":{"input_tokens":0,"output_tokens":0,
        "context_usage_ratio":0.01},"result":"你好","total_credits":0.1});
    let usage = result_usage(&v, Some(1000), 3);
    assert_eq!(
        usage,
        json!({"prompt_tokens":10,"completion_tokens":2,"total_tokens":12,
            "estimated":true,"credits":0.1})
    );
    let fallback = result_usage(&v, None, 3);
    assert_eq!(
        (fallback["prompt_tokens"].as_u64(), fallback["estimated"].as_bool()),
        (Some(3), Some(true))
    );
}

enum Event {
    Text(String),
    Done(Value),
}
struct Chat {
    run: Run,
    sent: bool,
    partial: bool,
    final_usage: Option<Value>,
    context: Option<i64>,
    prompt_tokens: u64,
}
impl Chat {
    async fn event(&mut self) -> Result<Event> {
        if let Some(usage) = self.final_usage.take() {
            return Ok(Event::Done(usage));
        }
        while let Some(line) = self.run.line().await? {
            if line.is_empty() {
                continue;
            }
            let v: Value = serde_json::from_str(&line).map_err(|_| {
                diagnostic(&line).unwrap_or(Error(502, "Qoder CN 返回了非 JSON 事件"))
            })?;
            // Qoder reports quota exhaustion as a nested HTTP 403. It must not
            // invalidate a working session or cause an automatic replay.
            if quota_exceeded(&v) {
                return Err(Error(429, QUOTA_MESSAGE));
            }
            if v["type"] == "assistant" && v["error"].is_string() {
                return Err(diagnostic(&line)
                    .unwrap_or(Error(502, "Qoder CN 返回模型错误，未生成对话结果")));
            }
            if v["is_error"] == true
                || v["type"] == "error"
                || (v["type"] == "result" && v["subtype"] != "success")
            {
                return Err(
                    match v["status"]
                        .as_u64()
                        .or_else(|| v["error"]["status"].as_u64())
                    {
                        Some(401 | 403) => Error(401, "授权异常"),
                        Some(429) => Error(429, "限流"),
                        _ => diagnostic(&line)
                            .unwrap_or(Error(502, "Qoder CN 推理失败，CLI 返回错误事件")),
                    },
                );
            }
            if v["type"] == "result" {
                self.run.persist().await?;
                let usage = result_usage(&v, self.context, self.prompt_tokens);
                if !self.sent {
                    let text = v["result"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .ok_or(Error(502, "Qoder CN 对话结束但没有文本内容"))?;
                    self.final_usage = Some(usage);
                    return Ok(Event::Text(text.to_owned()));
                }
                return Ok(Event::Done(usage));
            }
            let text = if v["type"] == "stream_event" && v["event"]["delta"]["type"] == "text_delta"
            {
                self.partial = true;
                v["event"]["delta"]["text"]
                    .as_str()
                    .ok_or(FAILED)?
                    .to_owned()
            } else if v["type"] == "assistant" && !self.partial {
                v["message"]["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|c| c["type"] == "text")
                    .filter_map(|c| c["text"].as_str())
                    .collect::<String>()
            } else {
                continue;
            };
            if !text.is_empty() {
                self.sent = true;
                return Ok(Event::Text(text));
            }
        }
        Err(Error(502, "Qoder CN 事件流缺少结束标记"))
    }
}
pub async fn send(
    s: &Shared,
    row: &PgRow,
    key: &str,
    v: &Value,
    stream: bool,
) -> Result<reqwest::Response> {
    let input = prompt(v)?;
    let model = v["model"]
        .as_str()
        .filter(|s| model_ok(s))
        .ok_or(Error(400, "无效的 Qoder CN 模型"))?;
    let (model, context) = resolve_model(s, row, model).await?;
    if !model_ok(&model) {
        return Err(Error(400, "无效的 Qoder CN 模型 ID"));
    }
    let mut args = vec![
        "-p",
        "--output-format",
        "stream-json",
        "--model",
        &model,
        "--tools",
        "",
        "--strict-mcp-config",
        "--no-session-persistence",
        "--max-model-request-retries",
        "0",
    ];
    let limit;
    if let Some(n) = v
        .get("max_completion_tokens")
        .filter(|x| !x.is_null())
        .or_else(|| v.get("max_tokens").filter(|x| !x.is_null()))
    {
        limit = n
            .as_u64()
            .filter(|n| *n > 0 && *n <= i32::MAX as u64)
            .ok_or(Error(400, "无效的输出上限"))?
            .to_string();
        args.extend(["--max-output-tokens", &limit]);
    }
    let mut run = Run::account(s, row, key, &args)?;
    let mut stdin = run.child.stdin.take().ok_or(FAILED)?;
    stdin
        .write_all(input.as_bytes())
        .await
        .map_err(|_| FAILED)?;
    drop(stdin);
    let mut chat = Chat {
        run,
        sent: false,
        partial: false,
        final_usage: None,
        context,
        prompt_tokens: estimate_tokens(&input),
    };
    let mut event = chat.event().await?;
    let id = format!("chatcmpl-{}", super::secret::token());
    let created = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    if !stream {
        let mut content = String::new();
        let usage = loop {
            match event {
                Event::Text(t) => content.push_str(&t),
                Event::Done(u) => break u,
            }
            event = chat.event().await?
        };
        let out = json!({"id":id,"created":created,"object":"chat.completion","usage":usage,"choices":[{"index":0,"message":{"role":"assistant","content":content},"finish_reason":"stop"}]});
        return Ok(Response::new(out.to_string()).into());
    }
    let body = async_stream::stream! {
        loop{
            let (delta,reason,usage)=match event{
                Event::Text(t)=>(json!({"content":t}),None,Value::Null),
                Event::Done(u)=>(json!({}),Some("stop"),u)
            };
            let out=json!({"id":id,"created":created,"object":"chat.completion.chunk","choices":[{"index":0,"delta":delta,"finish_reason":reason}],"usage":usage});
            yield Ok::<_,std::io::Error>(format!("data: {out}\n\n"));
            if reason.is_some(){yield Ok("data: [DONE]\n\n".into()); break}
            match chat.event().await {Ok(e)=>event=e,Err(_)=>break}
        }
    };
    Ok(Response::builder()
        .header("content-type", "text/event-stream")
        .body(reqwest::Body::wrap_stream(body))
        .map_err(|_| FAILED)?
        .into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domestic_credentials_only() {
        let key = "a".repeat(16);
        for raw in [
            key.clone(),
            format!("CN: {key}"),
            json!({"pat":key,"region":"cn"}).to_string(),
            json!({"api_key":key}).to_string(),
        ] {
            assert_eq!(pat(&raw).ok().as_ref(), Some(&key));
        }
        assert!(pat(&"a".repeat(512)).is_ok());
        for raw in [
            "a".repeat(513),
            "a".repeat(15),
            format!("intl:{key}"),
            format!("cn:global:{key}"),
            json!({"region":"global","pat":key}).to_string(),
            json!({"pat":123}).to_string(),
            format!("a\n{key}"),
        ] {
            assert!(pat(&raw).is_err());
        }
    }
    #[test]
    fn quota_requires_an_error_event() {
        assert!(quota_exceeded(
            &json!({"type":"result","is_error":true,"error_code":"112"})
        ));
        assert!(quota_exceeded(
            &json!({"type":"error","status":403,"error_code":112})
        ));
        assert!(!quota_exceeded(
            &json!({"type":"assistant","message":{"content":"112"},"error_code":112})
        ));
        assert!(!quota_exceeded(&json!({"type":"error","status":403})));
    }
    #[test]
    fn only_text_conversations() {
        let mut v = json!({"messages":[{"role":"user","content":"/help @file"}]});
        let input = prompt(&v).ok().unwrap();
        assert!(!input.starts_with('/') && !input.contains('@'));
        v["messages"][0]["content"] = json!([]);
        assert!(prompt(&v).is_err());
        assert!(prompt(&json!({"messages":[]})).is_err());
        assert!(prompt(&json!({"messages":[{"role":"user","content":"hi"}]})).is_ok());
        assert!(prompt(&json!({"messages":[{"role":"user","content":[{"type":"image_url","image_url":{"url":"x"}},{"type":"text","text":"hi"}]}]})).is_err());
        assert!(prompt(&json!({"messages":[{"role":"tool","content":"hi"}]})).is_err());
        assert!(prompt(&json!({"messages":[{"role":"assistant","content":"hi"}]})).is_err());
        assert!(!model_ok("--help"));
    }
    #[test]
    fn standard_request_fields_are_ignored() {
        let v = json!({
            "model": "auto",
            "stream": true,
            "stream_options": {"include_usage": true},
            "temperature": 0.2,
            "top_p": 1.0,
            "max_completion_tokens": 128,
            "user": "client",
            "response_format": {"type": "text"},
            "tools": [{"type":"function","function":{"name":"x","parameters":{}}}],
            "tool_choice": "auto",
            "messages": [
                {"role":"system","content":"be brief"},
                {"role":"assistant","content":"previous","name":"assistant"},
                {"role":"user","content":[{"type":"text","text":"hi"},{"type":"input_text","text":"there"}]}
            ]
        });
        let input = prompt(&v).unwrap();
        assert!(input.contains("be brief") && input.contains("hi\\nthere"));
        assert!(!input.contains("temperature") && !input.contains("parameters"));
    }
}
