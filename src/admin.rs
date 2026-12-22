use super::*;
use axum::extract::State;
use sqlx::Row;
use subtle::ConstantTimeEq;

pub(crate) fn sid(h: &HeaderMap) -> &str {
    let cookie = header(h, "cookie");
    cookie
        .split(';')
        .find_map(|p| p.trim().strip_prefix("mh_session="))
        .or_else(|| {
            cookie
                .split(';')
                .find_map(|p| p.trim().strip_prefix("ccpa_session="))
        })
        .unwrap_or("")
}
pub(crate) fn new_session(s: &App) -> String {
    let token = secret::token();
    let mut sessions = s.sessions.lock().unwrap();
    sessions.retain(|_, expiry| *expiry > Instant::now());
    if sessions.len() >= 32
        && let Some(k) = sessions.iter().min_by_key(|x| x.1).map(|x| x.0.clone())
    {
        sessions.remove(&k);
    }
    sessions.insert(token.clone(), Instant::now() + Duration::from_secs(7 * 24 * 3600));
    token
}
pub async fn require(State(s): State<Shared>, req: Request, next: Next) -> Result<Response> {
    let valid = s
        .sessions
        .lock()
        .unwrap()
        .get(sid(req.headers()))
        .is_some_and(|t| *t > Instant::now());
    if !valid {
        return Err(Error(401, "请登录管理台"));
    }
    Ok(next.run(req).await)
}
pub async fn login(State(s): State<Shared>, Json(body): Json<Value>) -> Result<Response> {
    let input = body["password"].as_str().unwrap_or("");
    if !bool::from(s.admin.as_bytes().ct_eq(input.as_bytes())) {
        return Err(Error(401, "管理密码不正确"));
    }
    let token = new_session(&s);
    Ok((
        [(
            "set-cookie",
            format!("mh_session={token}; Path=/admin; HttpOnly; SameSite=Strict; Max-Age=604800"),
        )],
        Json(json!({"ok":true})),
    )
        .into_response())
}
pub async fn logout(State(s): State<Shared>, h: HeaderMap) -> Response {
    s.sessions.lock().unwrap().remove(sid(&h));
    s.logins.lock().unwrap().remove(sid(&h));
    (
        [(
            "set-cookie",
            "mh_session=; Path=/admin; HttpOnly; SameSite=Strict; Max-Age=0",
        )],
        StatusCode::NO_CONTENT,
    )
        .into_response()
}
pub async fn health(State(s): State<Shared>) -> Result<Json<Value>> {
    sqlx::query("SELECT 1").execute(&s.db).await?;
    Ok(Json(json!({"ok":true,"fixture":false})))
}
pub async fn data(State(s): State<Shared>) -> Result<Json<Value>> {
    let mut data = json!({"runtime":s.runtime.snapshot(),"bases":s.bases,"cli_limit":qodercn::CLI_LIMIT,"cli_free":qodercn::free_slots()});
    for (key, q) in [
        (
            "providers",
            "SELECT id,name,base FROM providers ORDER BY id",
        ),
        (
            "accounts",
            "SELECT id,name,provider,login_name,enabled,capacity,quota,quota_at,quota_due,quota_failed,c.next_refresh AS catalog_due,c.updated_at AS catalog_at,c.failed AS catalog_failed,case when not enabled
            then coalesce(reason,'已暂停') when reason='额度已达上限' then reason when cooldown>now() then '冷却中' else
            '可用' end AS state FROM accounts LEFT JOIN model_catalogs c ON c.account=id ORDER BY id",
        ),
        ("routes", "SELECT * FROM routes ORDER BY alias,priority,id"),
        ("apps", "SELECT id,name,alias,enabled,gateway_secret IS NOT NULL AS gateway FROM apps ORDER BY id"),
        (
            "requests",
            "SELECT
            r.id,r.model,r.account AS account_id,r.detail,r.status,r.streaming,r.tokens,r.first_ms,r.elapsed_ms,r.started,a.name
            AS account,b.name AS app FROM metered_requests r LEFT JOIN accounts a ON
            r.account=a.id JOIN apps b ON r.app=b.id ORDER BY r.started DESC
            LIMIT 100",
        ),
        ("events", "SELECT * FROM audit ORDER BY id DESC LIMIT 100"),
        (
            "usage",
            "SELECT r.model, b.name AS app, coalesce(a.name,'—') AS account,
count(*) AS total, count(*) FILTER(WHERE r.status=200) AS success, sum(r.tokens) AS tokens,
count(*) FILTER(WHERE r.status=200 AND r.tokens IS NULL) AS missing,
count(*) FILTER(WHERE r.meter->>'estimated'='true') AS estimated,
sum((r.meter->>'input')::bigint) AS input, sum((r.meter->>'output')::bigint) AS output,
sum((r.meter->>'cached')::bigint) AS cached, sum((r.meter->>'credits')::numeric) AS credits,
sum((r.meter->>'usd')::numeric) AS usd, round(avg(r.first_ms)) AS first_ms
FROM metered_requests r JOIN apps b ON r.app=b.id LEFT JOIN accounts a ON r.account=a.id
WHERE started>now()-interval '24 hours' AND status<>0
GROUP BY r.model,b.name,a.name ORDER BY count(*) DESC,r.model,b.name,a.name LIMIT 200",
        ),
        (
            "stats",
            "SELECT count(*) AS total,count(*) FILTER(WHERE status=200) AS
            success,count(*) FILTER(WHERE status=0) AS
            pending,round(avg(first_ms)) AS first_ms,sum(tokens) AS tokens,
            count(*) FILTER(WHERE status=200 AND tokens IS NULL) AS missing,
            count(*) FILTER(WHERE meter->>'estimated'='true') AS estimated,
            sum((meter->>'credits')::numeric) AS credits,
            sum((meter->>'usd')::numeric) AS usd
            FROM metered_requests WHERE started>now()-interval '24 hours'",
        ),
    ] {
        let rows = sqlx::query(&format!("SELECT to_jsonb(t) FROM ({q}) t"))
            .fetch_all(&s.db)
            .await?;
        data[key] = Value::Array(rows.iter().map(|r| r.get::<Value, _>(0)).collect());
    }
    for a in data["accounts"].as_array_mut().unwrap() {
        a["active"] = json!(s.pool.active(a["id"].as_i64().unwrap() as i32));
    }
    Ok(Json(data))
}
fn text<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 128 && !s.chars().any(char::is_control))
        .ok_or(Error(400, "名称或模型不能为空，最长 128 字节"))
}
pub(crate) fn num(v: &Value, k: &str, max: i64) -> Result<i32> {
    v[k].as_i64()
        .filter(|i| (1..=max).contains(i))
        .map(|i| i as i32)
        .ok_or(Error(400, "参数超出范围"))
}
fn credential(s: &App, v: &Value, base: &str, name: &str) -> Result<Vec<u8>> {
    let plain = v["secret"].as_str().unwrap_or("").trim();
    let pat;
    let plain = if base == qodercn::BASE {
        pat = qodercn::pat(plain)?;
        &pat[..]
    } else {
        plain
    };
    if plain.is_empty() || plain.len() > 4096 || !plain.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(Error(400, "请填写有效的上游 API Key"));
    }
    s.vault
        .seal(&format!("{base}|{name}"), plain)
        .ok_or(Error(500, "凭据加密失败"))
}
struct Authorized {
    base: String,
    cipher: Vec<u8>,
    previous: Option<Vec<u8>>,
    login: Option<String>,
}
fn authorized(
    s: &App,
    base: String,
    name: &str,
    raw: String,
    previous: Option<Vec<u8>>,
) -> Result<Authorized> {
    let login = if providers::native(&base) {
        let account: Value =
            serde_json::from_str(&raw).map_err(|_| Error(502, "账号信息格式异常"))?;
        ["email", "nickname", "uid"].iter().find_map(|k| {
            account[*k]
                .as_str()
                .map(str::trim)
                .filter(|v| !v.is_empty() && v.len() <= 256 && !v.chars().any(char::is_control))
                .map(str::to_owned)
        })
    } else {
        None
    };
    let cipher = s
        .vault
        .seal(&format!("{base}|{name}"), &raw)
        .ok_or(Error(500, "凭据加密失败"))?;
    Ok(Authorized {
        base,
        cipher,
        previous,
        login,
    })
}
async fn identity(s: &App, v: &Value) -> Result<(String, String, Option<Vec<u8>>)> {
    match text(v, "action")? {
        "account" => {
            let pid = num(v, "provider", i32::MAX as i64)?;
            num(v, "capacity", 256)?;
            let name = text(v, "name")?.to_owned();
            let (base, exists): (String, bool) = sqlx::query_as(
                "SELECT base, EXISTS(SELECT 1 FROM accounts WHERE name=$2)
                 FROM providers WHERE id=$1",
            )
            .bind(pid)
            .bind(&name)
            .fetch_optional(&s.db)
            .await?
            .ok_or(Error(404, "供应商不存在"))?;
            if exists {
                return Err(Error(409, "账号名称已存在"));
            }
            Ok((base, name, None))
        }
        "rotate" => sqlx::query_as(
            "SELECT p.base,a.name,a.secret FROM accounts a
             JOIN providers p ON a.provider=p.id WHERE a.id=$1",
        )
        .bind(num(v, "id", i32::MAX as i64)?)
        .fetch_optional(&s.db)
        .await?
        .ok_or(Error(404, "账号不存在")),
        _ => Err(Error(400, "不支持的授权操作")),
    }
}
pub async fn change(State(s): State<Shared>, Json(v): Json<Value>) -> Result<Json<Value>> {
    if matches!(v["action"].as_str(), Some("account" | "rotate")) {
        let (base, name, previous) = identity(&s, &v).await?;
        if !s.bases.contains(&base) {
            return Err(Error(403, "供应商未授权"));
        }
        if providers::native(&base) {
            let raw = providers::import(&base, v["secret"].as_str().unwrap_or("").trim()).await?;
            let auth = authorized(&s, base, &name, raw, previous)?;
            return apply(s, v, Some(auth)).await;
        }
    }
    apply(s, v, None).await
}
async fn apply(s: Shared, v: Value, device: Option<Authorized>) -> Result<Json<Value>> {
    let action = text(&v, "action")?;
    let id = || num(&v, "id", i32::MAX as i64);
    let toggle = || v["enabled"].as_bool().ok_or(Error(400, "需要指定状态"));
    let _lock = s.config.write().await;
    let mut tx = s.db.begin().await?;
    let mut out = json!({});

    let login = device.as_ref().and_then(|d| d.login.clone());
    let resource: i32 = match action {
        "provider" => {
            let base = v["base"].as_str().unwrap_or("");
            if !s.bases.iter().any(|b| b == base) {
                return Err(Error(400, "上游地址不在允许列表"));
            }
            sqlx::query_scalar("INSERT INTO providers(name,base) VALUES($1,$2) RETURNING id")
                .bind(text(&v, "name")?)
                .bind(base)
                .fetch_one(&mut *tx)
                .await?
        }
        "account" => {
            let pid = num(&v, "provider", i32::MAX as i64)?;
            let name = text(&v, "name")?;
            let base: String = sqlx::query_scalar("SELECT base FROM providers WHERE id=$1")
                .bind(pid)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or(Error(404, "供应商不存在"))?;
            let cipher = match device {
                Some(d) if d.previous.is_none() && base == d.base => d.cipher,
                Some(_) => return Err(Error(409, "供应商已变更")),
                None => credential(&s, &v, &base, name)?,
            };
            sqlx::query_scalar(
                "INSERT INTO accounts(name,provider,secret,capacity)
            VALUES($1,$2,$3,$4) RETURNING id",
            )
            .bind(name)
            .bind(pid)
            .bind(cipher)
            .bind(num(&v, "capacity", 256)?)
            .fetch_one(&mut *tx)
            .await?
        }
        "capacity" => {
            sqlx::query_scalar("UPDATE accounts SET capacity=$1 WHERE id=$2 RETURNING id")
                .bind(num(&v, "capacity", 256)?)
                .bind(id()?)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or(Error(404, "账号不存在"))?
        }
        "rotate" => {
            let row = sqlx::query(
                "SELECT p.base,a.name,a.secret FROM accounts a JOIN providers p ON
            p.id=a.provider WHERE a.id=$1",
            )
            .bind(id()?)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error(404, "账号不存在"))?;
            let cipher = match device {
                Some(d)
                    if row.get::<&str, _>("base") == d.base
                        && d.previous.as_deref() == Some(row.get::<&[u8], _>("secret")) =>
                {
                    d.cipher
                }
                Some(_) => return Err(Error(409, "账号已变更，请重新授权")),
                None => credential(&s, &v, row.get("base"), row.get("name"))?,
            };
            sqlx::query(
                "UPDATE accounts SET
            secret=$1,upstream_id=NULL,login_name=NULL,quota=NULL,quota_at=NULL,quota_due=NULL,quota_failed=false,enabled=false,reason='待启用',cooldown=NULL,needs_relogin=false WHERE id=$2",
            )
            .bind(cipher)
            .bind(id()?)
            .execute(&mut *tx)
            .await?;
            id()?
        }
        "route" => sqlx::query_scalar(
            "INSERT INTO routes(alias,provider,upstream,priority) SELECT
            $1,$2,$3,$4 WHERE EXISTS (SELECT 1 FROM accounts WHERE
            provider=$2) RETURNING id",
        )
        .bind(text(&v, "alias")?)
        .bind(num(&v, "provider", i32::MAX as i64)?)
        .bind(text(&v, "upstream")?)
        .bind(num(&v, "priority", 100)?)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error(409, "此供应商还没有账号"))?,
        "app" => {
            let token = format!("mh-{}", secret::token());
            let result = sqlx::query_scalar(
                "INSERT INTO apps(name,alias,digest) SELECT $1,$2,$3 WHERE EXISTS
            (SELECT 1 FROM routes WHERE alias=$2 AND enabled) RETURNING id",
            )
            .bind(text(&v, "name")?)
            .bind(text(&v, "alias")?)
            .bind(secret::hash(&token))
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error(409, "请先发布模型"))?;
            out["key"] = json!(token);
            result
        }
        "revoke" => sqlx::query_scalar(
            "UPDATE apps SET enabled=false WHERE id=$1 AND enabled RETURNING
            id",
        )
        .bind(id()?)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error(409, "密钥不存在或已撤销"))?,
        "delete_route" => sqlx::query_scalar("DELETE FROM routes WHERE id=$1 RETURNING id")
            .bind(id()?)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error(404, "线路不存在或已删除"))?,
        "toggle_account" | "toggle_route" => {
            let sql = if action == "toggle_account" {
                "UPDATE accounts SET enabled=$2,reason=CASE WHEN $2 AND quota->>'exceeded'='true' THEN '额度已达上限' END WHERE id=$1 AND
            enabled<>$2 RETURNING id"
            } else {
                "UPDATE routes SET enabled=$2 WHERE id=$1 AND enabled<>$2
            RETURNING id"
            };
            out["enabled"] = json!(toggle()?);
            sqlx::query_scalar(sql)
                .bind(id()?)
                .bind(toggle()?)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or(Error(409, "状态已变化，请刷新"))?
        }
        _ => return Err(Error(400, "不支持的操作")),
    };
    if action == "rotate" {
        sqlx::query("DELETE FROM model_catalogs WHERE account=$1")
            .bind(resource)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM model_cooldowns WHERE account=$1")
            .bind(resource)
            .execute(&mut *tx)
            .await?;
    }
    if let Some(login) = login {
        sqlx::query("UPDATE accounts SET login_name=$1 WHERE id=$2")
            .bind(login)
            .bind(resource)
            .execute(&mut *tx)
            .await?;
    }
    let event = if out["enabled"].is_boolean() {
        format!("{action}:{}", out["enabled"])
    } else {
        action.into()
    };
    sqlx::query("INSERT INTO audit(action,resource) VALUES($1,$2)")
        .bind(event)
        .bind(resource)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    if matches!(action, "account" | "rotate")
        || (action == "toggle_account" && out["enabled"] == true)
    {
        qodercn::sync_id(&s, resource);
    }
    s.notify();
    out["id"] = json!(resource);
    Ok(Json(out))
}

