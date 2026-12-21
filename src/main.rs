mod admin;
mod catalog;
mod dashboard;
mod providers;
mod proxy;
mod qodercn;
mod secret;
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Request},
    http::{HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use secret::Vault;
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tower_http::services::ServeDir;

struct App {
    started: Instant,
    db: PgPool,
    admin: String,
    logins: Mutex<HashMap<String, admin::Pending>>,
    sessions: Mutex<HashMap<String, Instant>>,
    vault: Vault,
    bases: Vec<String>,
    client: reqwest::Client,
    pool: proxy::Scheduler,
    config: tokio::sync::RwLock<()>,
}
type Shared = Arc<App>;
type Result<T> = std::result::Result<T, Error>;
struct Error(u16, &'static str);
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (
            StatusCode::from_u16(self.0).unwrap(),
            Json(json!({"error":{"message":self.1,"code":self.0}})),
        )
            .into_response()
    }
}
impl From<sqlx::Error> for Error {
    fn from(e: sqlx::Error) -> Self {
        if e.as_database_error()
            .is_some_and(|e| e.is_unique_violation())
        {
            Error(409, "名称、地址或绑定已存在")
        } else {
            Error(503, "数据库请求失败")
        }
    }
}
fn header<'a>(h: &'a HeaderMap, k: &str) -> &'a str {
    h.get(k).and_then(|v| v.to_str().ok()).unwrap_or("")
}
fn test_mode() -> bool {
    std::env::var("MH_TEST").as_deref() == Ok("1")
}
fn host() -> &'static str {
    if test_mode() {
        "127.0.0.1:3418"
    } else {
        "127.0.0.1:3416"
    }
}
async fn local(req: Request, next: Next) -> Response {
    let h = req.headers();
    if header(h, "host") != host()
        || (h.contains_key("origin") && header(h, "origin") != format!("http://{}", host()))
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut res = next.run(req).await;
    for (k, v) in [
        ("cache-control", "no-store"),
        ("x-frame-options", "DENY"),
        ("x-content-type-options", "nosniff"),
        (
            "content-security-policy",
            "default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'",
        ),
    ] {
        res.headers_mut().insert(k, v.parse().unwrap());
    }
    res
}
fn load(file: &str) -> String {
    std::fs::read_to_string(format!(".local/{file}"))
        .expect("run scripts/init-local.sh")
        .trim()
        .to_owned()
}
#[tokio::main(worker_threads = 4)]
async fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let listener = tokio::net::TcpListener::bind(host()).await?;
    let password = load("db.env")
        .lines()
        .find_map(|l| l.strip_prefix("POSTGRES_PASSWORD="))
        .unwrap()
        .to_string();
    let opts = sqlx::postgres::PgConnectOptions::new()
        .host("127.0.0.1")
        .port(15486)
        .username("postgres")
        .database(if test_mode() {
            "modelharbor_test"
        } else {
            "modelharbor"
        })
        .password(&password);
    let db = sqlx::postgres::PgPoolOptions::new()
        .max_connections(10)
        .acquire_timeout(Duration::from_secs(3))
        .connect_with(opts)
        .await?;
    sqlx::raw_sql(include_str!("../migrations/001.sql"))
        .execute(&db)
        .await?;
    sqlx::query("UPDATE requests SET status=598 WHERE status=0")
        .execute(&db)
        .await?;
    let admin = load("admin");
    assert_eq!(admin.len(), 64);
    let mut bases = vec!["http://127.0.0.1:4000/v1".to_string()];
    if let Ok(s) = std::fs::read_to_string(".local/upstreams") {
        for line in s.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let u = reqwest::Url::parse(line)?;
            assert!(
                u.username().is_empty()
                    && u.password().is_none()
                    && u.query().is_none()
                    && u.fragment().is_none()
                    && (u.scheme() == "https"
                        || (u.scheme() == "http" && u.host_str() == Some("127.0.0.1"))),
                "invalid upstream"
            );
            bases.push(line.trim_end_matches('/').to_string());
        }
    }
    if test_mode() {
        bases = vec!["http://127.0.0.1:3419/v1".to_owned()];
    }
    bases.push(qodercn::BASE.into());
    bases.extend(providers::BASES.map(str::to_owned));
    let state = Arc::new(App {
        started: Instant::now(),
        admin,
        db,
        bases,
        sessions: Mutex::default(),
        logins: Mutex::default(),
        config: Default::default(),
        vault: Vault::load(&load("encryption")).expect("invalid vault key"),
        pool: Default::default(),
        client: reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(300))
            .build()?,
    });
    qodercn::backfill(&state);
    catalog::schedule(&state);
    dashboard::schedule(&state);
    let private = Router::new()
        .route("/admin/gateway", post(admin::gateway))
        .route("/admin/dashboard", get(dashboard::overview))
        .route("/admin/quota", post(dashboard::sync))
        .route("/admin/data", get(admin::data))
        .route("/admin/change", post(admin::change))
        .route(
            "/admin/publish",
            post(admin::publish).layer(DefaultBodyLimit::max(1024 * 1024)),
        )
        .route("/admin/authorize", post(admin::device))
        .route("/admin/qodercn", post(admin::device))
        .route("/admin/discover", post(catalog::discover))
        .route("/admin/catalog", post(catalog::cached))
        .route("/admin/logout", post(admin::logout))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            admin::require,
        ));
    let api = Router::new()
        .route("/v1/models", get(proxy::models))
        .route("/v1/chat/completions", post(proxy::chat))
        .layer(DefaultBodyLimit::max(4 * 1024 * 1024));
    let app = private
        .route("/admin/login", post(admin::login))
        .layer(DefaultBodyLimit::max(16384))
        .merge(api)
        .route("/healthz", get(admin::health))
        .with_state(state)
        .fallback_service(ServeDir::new("web/dist"))
        .layer(middleware::from_fn(local));
    println!("ModelHarbor http://{}", host());
    axum::serve(listener, app).await?;
    Ok(())
}
