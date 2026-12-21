// The official CN CLI owns PKCE, polling and refresh. Only its two opaque
// authentication files cross process boundaries, never a user's CLI profile.
use super::{BASE, FAILED, Run};
use crate::{Error, Result, Shared};
use sqlx::{Row, postgres::PgRow};
use std::{fs, io::Write, os::unix::fs::OpenOptionsExt, path::Path, time::Duration};
use tokio::time::timeout;

const PREFIX: &str = "oauth-cn:";
pub(super) fn is_session(key: &str) -> bool {
    key.starts_with(PREFIX)
}
const FILES: [&str; 2] = ["machine_id", "user"];
const MAX_FILE: u64 = 256 * 1024;
const LOGIN_ERROR: Error = Error(502, "Qoder CN 授权未完成，请重新登录");
static LOGIN_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

fn snapshot(home: &Path) -> Result<String> {
    let mut result = String::from(PREFIX);
    for name in FILES {
        let path = home.join(".qoder-cn/.auth").join(name);
        let meta = fs::symlink_metadata(&path).map_err(|_| LOGIN_ERROR)?;
        if !meta.is_file() || !(1..=MAX_FILE).contains(&meta.len()) {
            return Err(LOGIN_ERROR);
        }
        if name == "user" {
            result.push(':')
        }
        result.push_str(&hex::encode(fs::read(path).map_err(|_| LOGIN_ERROR)?));
    }
    Ok(result)
}

pub(super) fn restore(home: &Path, key: &str) -> Result<bool> {
    let Some(data) = key.strip_prefix(PREFIX) else {
        return Ok(false);
    };
    let (machine, user) = data.split_once(':').ok_or(FAILED)?;
    let dir = home.join(".qoder-cn/.auth");
    fs::create_dir_all(&dir).map_err(|_| FAILED)?;
    for (name, raw) in FILES.into_iter().zip([machine, user]) {
        let bytes = hex::decode(raw).map_err(|_| FAILED)?;
        fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(dir.join(name))
            .and_then(|mut f| f.write_all(&bytes))
            .map_err(|_| FAILED)?;
    }
    Ok(true)
}

pub(super) struct Refresh {
    state: Shared,
    account: i32,
    aad: String,
    previous: Vec<u8>,
    original: String,
}
impl Refresh {
    pub(super) fn new(s: &Shared, row: &PgRow, key: &str) -> Option<Self> {
        is_session(key).then(|| Self {
            state: s.clone(),
            account: row.get("id"),
            aad: format!("{BASE}|{}", row.get::<&str, _>("name")),
            previous: row.get("secret"),
            original: key.to_owned(),
        })
    }
    pub(super) async fn save(&self, home: &Path) -> Result<()> {
        let updated = snapshot(home)?;
        if updated != self.original {
            let sealed = self.state.vault.seal(&self.aad, &updated).ok_or(FAILED)?;
            // A concurrent manual credential rotation must win.
            sqlx::query("UPDATE accounts SET secret=$1 WHERE id=$3 AND secret=$2")
                .bind(sealed)
                .bind(&self.previous)
                .bind(self.account)
                .execute(&self.state.db)
                .await?;
        }
        Ok(())
    }
}

fn valid_link(line: &str) -> bool {
    reqwest::Url::parse(line).is_ok_and(|url| {
        url.origin().ascii_serialization() == "https://qoder.cn"
            && url.username().is_empty()
            && url.password().is_none()
            && url.path() == "/device/selectAccounts"
            && url.fragment().is_none()
            && ["nonce", "challenge", "client_id"]
                .iter()
                .all(|param| url.query_pairs().any(|(k, v)| k == *param && !v.is_empty()))
            && url
                .query_pairs()
                .any(|(k, v)| k == "challenge_method" && v == "S256")
    })
}

pub struct Login {
    run: Run,
    _slot: tokio::sync::SemaphorePermit<'static>,
}
impl Login {
    pub async fn start() -> Result<(Self, String)> {
        let slot = LOGIN_SLOTS
            .try_acquire()
            .map_err(|_| Error(429, "已有登录在进行，请稍后重试"))?;
        let mut run = Run::start("", &["login"])?;
        drop(run.child.stdin.take());
        let link = timeout(Duration::from_secs(15), async {
            while let Some(line) = run.line().await? {
                if valid_link(&line) {
                    return Ok(line);
                }
            }
            Err(LOGIN_ERROR)
        })
        .await
        .map_err(|_| Error(504, "生成登录链接超时"))??;
        Ok((Self { run, _slot: slot }, link))
    }
    pub async fn finish(mut self) -> Result<String> {
        while self.run.line().await.map_err(|_| LOGIN_ERROR)?.is_some() {}
        snapshot(self.run.home.path())
    }
}

#[test]
fn only_cn_device_links() {
    let url = "https://qoder.cn/device/selectAccounts?nonce=x&challenge=y&client_id=z&challenge_method=S256";
    assert!(valid_link(url));
    assert!(!valid_link(
        &url.replace("qoder.cn", "qoder.cn.example.org")
    ));
    assert!(!valid_link(&url.replace("S256", "plain")));
    assert!(!valid_link(&url.replace("https", "http")));
}