pub struct Pending {
    id: String,
    form: Value,
    result: tokio::sync::oneshot::Receiver<Result<Authorized>>,
}
const EXPIRED: Error = Error(410, "登录已取消或已过期，请重新获取链接");
pub async fn device(
    State(s): State<Shared>,
    h: HeaderMap,
    Json(v): Json<Value>,
) -> Result<Json<Value>> {
    let owner = sid(&h).to_owned();
    let op = text(&v, "op")?;
    if op == "start" {
        let (base, name, previous) = identity(&s, &v).await?;
        if !s.bases.contains(&base) {
            return Err(Error(403, "供应商未授权"));
        }
        let form = if previous.is_some() {
            json!({"action":"rotate","id":v["id"]})
        } else {
            json!({"action":"account","name":name,"capacity":v["capacity"],"provider":v["provider"]})
        };
        let (finish, url): (
            std::pin::Pin<Box<dyn std::future::Future<Output = Result<String>> + Send>>,
            String,
        ) = if base == qodercn::BASE {
            let (login, url) = qodercn::Login::start().await?;
            (Box::pin(login.finish()), url)
        } else if providers::native(&base) {
            let (login, url) = providers::login(&base).await?;
            (Box::pin(login.finish()), url)
        } else {
            return Err(Error(400, "该供应商不支持浏览器登录"));
        };
        let id = secret::token();
        let (mut tx, result) = tokio::sync::oneshot::channel();
        s.logins.lock().unwrap().insert(
            owner.clone(),
            Pending {
                id: id.clone(),
                form,
                result,
            },
        );
        let response = json!({"id":id,"url":url});
        let weak = Arc::downgrade(&s);
        tokio::spawn(async move {
            let ttl = tokio::time::sleep(std::time::Duration::from_secs(300));
            tokio::pin!(ttl);
            tokio::select! {
                _=tx.closed()=>return,
                _=&mut ttl=>{},
                result=finish=>{
                   let sealed=result.and_then(|raw|authorized(weak.upgrade().ok_or(EXPIRED)?.as_ref(),base,&name,raw,previous));
                   let _=tx.send(sealed);
                   ttl.await;
                }
            }
            if let Some(s) = weak.upgrade() {
                let mut pending = s.logins.lock().unwrap();
                if pending.get(&owner).is_some_and(|p| p.id == id) {
                    pending.remove(&owner);
                }
            }
        });
        return Ok(Json(response));
    }
    let id = text(&v, "id")?;
    let (pending, auth) = {
        let mut all = s.logins.lock().unwrap();
        let p = all.get_mut(&owner).filter(|p| p.id == id).ok_or(EXPIRED)?;
        if op == "cancel" {
            all.remove(&owner);
            return Ok(Json(json!({"cancelled":true})));
        }
        if op != "poll" {
            return Err(Error(400, "不支持的授权操作"));
        }
        let result = match p.result.try_recv() {
            Ok(value) => value,
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {
                return Ok(Json(json!({"pending":true})));
            }
            Err(_) => Err(EXPIRED),
        };
        (all.remove(&owner).ok_or(EXPIRED)?, result?)
    };
    apply(s, pending.form, Some(auth)).await
}

