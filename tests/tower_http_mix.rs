//! tower-http and this crate's layers in one stack around a Router.
#![cfg(feature = "tower-http-full")]

use toxi_core::{BodyExt, Response, Result, Router};
use toxi_middleware::tower::ServiceExt;
use toxi_middleware::{CompressionLayer, CorsLayer, LoggerLayer, RequestIdLayer, ServiceBuilder};

async fn big() -> Result<Response> {
    Ok(Response::text("toxi ".repeat(800)))
}

#[tokio::test]
async fn tower_http_above_and_below_toxi_layers() {
    let mut router = Router::new();
    router.get("/", big);
    let app = ServiceBuilder::new()
        .layer(CorsLayer::permissive())
        .layer(RequestIdLayer::new())
        .layer(CompressionLayer::new())
        .layer(LoggerLayer)
        .service(router);

    let req = http::Request::builder()
        .uri("/")
        .header("accept-encoding", "gzip")
        .header("origin", "https://a.example")
        .body(toxi_core::Body::empty())
        .unwrap();
    let res = app.oneshot(req).await.unwrap();
    assert_eq!(res.headers()["content-encoding"], "gzip");
    assert_eq!(res.headers()["access-control-allow-origin"], "*");
    assert!(res.headers().contains_key("x-request-id"));
    let body = res.into_body().collect().await.unwrap().to_bytes();
    assert!(body.len() < 400, "{}", body.len());
}
