//! Route resolution: published models, legacy routes, aliases, provider:model
//! and unique bare model names. Ported from ChinaCPA's pool.ResolveModel.
use super::*;
use sqlx::{Row, postgres::PgRow};

#[derive(Debug, Clone)]
pub struct Channel {
    pub route_id: i64,
    pub priority: i32,
    pub provider: i32,
    pub base: String,
    pub upstream: String,
    pub accounts: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ResolvedRoute {
    pub public: String,
    pub kind: String,
    pub pricing: Option<Value>,
    pub channels: Vec<Channel>,
    pub published: bool,
}

pub(crate) fn provider_id(base: &str) -> String {
    if base == qodercn::BASE {
        "qoder".to_owned()
    } else {
        base.strip_prefix("cpa://").unwrap_or(base).to_owned()
    }
}

pub enum Resolution {
    Found(ResolvedRoute),
    NotFound,
    Ambiguous,
}

pub(crate) fn provider_matches(base: &str, name: &str, id: i32, target: &str) -> bool {
    let t = target.trim().to_ascii_lowercase();
    if t.is_empty() {
        return false;
    }
    if base.to_ascii_lowercase() == t
        || name.to_ascii_lowercase() == t
        || id.to_string() == t
    {
        return true;
    }
    if let Some(slug) = base.strip_prefix("cpa://") {
        if slug.eq_ignore_ascii_case(&t) {
            return true;
        }
    }
    if base == qodercn::BASE && matches!(t.as_str(), "qoder" | "qodercn" | "qoder-cn") {
        return true;
    }
    false
}

async fn providers_allowed(s: &App) -> Result<Vec<(i32, String, String)>> {
    let rows = sqlx::query("SELECT id,name,base FROM providers WHERE base=ANY($1) ORDER BY id")
        .bind(&s.bases)
        .fetch_all(&s.db)
        .await?;
    Ok(rows
        .into_iter()
        .map(|r| (r.get::<i32, _>("id"), r.get::<String, _>("name"), r.get::<String, _>("base")))
        .collect())
}

async fn published(
    s: &App,
    id: &str,
    requested: &str,
    session_key: &str,
) -> Result<Option<Resolution>> {
    let row = sqlx::query(
        "SELECT id,type,strategy,pricing,channels FROM published_models
         WHERE lower(id)=lower($1) ORDER BY (id=$1) DESC LIMIT 1",
    )
    .bind(id)
    .fetch_optional(&s.db)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let kind = match row.get::<String, _>("type").to_ascii_lowercase().as_str() {
        "image" => "image",
        "video" => "video",
        _ => "chat",
    };
    let pricing = row.get::<Value, _>("pricing");
    let pricing = (!pricing.is_null()
        && ["input", "output", "per_call"]
            .iter()
            .any(|k| pricing[*k].as_f64().is_some_and(|n| n > 0.0)))
    .then_some(pricing);
    let strategy = row.get::<String, _>("strategy").to_ascii_lowercase();
    let raw_channels = row.get::<Value, _>("channels");
    let providers = providers_allowed(s).await?;
    let mut channels = Vec::new();
    if let Some(items) = raw_channels.as_array() {
        for item in items {
            let target = item["provider"].as_str().unwrap_or("");
            let upstream = item["model"].as_str().unwrap_or("").trim();
            if upstream.is_empty() || upstream.len() > 128 {
                continue;
            }
            let Some((pid, _, base)) = providers
                .iter()
                .find(|(pid, name, base)| provider_matches(base, name, *pid, target))
            else {
                continue;
            };
            let accounts = item["accounts"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            channels.push(Channel {
                route_id: 0,
                priority: 0,
                provider: *pid,
                base: base.clone(),
                upstream: upstream.to_owned(),
                accounts,
            });
        }
    }
    if strategy == "round_robin" && !channels.is_empty() {
        let n = channels.len();
        let start = if session_key.is_empty() {
            s.pool.rr_next(&format!("pub:{}", requested.to_ascii_lowercase()), n)
        } else {
            session::fnv1a(session_key) as usize % n
        };
        channels.rotate_left(start);
    }
    for (i, ch) in channels.iter_mut().enumerate() {
        ch.route_id = (i + 1) as i64;
        ch.priority = if strategy == "round_robin" { 0 } else { i as i32 };
    }
    Ok(Some(Resolution::Found(ResolvedRoute {
        public: requested.to_owned(),
        kind: kind.to_owned(),
        pricing,
        channels,
        published: true,
    })))
}

async fn legacy_routes(s: &App, alias: &str, requested: &str) -> Result<Option<Resolution>> {
    let rows = sqlx::query(
        "SELECT r.id AS route_id,r.priority,r.provider AS provider,r.upstream,p.base
         FROM routes r JOIN providers p ON p.id=r.provider
         WHERE r.alias=$1 AND r.enabled AND p.base=ANY($2)
         ORDER BY r.priority,r.id",
    )
    .bind(alias)
    .bind(&s.bases)
    .fetch_all(&s.db)
    .await?;
    if !rows.is_empty() {
        let channels = rows
            .into_iter()
            .map(|r| Channel {
                route_id: r.get::<i32, _>("route_id") as i64,
                priority: r.get::<i32, _>("priority"),
                provider: r.get::<i32, _>("provider"),
                base: r.get::<String, _>("base"),
                upstream: r.get::<String, _>("upstream"),
                accounts: Vec::new(),
            })
            .collect();
        return Ok(Some(Resolution::Found(ResolvedRoute {
            public: requested.to_owned(),
            kind: "chat".to_owned(),
            pricing: None,
            channels,
            published: false,
        })));
    }
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM routes WHERE alias=$1 AND enabled)")
            .bind(alias)
            .fetch_one(&s.db)
            .await?;
    if exists {
        return Ok(Some(Resolution::Found(ResolvedRoute {
            public: requested.to_owned(),
            kind: "chat".to_owned(),
            pricing: None,
            channels: Vec::new(),
            published: false,
        })));
    }
    Ok(None)
}

async fn bare_model(s: &App, target: &str, requested: &str) -> Result<Resolution> {
    let rows = sqlx::query(
        "SELECT DISTINCT p.id,p.base FROM providers p
         JOIN accounts a ON a.provider=p.id
         JOIN model_catalogs c ON c.account=a.id
         WHERE p.base=ANY($1) AND a.enabled
           AND EXISTS (
             SELECT 1 FROM jsonb_array_elements(CASE WHEN jsonb_typeof(c.models)='array'
                                                     THEN c.models ELSE '[]'::jsonb END) m
             WHERE lower(m->>'id')=lower($2)
           )
         ORDER BY p.id",
    )
    .bind(&s.bases)
    .bind(target)
    .fetch_all(&s.db)
    .await?;
    match rows.len() {
        1 => {
            let r = &rows[0];
            let provider: i32 = r.get("id");
            let base: String = r.get("base");
            Ok(Resolution::Found(ResolvedRoute {
                public: requested.to_owned(),
                kind: "chat".to_owned(),
                pricing: None,
                channels: vec![Channel {
                    route_id: 1,
                    priority: 0,
                    provider,
                    base,
                    upstream: target.to_owned(),
                    accounts: Vec::new(),
                }],
                published: false,
            }))
        }
        n if n > 1 => Ok(Resolution::Ambiguous),
        _ => Ok(Resolution::NotFound),
    }
}

pub async fn resolve(
    s: &App,
    requested: &str,
    cfg: &config::GatewayConfig,
    session_key: &str,
) -> Result<Resolution> {
    let requested = requested.trim();
    if let Some(hit) = published(s, requested, requested, session_key).await? {
        return Ok(hit);
    }
    let mut target = requested.to_owned();
    let mut seen = std::collections::HashSet::new();
    seen.insert(target.clone());
    for _ in 0..4 {
        let Some(next) = cfg.model_aliases.get(&target) else {
            break;
        };
        let next = next.trim();
        if next.is_empty() || next == target {
            break;
        }
        if !seen.insert(next.to_owned()) {
            return Err(Error(400, "模型别名配置存在循环"));
        }
        target = next.to_owned();
    }
    if target != requested
        && let Some(hit) = published(s, &target, requested, session_key).await?
    {
        return Ok(hit);
    }
    if let Some(hit) = legacy_routes(s, &target, requested).await? {
        return Ok(hit);
    }
    if let Some((prefix, model)) = target.split_once(':') {
        let prefix = prefix.trim();
        let model = model.trim();
        if !prefix.is_empty() && !model.is_empty() && model.len() <= 128 {
            let providers = providers_allowed(s).await?;
            if let Some((pid, _, base)) = providers
                .iter()
                .find(|(pid, name, base)| provider_matches(base, name, *pid, prefix))
            {
                return Ok(Resolution::Found(ResolvedRoute {
                    public: requested.to_owned(),
                    kind: "chat".to_owned(),
                    pricing: None,
                    channels: vec![Channel {
                        route_id: 1,
                        priority: 0,
                        provider: *pid,
                        base: base.clone(),
                        upstream: model.to_owned(),
                        accounts: Vec::new(),
                    }],
                    published: false,
                }));
            }
        }
    }
    bare_model(s, &target, requested).await
}

/// Expand the resolved route into one candidate row per available account,
/// keeping channel order and account order stable for the scheduler.
pub async fn candidate_rows(
    s: &App,
    route: &ResolvedRoute,
    allowed_bases: Option<&[String]>,
) -> Result<Vec<PgRow>> {
    let mut rows = Vec::new();
    for ch in &route.channels {
        if let Some(allowed) = allowed_bases
            && !allowed.iter().any(|b| b == &ch.base)
        {
            continue;
        }
        let accounts: Vec<String> = ch.accounts.clone();
        let part = sqlx::query(
            "SELECT a.id,a.name,a.capacity,a.secret,p.base,p.id AS provider,
                    $4::text AS upstream,$5::int AS priority,$3::bigint AS route_id
             FROM accounts a JOIN providers p ON p.id=a.provider
             WHERE a.provider=$1 AND a.enabled AND NOT a.needs_relogin
               AND a.reason IS DISTINCT FROM '额度已达上限'
               AND (a.cooldown IS NULL OR a.cooldown<=now())
               AND (cardinality($2::text[])=0 OR a.upstream_id=ANY($2) OR a.name=ANY($2))
               AND NOT EXISTS (
                   SELECT 1 FROM model_cooldowns mc
                   WHERE mc.account=a.id AND mc.model=$4 AND mc.until>now()
               )
             ORDER BY a.id",
        )
        .bind(ch.provider)
        .bind(&accounts)
        .bind(ch.route_id)
        .bind(&ch.upstream)
        .bind(ch.priority)
        .fetch_all(&s.db)
        .await?;
        rows.extend(part);
    }
    Ok(rows)
}

/// Whether a route still has any enabled account marked quota-exhausted.
pub async fn quota_cooling(
    s: &App,
    route: &ResolvedRoute,
    allowed_bases: Option<&[String]>,
) -> Result<bool> {
    let provider_ids: Vec<i32> = route
        .channels
        .iter()
        .filter(|c| {
            allowed_bases
                .map(|a| a.iter().any(|b| b == &c.base))
                .unwrap_or(true)
        })
        .map(|c| c.provider)
        .collect();
    if provider_ids.is_empty() {
        return Ok(false);
    }
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM accounts WHERE provider=ANY($1) AND enabled
                       AND reason='额度已达上限')",
    )
    .bind(&provider_ids)
    .fetch_one(&s.db)
    .await?;
    Ok(exists)
}
