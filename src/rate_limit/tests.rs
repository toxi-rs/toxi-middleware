//! The layer in front of a real service.

use super::*;
use toxi_core::{Body, Error, ToxiRequest, ToxiResponse};
use tower::{service_fn, Layer, ServiceExt};

fn config(per_minute: u32) -> RateLimitConfig {
    RateLimitConfig { requests_per_minute: per_minute, requests_per_hour: None }
}

fn from(ip: Option<&str>) -> ToxiRequest {
    let mut b = http::Request::builder().uri("/api");
    if let Some(ip) = ip {
        b = b.header("x-forwarded-for", ip);
    }
    b.body(Body::empty()).unwrap()
}

async fn ok(_req: ToxiRequest) -> Result<ToxiResponse, Error> {
    Ok(ToxiResponse::text("ok"))
}

#[tokio::test]
async fn over_the_limit_is_429_with_retry_after() {
    let layer = RateLimitLayer::trusted_header(config(2), "x-forwarded-for");
    let svc = layer.layer(service_fn(ok));
    for _ in 0..2 {
        let res = svc.clone().oneshot(from(Some("203.0.113.7"))).await.unwrap();
        assert_eq!(res.status(), 200);
    }
    let res = svc.clone().oneshot(from(Some("203.0.113.7"))).await.unwrap();
    assert_eq!(res.status(), 429);
    let secs: u64 = res.headers()["retry-after"].to_str().unwrap().parse().unwrap();
    assert!((1..=60).contains(&secs), "{secs}");

    // someone else still gets in
    let res = svc.oneshot(from(Some("198.51.100.2"))).await.unwrap();
    assert_eq!(res.status(), 200);
}

#[tokio::test]
async fn a_closure_picks_the_key() {
    let layer = RateLimitLayer::by_key(config(1), |req| {
        req.headers().get("x-api-key")?.to_str().ok().map(str::to_string)
    });
    let svc = layer.layer(service_fn(ok));
    let with_key = |k: &str| {
        http::Request::builder().header("x-api-key", k).body(Body::empty()).unwrap()
    };
    assert_eq!(svc.clone().oneshot(with_key("a")).await.unwrap().status(), 200);
    assert_eq!(svc.clone().oneshot(with_key("a")).await.unwrap().status(), 429);
    assert_eq!(svc.oneshot(with_key("b")).await.unwrap().status(), 200);
}

#[tokio::test]
async fn a_peer_address_in_extensions_is_the_fallback() {
    let layer = RateLimitLayer::trusted_header(config(1), "x-real-ip");
    let svc = layer.layer(service_fn(ok));
    let peer = |ip: [u8; 4]| {
        let mut req = from(None);
        req.extensions_mut().insert(std::net::SocketAddr::from((ip, 5000)));
        req
    };
    assert_eq!(svc.clone().oneshot(peer([10, 0, 0, 1])).await.unwrap().status(), 200);
    assert_eq!(svc.clone().oneshot(peer([10, 0, 0, 1])).await.unwrap().status(), 429);
    assert_eq!(svc.oneshot(peer([10, 0, 0, 2])).await.unwrap().status(), 200);
}

#[tokio::test]
async fn new_keys_on_the_peer_address_toxi_attaches() {
    let svc = RateLimitLayer::new(config(1)).layer(service_fn(ok));
    let peer = |ip: [u8; 4]| {
        let mut req = from(Some("198.51.100.9"));
        req.extensions_mut()
            .insert(toxi_core::PeerAddr::from(std::net::SocketAddr::from((ip, 5000))));
        req
    };
    // a forwarded header means nothing without trusted_header
    assert_eq!(svc.clone().oneshot(peer([10, 0, 0, 1])).await.unwrap().status(), 200);
    assert_eq!(svc.clone().oneshot(peer([10, 0, 0, 1])).await.unwrap().status(), 429);
    assert_eq!(svc.oneshot(peer([10, 0, 0, 2])).await.unwrap().status(), 200);
}

#[tokio::test]
async fn a_shared_limiter_keeps_scopes_apart() {
    let shared = Arc::new(RateLimiter::new(config(1)));
    let key = |_: &ToxiRequest| Some("me".to_string());
    let a = RateLimitLayer::by_key(config(1), key)
        .with_limiter(shared.clone())
        .scope("a")
        .layer(service_fn(ok));
    let b = RateLimitLayer::by_key(config(1), key)
        .with_limiter(shared)
        .scope("b")
        .layer(service_fn(ok));
    assert_eq!(a.clone().oneshot(from(None)).await.unwrap().status(), 200);
    assert_eq!(b.oneshot(from(None)).await.unwrap().status(), 200);
    assert_eq!(a.oneshot(from(None)).await.unwrap().status(), 429);
}

#[tokio::test]
async fn try_acquire_reports_the_wait() {
    let limiter = RateLimiter::new(config(1));
    assert!(limiter.try_acquire("u", "e").await.is_ok());
    let wait = limiter.try_acquire("u", "e").await.unwrap_err();
    assert!(wait.as_secs() >= 1 && wait.as_secs() <= 60, "{wait:?}");

    let none = RateLimiter::new(config(0));
    assert_eq!(none.try_acquire("u", "e").await.unwrap_err().as_secs(), 60);
}
