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
        let mut child = Command::new(path)
            .env_clear()
            .env("HOME", home.path())
            .env("TMPDIR", home.path())
            .current_dir(home.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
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
    async fn request(
        s: &Shared,
        row: &PgRow,
        key: &str,
        body: Option<&Value>,
    ) -> Result<(Self, Value)> {
        let base = row.get::<&str, _>("base");
        let account: Value = serde_json::from_str(key).map_err(|_| FAILED)?;
        let mut worker = Self::start(
            base,
            json!({"op":if body.is_some(){"chat"}else{"models"},"account":account,"body":body}),
        )
        .await?;
        let mut v = worker.frame().await?;
        if v["refresh"].is_object() {
            let next = s
                .vault
                .seal(
                    &format!("{base}|{}", row.get::<&str, _>("name")),
                    &v["refresh"].to_string(),
                )
                .ok_or(FAILED)?;
            sqlx::query("UPDATE accounts SET secret=$1 WHERE id=$2 AND secret=$3")
                .bind(next)
                .bind(row.get::<i32, _>("id"))
                .bind(row.get::<Vec<u8>, _>("secret"))
                .execute(&s.db)
                .await?;
            v = worker.frame().await?;
        }
        Ok((worker, v))
    }
}
pub async fn import(base: &str, token: &str) -> Result<String> {
    if !matches!(base, "cpa://qwen" | "cpa://qoder-intl")
        || token.is_empty()
        || (base == "cpa://qoder-intl" && (token.starts_with("cn:") || token == "global:"))
        || token.len() > 8192
        || !token
            .bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b'@' | b'{' | b';'))
    {
        return Err(Error(
            400,
            "请使用浏览器授权，或为通义、Qoder 国际版填写有效令牌",
        ));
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
pub async fn login(base: &str) -> Result<(Worker, String)> {
    if base == "cpa://qwen" {
        return Err(Error(400, "Qwen 请使用令牌接入"));
    }
    let mut worker = Worker::start(base, json!({"op":"login"})).await?;
    let result = tokio::time::timeout(Duration::from_secs(35), worker.frame())
        .await
        .map_err(|_| FAILED)??;
    let url = reqwest::Url::parse(result["url"].as_str().ok_or(FAILED)?).map_err(|_| FAILED)?;
    if !(url.scheme() == "https"
        || base == "cpa://doubao" && url.scheme() == "http" && url.host_str() == Some("127.0.0.1"))
    {
        return Err(FAILED);
    }
    Ok((worker, url.into()))
}
pub async fn models(s: &Shared, row: &PgRow, key: &str) -> Result<Value> {
    let (_, v) = tokio::time::timeout(Duration::from_secs(35), Worker::request(s, row, key, None))
        .await
        .map_err(|_| FAILED)??;
    Ok(v)
}
pub async fn send(
    s: &Shared,
    row: &PgRow,
    key: &str,
    v: &Value,
    stream: bool,
) -> Result<reqwest::Response> {
    let (worker, header) = Worker::request(s, row, key, Some(v)).await?;
    match header["status"].as_u64() {
        Some(200) => {}
        Some(403) => return Err(Error(403, "服务商授权已失效，请轮换凭据")),
        Some(429) => return Err(Error(429, "服务商限流或额度不足")),
        _ => return Err(FAILED),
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