// Batch publication creates only new aliases. Adding a provider to an
// existing alias changes the scope of issued keys and requires the single form.
pub async fn publish(State(s): State<Shared>, Json(v): Json<Value>) -> Result<Json<Value>> {
    let account = num(&v, "account", i32::MAX as i64)?;
    let priority = num(&v, "priority", 100)?;
    let rows = v["routes"]
        .as_array()
        .filter(|a| (1..=1000).contains(&a.len()))
        .ok_or(Error(400, "请选择 1 至 1000 个模型"))?;
    let mut aliases = Vec::with_capacity(rows.len());
    let mut models = Vec::with_capacity(rows.len());
    let mut unique = std::collections::HashSet::new();
    for row in rows {
        let alias = text(row, "alias")?;
        if !unique.insert(alias) {
            return Err(Error(400, "批量发布的对外模型名不能重复"));
        }
        aliases.push(alias);
        models.push(text(row, "upstream")?);
    }
    let _lock = s.config.write().await;
    let mut tx = s.db.begin().await?;
    let provider: i32 = sqlx::query_scalar("SELECT provider FROM accounts WHERE id=$1")
        .bind(account)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error(404, "账号不存在，请重新拉取模型"))?;
    let conflict: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM routes WHERE alias=ANY($1))")
            .bind(&aliases)
            .fetch_one(&mut *tx)
            .await?;
    if conflict {
        return Err(Error(
            409,
            "对外模型名已被占用，本批未发布。请修改标红的名称",
        ));
    }
    let count: i64 = sqlx::query_scalar(
        "WITH added AS (
            INSERT INTO routes(alias,upstream,provider,priority)
            SELECT alias,model,$3,$4 FROM unnest($1::text[],$2::text[]) AS items(alias,model)
            RETURNING id
        ), logged AS (
            INSERT INTO audit(action,resource) SELECT 'route',id FROM added RETURNING resource
        ) SELECT count(*) FROM logged",
    )
    .bind(&aliases)
    .bind(&models)
    .bind(provider)
    .bind(priority)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(json!({"count":count})))
}

