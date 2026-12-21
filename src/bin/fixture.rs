use axum::{
    Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, State},
    http::{StatusCode, header::CONTENT_TYPE},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use modelharbor::Pool;
use serde::Deserialize;
use std::time::Duration;
#[derive(Clone)]
struct Gateway {
    pool: Pool,
    client: reqwest::Client,
    url: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    stream: bool,
}
async fn upstream(Json(data): Json<Fixture>) -> Response {
    if !data.stream {
        return Json(serde_json::json!({"model":"fixture","choices":[{"message":{"role":"assistant","content":"ok"}}]})).into_response();
    }
    let events = async_stream::stream! {
    for i in 0..8 {
    if i!=0 { tokio::time::sleep(Duration::from_millis(5)).await; }
    yield Ok::<_,std::io::Error>("data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n");
    }
    yield Ok("data: [DONE]\n\n");
    };
    (
        [(CONTENT_TYPE, "text/event-stream")],
        Body::from_stream(events),
    )
        .into_response()
}
async fn proxy(
    State(g): State<Gateway>,
    Json(input): Json<Fixture>,
) -> Result<Response, StatusCode> {
    let lease = g.pool.acquire().ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let mut r = g
        .client
        .post(g.url)
        .header(CONTENT_TYPE, "application/json")
        .body(if input.stream {
            r#"{"stream":true}"#
        } else {
            r#"{"stream":false}"#
        })
        .send()
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    if !r.status().is_success() {
        return Err(StatusCode::BAD_GATEWAY);
    }
    let chunks = async_stream::stream! {
    let _lease=lease;
    while let Some(part)=r.chunk().await.transpose(){yield part;}
    };
    let media = if input.stream {
        "text/event-stream"
    } else {
        "application/json"
    };
    Ok(([(CONTENT_TYPE, media)], Body::from_stream(chunks)).into_response())
}
#[tokio::main(worker_threads = 4)]
async fn main() -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:3417").await?;
    let mock = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/fixture", mock.local_addr()?);
    tokio::spawn(async move {
        axum::serve(mock, Router::new().route("/fixture", post(upstream)))
            .await
            .unwrap()
    });
    let g = Gateway {
        pool: Pool::new(&[32; 8]),
        url,
        client: reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap(),
    };
    let app = Router::new()
        .route("/bench/proxy", post(proxy))
        .route("/bench/direct", post(upstream))
        .route(
            "/healthz",
            get(|State(g): State<Gateway>| async move {
                Json(serde_json::json!({"fixture":true,"active":g.pool.active()}))
            }),
        )
        .layer(DefaultBodyLimit::max(1024))
        .with_state(g);
    println!("ModelHarbor simulation: http://127.0.0.1:3417");
    axum::serve(listener, app).await
}
