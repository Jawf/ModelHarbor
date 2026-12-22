use super::*;
use axum::extract::State;
use sqlx::{Row, postgres::PgRow};
use std::time::Duration;

async fn fetch(s: &Shared, row: PgRow) -> Result<Value> {
    let base: String = row.get("base");
    if !s.bases.contains(&base) {
        return Err(Error(403, "地址未授权"));
    }
    let key = s
        .vault
        .open(
            &format!("{base}|{}", row.get::<&str, _>("name")),
            row.get("secret"),
        )
        .ok_or(Error(503, "无法读取凭据"))?;
    if providers::native(&base) {
        return normalize(&providers::models(s, &row, &key).await?["models"]);
    }
    if base == qodercn::BASE {
        let models = qodercn::models(s, &row, &key).await?;
        qodercn::sync_id(s, row.get("id"));
        return normalize(&models["models"]);
    }
    let mut r = s
        .client
        .get(format!("{base}/models"))
        .timeout(Duration::from_secs(10))
        .bearer_auth(key)
        .send()
        .await
        .map_err(|_| Error(502, "无法连接上游"))?;
    if !r.status().is_success() {
        return Err(Error(502, "模型目录读取失败，检查凭据及兼容性"));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = r.chunk().await.map_err(|_| Error(502, "读取目录中断"))? {
        if bytes.len() + chunk.len() > 4 * 1024 * 1024 {
            return Err(Error(502, "模型目录过大"));
        }
        bytes.extend(chunk)
    }
    let result: Value =
        serde_json::from_slice(&bytes).map_err(|_| Error(502, "模型目录格式错误"))?;
    normalize(&result["data"])
}

fn string<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| {
        v[*k]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 128 && !s.chars().any(char::is_control))
    })
}
fn factor(v: &Value, keys: &[&str]) -> Option<f64> {
    keys.iter().find_map(|k| {
        let n = &v[*k];
        n.as_f64()
            .or_else(|| n.as_str()?.trim().parse().ok())
            .filter(|f| f.is_finite() && *f > 0.0)
    })
}
fn rate(m: &Value) -> Option<String> {
    if let Some(c) = string(m, &["credits"]) {
        return Some(c.to_owned());
    }
    if let Some(f) = factor(m, &["priceFactor", "price_factor"]) {
        return Some(format!("{f}x"));
    }
    (m["isFree"] == true || m["is_free"] == true).then(|| "免费".to_owned())
}
fn description(m: &Value) -> Option<String> {
    ["description", "desc", "description_en", "descriptionEn"]
        .iter()
        .find_map(|k| {
            let text = m[*k]
                .as_str()?
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            (!text.is_empty() && text.chars().count() <= 500).then_some(text)
        })
}
fn is_new(m: &Value) -> bool {
    m["isNew"] == true || m["is_new"] == true
}

pub(crate) fn normalize(raw: &Value) -> Result<Value> {
    let mut items = vec![];
    let mut seen = std::collections::HashSet::new();
    for m in raw.as_array().ok_or(Error(502, "上游模型目录格式错误"))? {
        if m["isEnabled"] == false || m["enabled"] == false {
            continue;
        }
        let id =
            string(m, &["modelId", "id", "key", "value"]).or_else(|| m.as_str().map(str::trim));
        let Some(id) =
            id.filter(|s| !s.is_empty() && s.len() <= 128 && !s.chars().any(char::is_control))
        else {
            continue;
        };
        if !seen.insert(id) {
            continue;
        }
        let context = [
            "context_length",
            "contextWindow",
            "context_window",
            "maxInputTokens",
            "max_input_tokens",
        ]
        .iter()
        .find_map(|k| m[*k].as_u64().filter(|n| *n > 0));
        let max_tokens = [
            "max_tokens", "maxTokens", "maxOutputTokens", "max_output_tokens",
        ]
        .iter()
        .find_map(|k| m[*k].as_u64().filter(|n| *n > 0));
        let kind = string(m, &["kind", "modelKind", "model_kind", "type"])
            .filter(|k| matches!(*k, "chat" | "image" | "video"))
            .map(str::to_owned);
        let credits = string(m, &["credits"]).map(str::to_owned).or_else(|| rate(m));
        let flag = |keys: &[&str]| keys.iter().any(|k| m[*k] == true);
        items.push(json!({"id":id,"name":string(m,&["displayName","display_name","name"]),
            "description":description(m),"isNew":is_new(m).then_some(true),
            "context":context,"max_tokens":max_tokens,"kind":kind,"credits":credits,
            "supports_tools":flag(&["supports_tools","supportsTools"]).then_some(true),
            "supports_images":flag(&["supports_images","supportsImages"]).then_some(true),
            "rate":rate(m),"original":factor(m,&["originalPriceFactor","original_price_factor"]),
            "reference":string(m,&["reference_price","referencePrice"])}));
        if items.len() == 1000 {
            break;
        }
    }
    if items.is_empty() {
        return Err(Error(502, "上游没有返回有效模型，未覆盖原有目录"));
    }
    Ok(Value::Array(items))
}