// The singleton gateway key is intentionally distinct from ordinary
// digest-only, alias-scoped keys. Never include it in /admin/data.
pub async fn gateway(State(s): State<Shared>, Json(v): Json<Value>) -> Result<Json<Value>> {
    if s.runtime.production {
        return Err(Error(403, "灰度环境只允许单模型应用密钥"));
    }
    let reset = match v["op"].as_str() {
        Some("get") => false,
        Some("reset") => true,
        _ => return Err(Error(400, "无效的网关密钥操作")),
    };
    let _guard = s.config.write().await;
    let mut tx = s.db.begin().await?;
    let row = sqlx::query(
        "SELECT id,enabled,gateway_secret FROM apps WHERE gateway_secret IS NOT NULL FOR UPDATE",
    )
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(r) = &row
        && !reset
    {
        if !r.get::<bool, _>("enabled") {
            return Ok(Json(json!({"enabled":false})));
        }
        let key = s
            .vault
            .open("gateway-key-v1", r.get("gateway_secret"))
            .ok_or(Error(503, "无法读取默认密钥"))?;
        return Ok(Json(json!({"enabled":true,"key":key})));
    }
    let key = format!("mh-{}", secret::token());
    let digest = secret::hash(&key);
    let cipher = s
        .vault
        .seal("gateway-key-v1", &key)
        .ok_or(Error(500, "密钥加密失败"))?;
    let id: i32 = if let Some(row) = row {
        sqlx::query_scalar(
            "UPDATE apps SET digest=$1,gateway_secret=$2,enabled=true WHERE id=$3 RETURNING id",
        )
        .bind(digest)
        .bind(cipher)
        .bind(row.get::<i32, _>("id"))
        .fetch_one(&mut *tx)
        .await?
    } else {
        sqlx::query_scalar(
            "INSERT INTO apps(name,alias,digest,gateway_secret) VALUES($1,'',$2,$3) RETURNING id",
        )
        .bind(format!("默认网关 · {}", &secret::token()[..8]))
        .bind(digest)
        .bind(cipher)
        .fetch_one(&mut *tx)
        .await?
    };
    sqlx::query("INSERT INTO audit(action,resource) VALUES($1,$2)")
        .bind(if reset {
            "gateway_reset"
        } else {
            "gateway_create"
        })
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(json!({"enabled":true,"key":key})))
}
