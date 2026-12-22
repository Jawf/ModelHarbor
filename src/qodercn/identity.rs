// CLI 1.2.1 status omits the user ID. The SDK exposes it for both auth modes.
use super::{BASE, FAILED, Run};
use crate::{Result, Shared};
use serde_json::{Value, json};
use sqlx::Row;
use std::time::Duration;
use tokio::{io::AsyncWriteExt, sync::Semaphore, time::timeout};

static LOOKUP: Semaphore = Semaphore::const_new(1);

async fn request(run: &mut Run, id: &str, body: Value) -> Result<Value> {
    let msg = json!({"type":"control_request","request_id":id,"request":body});
    run.child
        .stdin
        .as_mut()
        .ok_or(FAILED)?
        .write_all(format!("{msg}\n").as_bytes())
        .await
        .map_err(|_| FAILED)?;
    while let Some(line) = run.line().await? {
        let v: Value = serde_json::from_str(&line).map_err(|_| FAILED)?;
        let response = &v["response"];
        if v["type"] == "control_response" && response["request_id"] == id {
            if response["subtype"] != "success" {
                return Err(FAILED);
            }
            return Ok(response["response"].clone());
        }
    }
    Err(FAILED)
}

fn account_id(info: &Value) -> Option<String> {
    let raw = &info["account"]["userId"];
    let id = match raw {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) if n.is_u64() => n.to_string(),
        _ => return None,
    };
    (!id.is_empty() && id.len() <= 128 && !id.chars().any(char::is_control)).then_some(id)
}

async fn connect(key: &str) -> Result<Run> {
    let mut run = Run::start(key, &["--sdk", "--tools", "", "--strict-mcp-config"])?;
    let auth = if super::login::is_session(key) {
        json!({"type":"qodercli"})
    } else {
        json!({"type":"accessToken","accessToken":key})
    };
    request(&mut run,"init",json!({"subtype":"daemon.initialize","daemon_protocol_version":2,
        "sdk_language":"rust","sdk_version":env!("CARGO_PKG_VERSION"),"capabilities":["multi_session_v2"],"auth":auth})).await?;
    Ok(run)
}

pub(super) async fn catalog(key: &str) -> Result<Value> {
    let mut run = connect(key).await?;
    let data = request(
        &mut run,
        "models",
        json!({"subtype":"daemon.get_models","fetchStrategy":"live"}),
    )
    .await?;
    if !data["models"].as_array().is_some_and(|a| !a.is_empty()) {
        return Err(FAILED);
    }
    Ok(data)
}

fn login_name(info: &Value) -> Option<String> {
    ["email", "name"].into_iter().find_map(|field| {
        info["account"][field]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 320 && !s.chars().any(char::is_control))
            .map(str::to_owned)
    })
}

pub(super) async fn lookup(key: &str) -> Result<(Option<String>, Option<String>)> {
    let mut run = connect(key).await?;
    let info = request(
        &mut run,
        "identity",
        json!({"subtype":"daemon.account_info"}),
    )
    .await?;
    Ok((account_id(&info), login_name(&info)))
}

async fn fill(s: &Shared, id: i32) -> Result<()> {
    // Queue only the account number. Never hold a DB transaction or a
    // configuration lock while the CLI contacts the provider.
    let _guard = LOOKUP.acquire().await.map_err(|_| FAILED)?;
    let Some(row) = sqlx::query(
        "SELECT a.name,a.secret FROM accounts a JOIN providers p ON a.provider=p.id
        WHERE a.id=$1 AND p.base=$2 AND (a.upstream_id IS NULL OR a.login_name IS NULL)",
    )
    .bind(id)
    .bind(BASE)
    .fetch_optional(&s.db)
    .await?
    else {
        return Ok(());
    };
    let cipher: Vec<u8> = row.get("secret");
    let key = s
        .vault
        .open(
            &format!("{BASE}|{}", row.get::<&str, _>("name")),
            cipher.clone(),
        )
        .ok_or(FAILED)?;
    let (uid, login) = timeout(Duration::from_secs(20), lookup(&key))
        .await
        .map_err(|_| FAILED)??;
    sqlx::query(
        "UPDATE accounts SET upstream_id=coalesce($1,upstream_id),login_name=coalesce($4,login_name) WHERE id=$2 AND secret=$3",
    )
    .bind(uid)
    .bind(id)
    .bind(cipher)
    .bind(login)
    .execute(&s.db)
    .await?;
    Ok(())
}

pub fn sync_id(s: &Shared, id: i32) {
    if !s.bases.iter().any(|b| b == BASE) {
        return;
    }
    let state = s.clone();
    tokio::spawn(async move {
        let _ = fill(&state, id).await;
    });
}
pub fn backfill(s: &Shared) {
    let state = s.clone();
    tokio::spawn(async move {
        if let Ok(ids) = sqlx::query_scalar(
            "SELECT a.id FROM accounts a JOIN providers p ON p.id=a.provider
            WHERE (a.upstream_id IS NULL OR a.login_name IS NULL) AND a.enabled AND p.base=$1 ORDER BY a.id",
        )
        .bind(BASE)
        .fetch_all(&state.db)
        .await
        {
            for id in ids {
                let _ = fill(&state, id).await;
            }
        }
    });
}