async fn read(s: &Shared, id: i32) -> Result<Json<Value>> {
    let mut data:Value=sqlx::query_scalar("SELECT jsonb_build_object('items',models,'updated',updated_at,'next',next_refresh,'failed',failed)
        FROM model_catalogs WHERE account=$1").bind(id).fetch_optional(&s.db).await?.unwrap_or_else(||json!({"items":[]}));
    let ids: Vec<_> = data["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["id"].as_str())
        .collect();
    data["models"] = json!(ids);
    Ok(Json(data))
}

pub async fn cached(State(s): State<Shared>, Json(v): Json<Value>) -> Result<Json<Value>> {
    read(&s, admin::num(&v, "id", i32::MAX as i64)?).await
}
pub async fn discover(State(s): State<Shared>, Json(v): Json<Value>) -> Result<Json<Value>> {
    let id = admin::num(&v, "id", i32::MAX as i64)?;
    refresh(&s, id, false).await?;
    read(&s, id).await
}

pub(crate) async fn refresh(s: &Shared, id: i32, automatic: bool) -> Result<()> {
    // A lease prevents duplicate work without keeping a transaction open
    // across the remote call. Credential rotation deletes the lease as well.
    let token = secret::token();
    let row = {
        let _lock = s.config.read().await;
        let row=sqlx::query("SELECT a.id,p.base,a.name,a.secret FROM accounts a JOIN providers p ON p.id=a.provider
            WHERE a.id=$1 AND (NOT $2 OR (a.enabled AND (a.cooldown IS NULL OR a.cooldown<=now())))")
            .bind(id).bind(automatic).fetch_optional(&s.db).await?.ok_or(Error(404,"账号不存在或不可用"))?;
        let claimed=sqlx::query("INSERT INTO model_catalogs(account,attempt,busy_until) VALUES($1,$2,now()+interval '1 minute')
            ON CONFLICT(account) DO UPDATE SET attempt=$2,busy_until=excluded.busy_until
            WHERE (model_catalogs.busy_until IS NULL OR model_catalogs.busy_until<=now())
            AND (NOT $3 OR model_catalogs.next_refresh<=now())")
            .bind(id).bind(&token).bind(automatic).execute(&s.db).await?;
        if claimed.rows_affected() == 0 {
            return Err(Error(409, "目录正在刷新，请稍后查看"));
        }
        row
    };
    let result = fetch(s, row).await;
    let updated=sqlx::query("UPDATE model_catalogs SET models=coalesce($3,models),
        updated_at=CASE WHEN $3 IS NULL THEN updated_at ELSE now() END,
        next_refresh=now()+CASE WHEN $3 IS NULL THEN interval '6 hours' ELSE interval '24 hours' END,
        failed=($3 IS NULL),attempt=NULL,busy_until=NULL WHERE account=$1 AND attempt=$2")
        .bind(id).bind(token).bind(result.as_ref().ok()).execute(&s.db).await?;
    if updated.rows_affected() == 0 {
        return Err(Error(409, "凭据已变更，请重新拉取模型"));
    }
    dashboard::log(
        s,
        id,
        "模型目录",
        automatic,
        if result.is_ok() {
            "同步成功"
        } else {
            "同步失败"
        },
    )
    .await;
    result.map(|_| ())
}

async fn due(s: &Shared) -> Result<()> {
    let ids:Vec<i32>=sqlx::query_scalar("SELECT a.id FROM accounts a JOIN providers p ON p.id=a.provider LEFT JOIN model_catalogs c ON a.id=c.account
        WHERE a.enabled AND p.base=ANY($1) AND (a.cooldown IS NULL OR a.cooldown<=now())
        AND (c.next_refresh IS NULL OR c.next_refresh<=now()) AND (c.busy_until IS NULL OR c.busy_until<=now())
        ORDER BY c.next_refresh NULLS FIRST,a.id").bind(&s.bases)
        .fetch_all(&s.db).await?;
    for id in ids {
        let _ = refresh(s, id, true).await;
    }
    Ok(())
}
pub fn schedule(s: &Shared) {
    let s = s.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(if test_mode() { 300 } else { 5 })).await;
        loop {
            if due(&s).await.is_err() {
                eprintln!("model catalog scheduling failed")
            }
            tokio::time::sleep(Duration::from_secs(900)).await;
        }
    });
}

#[test]
fn rates_and_catalog_fields() {
    assert_eq!(
        rate(&json!({"price_factor":" 0.25 ","is_free":true})).as_deref(),
        Some("0.25x")
    );
    assert_eq!(
        rate(&json!({"credits":"3 积分/次","priceFactor":1})).as_deref(),
        Some("3 积分/次")
    );
    assert_eq!(
        rate(&json!({"isFree":true,"priceFactor":0})).as_deref(),
        Some("免费")
    );
    assert_eq!(rate(&json!({"priceFactor":"inf"})), None);
    let data=normalize(&json!([{"modelId":"a","displayName":"A","description":"  中文  描述 ","isNew":true,"priceFactor":0.3,"maxInputTokens":64000,"secret":"bad"},{"id":"a"},{"id":"b","isEnabled":false}])).ok().unwrap();
    assert_eq!(data.as_array().unwrap().len(), 1);
    assert_eq!(data[0]["context"], 64000);
    assert_eq!(data[0]["description"], "中文 描述");
    assert_eq!(data[0]["isNew"], true);
    assert_eq!(data[0]["rate"], "0.3x");
    assert!(data[0].get("secret").is_none());
    let old=normalize(&json!([{"id":"old","is_new":true,"description_en":"English text"}])).ok().unwrap();
    assert_eq!(old[0]["description"], "English text");
    assert_eq!(old[0]["isNew"], true);
    let plain=normalize(&json!([{"id":"plain"}])).ok().unwrap();
    assert!(plain[0]["description"].is_null() && plain[0]["isNew"].is_null());
    assert!(normalize(&json!([])).is_err());
}

/// Aggregate model directories per registered provider for the panel API.
pub(crate) async fn panel_models(s: &Shared, force: bool) -> Result<Value> {
    let providers = sqlx::query("SELECT id,base FROM providers WHERE base=ANY($1) ORDER BY id")
        .bind(&s.bases)
        .fetch_all(&s.db)
        .await?;
    let mut out = serde_json::Map::new();
    for p in providers {
        let pid = p.get::<i32, _>("id");
        let base = p.get::<String, _>("base");
        let id = routing::provider_id(&base);
        let mut accounts: Vec<i32> = sqlx::query_scalar(
            "SELECT a.id FROM accounts a WHERE a.provider=$1 AND a.enabled
             AND NOT a.needs_relogin AND (a.cooldown IS NULL OR a.cooldown<=now()) ORDER BY a.id",
        )
        .bind(pid)
        .fetch_all(&s.db)
        .await?;
        if accounts.is_empty() {
            accounts = sqlx::query_scalar("SELECT id FROM accounts WHERE provider=$1 ORDER BY id")
                .bind(pid)
                .fetch_all(&s.db)
                .await?;
        }
        if accounts.is_empty() {
            out.insert(id, json!([]));
            continue;
        }
        let mut items: Option<Value> = None;
        if !force {
            items = sqlx::query_scalar::<_, Value>(
                "SELECT models FROM model_catalogs WHERE account=ANY($1)
                 AND NOT failed AND updated_at IS NOT NULL ORDER BY updated_at DESC LIMIT 1",
            )
            .bind(&accounts)
            .fetch_optional(&s.db)
            .await?;
        }
        if items.is_none() {
            for account in accounts {
                if refresh(s, account, false).await.is_ok() {
                    items = sqlx::query_scalar::<_, Value>(
                        "SELECT models FROM model_catalogs WHERE account=$1 AND NOT failed",
                    )
                    .bind(account)
                    .fetch_optional(&s.db)
                    .await?;
                    if items.is_some() {
                        break;
                    }
                }
            }
        }
        let list: Vec<Value> = items
            .as_ref()
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter_map(|m| {
                        let id = m["id"].as_str()?.trim();
                        if id.is_empty() {
                            return None;
                        }
                        let mut v = json!({"id": id});
                        if let Some(name) = m["name"].as_str().filter(|s| !s.is_empty()) {
                            v["name"] = json!(name);
                        }
                        if let Some(d) = m["description"].as_str().filter(|s| !s.is_empty()) {
                            v["description"] = json!(d);
                        }
                        if let Some(c) = m["credits"].as_str().filter(|s| !s.is_empty()) {
                            v["credits"] = json!(c);
                        }
                        if let Some(c) = m["context"].as_u64().filter(|n| *n > 0) {
                            v["context_window"] = json!(c);
                        }
                        if let Some(c) = m["max_tokens"].as_u64().filter(|n| *n > 0) {
                            v["max_tokens"] = json!(c);
                        }
                        if let Some(k) = m["kind"].as_str().filter(|s| !s.is_empty()) {
                            v["kind"] = json!(k);
                        }
                        Some(v)
                    })
                    .collect()
            })
            .unwrap_or_default();
        out.insert(id, Value::Array(list));
    }
    Ok(Value::Object(out))
}
