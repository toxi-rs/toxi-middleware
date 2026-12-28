//! A rejection from further in has to come out with the same headers as
//! any other response.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use toxi_core::{Error, ToxiRequest, ToxiResponse};
use toxi_middleware::{RequestIdLayer, SecurityHeadersLayer, ServiceBuilder};
use tower::{Service, ServiceExt};

#[derive(Clone)]
struct Fails(fn() -> Error);

impl Service<ToxiRequest> for Fails {
    type Response = ToxiResponse;
    type Error = Error;
    type Future = Pin<Box<dyn Future<Output = Result<ToxiResponse, Error>> + Send>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, _req: ToxiRequest) -> Self::Future {
        let err = (self.0)();
        Box::pin(async move { Err(err) })
    }
}

fn request(id: Option<&str>) -> ToxiRequest {
    let mut b = http::Request::builder().uri("/private");
    if let Some(id) = id {
        b = b.header("x-request-id", id);
    }
    b.body(toxi_core::Body::empty()).unwrap()
}

#[tokio::test]
async fn a_rejected_request_still_gets_its_request_id() {
    let svc = ServiceBuilder::new()
        .layer(RequestIdLayer::new())
        .service(Fails(|| Error::Unauthorized("no".into())));
    let res = svc.oneshot(request(Some("trace-1"))).await.expect("an error response");
    assert_eq!(res.status(), 401);
    assert_eq!(res.headers()["x-request-id"], "trace-1");
}

#[tokio::test]
async fn a_rejected_request_still_gets_security_headers() {
    let svc = ServiceBuilder::new()
        .layer(SecurityHeadersLayer::with_defaults())
        .service(Fails(|| Error::Forbidden("no".into())));
    let res = svc.oneshot(request(None)).await.expect("an error response");
    assert_eq!(res.status(), 403);
    assert_eq!(res.headers()["x-content-type-options"], "nosniff");
    assert!(res.headers().contains_key("content-security-policy"));
}

#[tokio::test]
async fn a_server_error_keeps_its_status_and_body_shape() {
    use toxi_core::BodyExt;

    let svc = ServiceBuilder::new()
        .layer(RequestIdLayer::new())
        .layer(SecurityHeadersLayer::with_defaults())
        .service(Fails(|| Error::InternalServerError("db down".into())));
    let res = svc.oneshot(request(None)).await.expect("an error response");
    assert_eq!(res.status(), 500);
    assert!(res.headers().contains_key("x-request-id"));
    assert!(res.headers().contains_key("strict-transport-security"));
    let body = res.into_inner().into_body().collect().await.unwrap().to_bytes();
    let expected = toxi_core::error::error_body(&Error::InternalServerError("db down".into()));
    assert_eq!(body.as_ref(), expected.as_slice());
}