#[test]
fn provider_user_id_only() {
    assert_eq!(
        account_id(&json!({"account":{"userId":"00123"}})).as_deref(),
        Some("00123")
    );
    assert_eq!(
        account_id(&json!({"account":{"userId":123}})).as_deref(),
        Some("123")
    );
    for account in [
        json!({"email":"x","organization":"abc","name":"foo"}),
        json!({"userId":"x\ny"}),
        json!({"userId":null}),
    ] {
        assert!(account_id(&json!({"account":account})).is_none());
    }
}

fn quota(v: &Value) -> Result<Value> {
    let exceeded = v["isQuotaExceeded"].as_bool().ok_or(FAILED)?;
    let mut total = 0.0;
    let mut remaining = 0.0;
    let mut used = 0.0;
    let mut shared = false;
    let mut personal = false;
    for bucket in ["userQuota", "addOnQuota", "orgResourcePackage"] {
        let b = &v[bucket];
        let org = bucket == "orgResourcePackage";
        if org && b["available"] != true {
            continue;
        }
        let number = |field: &str| b[field].as_f64().filter(|n| n.is_finite() && *n >= 0.0);
        let Some(limit) = number(if org { "cap" } else { "total" }).filter(|n| *n > 0.0) else {
            continue;
        };
        let Some(left) =
            number("remaining").or_else(|| number("used").map(|n| (limit - n).max(0.0)))
        else {
            continue;
        };
        if left > limit {
            continue;
        }
        total += limit;
        remaining += left;
        used += number("used").unwrap_or(limit - left);
        shared |= org;
        personal |= !org;
    }
    let percent = if total > 0.0 {
        Some((100.0 * used / total).clamp(0.0, 100.0))
    } else {
        v["totalUsagePercentage"]
            .as_f64()
            .filter(|p| *p >= 0.0 && *p <= 100.0)
    }
    .filter(|p| !exceeded || *p > 0.0);
    Ok(
        json!({"exceeded":exceeded,"percent":percent,"total":(total>0.0).then_some(total),
      "remaining":(total>0.0).then_some(remaining),"used":(total>0.0).then_some(used),
      "shared":shared,"personal":personal,"expires":v["expiresAt"].as_u64().filter(|n|*n>0)}),
    )
}
#[test]
fn available_organization_quota_uses_cap() {
    let mut usage = json!({"isQuotaExceeded":false,"totalUsagePercentage":0,
    "orgResourcePackage":{"cap":20000,"available":true,"remaining":13502,"used":6498}});
    let q = quota(&usage).ok().unwrap();
    assert_eq!(q["total"], 20000.0);
    assert_eq!(q["remaining"], 13502.0);
    assert_eq!(q["percent"], 32.49);
    assert_eq!(q["shared"], true);
    usage["userQuota"] = json!({"total":100,"remaining":75});
    usage["addOnQuota"] = json!({"total":50,"used":5});
    assert_eq!(quota(&usage).ok().unwrap()["remaining"], 13622.0);
    usage["orgResourcePackage"]["available"] = json!(false);
    let q = quota(&usage).ok().unwrap();
    assert_eq!(q["remaining"], 120.0);
    assert_eq!(q["total"], 150.0);
    assert_eq!(q["percent"], 20.0);
    assert_eq!(q["shared"], false);
}
pub async fn usage(key: &str) -> Result<Value> {
    timeout(Duration::from_secs(20), async {
        let mut run = connect(key).await?;
        let info = request(
            &mut run,
            "usage",
            json!({"subtype":"daemon.get_usage_info"}),
        )
        .await?;
        quota(&info["usage"])
    })
    .await
    .map_err(|_| FAILED)?
}
#[test]
fn explicit_quota_flag_takes_precedence() {
    let q = quota(&json!({"isQuotaExceeded":true,"totalUsagePercentage":0,"userId":"private"}))
        .ok()
        .unwrap();
    assert_eq!(q["exceeded"], true);
    assert!(q["percent"].is_null() && q.get("userId").is_none());
    assert!(quota(&json!({})).is_err());
}

#[test]
fn login_precedence() {
    assert_eq!(
        login_name(&json!({"account":{"email":"user@example.org","name":"nickname"}})).as_deref(),
        Some("user@example.org")
    );
    assert_eq!(
        login_name(&json!({"account":{"email":" ","name":"nickname"}})).as_deref(),
        Some("nickname")
    );
    assert!(login_name(&json!({"account":{"userId":"123"}})).is_none());
}
