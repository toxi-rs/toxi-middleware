//! Compression on chosen routes only.
//!
//! [`Compress`](super::Compress) around a router sees every request, and
//! a router with a tower layer around it does more work per request than
//! one without. When only a few routes return bodies worth compressing,
//! wrap just those: the others pay nothing at all.

use std::sync::Arc;

use http::header::ACCEPT_ENCODING;
use toxi_core::router::{Endpoint, EndpointFuture, EndpointService};
use toxi_core::ToxiRequest;

use super::{negotiate, shrink};

/// [`CompressLayer`](super::CompressLayer) for chosen routes, made with
/// [`CompressLayer::each_route`](super::CompressLayer::each_route). Give it
/// to `Router::route_layer` and it wraps the routes registered after it.
///
/// ```rust
/// use toxi_core::{Response, Result, Router};
/// use toxi_middleware::CompressLayer;
///
/// # async fn health() -> Result<Response> { Ok(Response::text("ok")) }
/// # async fn report() -> Result<Response> { Ok(Response::text("...")) }
/// let mut router = Router::new();
/// router.get("/health", health); // never compressed, no extra work
/// let mut router = router.route_layer(CompressLayer::new().each_route());
/// router.get("/report", report); // compressed when the client asks
/// ```
#[derive(Clone)]
pub struct CompressRoutes {
    pub(super) level: u32,
    pub(super) min_size: usize,
}

impl tower::Layer<EndpointService> for CompressRoutes {
    type Service = CompressEndpoint;

    fn layer(&self, inner: EndpointService) -> CompressEndpoint {
        CompressEndpoint { inner: inner.0, level: self.level, min_size: self.min_size }
    }
}

/// One route with compression around it. See [`CompressRoutes`].
pub struct CompressEndpoint {
    inner: Arc<dyn Endpoint>,
    level: u32,
    min_size: usize,
}

impl Endpoint for CompressEndpoint {
    fn call(&self, req: ToxiRequest) -> EndpointFuture {
        let Some(encoding) = negotiate(req.headers().get(ACCEPT_ENCODING)) else {
            // nothing asked for: the route's own future, untouched
            return self.inner.call(req);
        };
        let future = self.inner.call(req);
        let (level, min_size) = (self.level, self.min_size);
        Box::pin(async move { shrink(future.await?, encoding, level, min_size).await })
    }
}

#[cfg(test)]
mod tests {
    use super::super::CompressLayer;
    use http_body_util::BodyExt;
    use toxi_core::{Response, Result, Router};

    async fn big() -> Result<Response> {
        Ok(Response::text("compress me please ".repeat(200)))
    }

    async fn get(router: &Router, path: &str, gzip: bool) -> toxi_core::ToxiResponse {
        let mut req = http::Request::builder().uri(path);
        if gzip {
            req = req.header("accept-encoding", "gzip");
        }
        router.handle(req.body(toxi_core::types::Body::default()).unwrap()).await.unwrap()
    }

    #[tokio::test]
    async fn only_routes_after_the_layer_are_compressed() {
        let mut router = Router::new();
        router.get("/before", big);
        let mut router = router.route_layer(CompressLayer::new().each_route());
        router.get("/after", big);

        let before = get(&router, "/before", true).await;
        assert!(before.headers().get("content-encoding").is_none());

        let after = get(&router, "/after", true).await;
        assert_eq!(after.headers()["content-encoding"], "gzip");
        let body = after.into_inner().into_body().collect().await.unwrap().to_bytes();
        let mut text = String::new();
        std::io::Read::read_to_string(&mut flate2::read::GzDecoder::new(&body[..]), &mut text).unwrap();
        assert_eq!(text, "compress me please ".repeat(200));

        let plain = get(&router, "/after", false).await;
        assert!(plain.headers().get("content-encoding").is_none());
    }
}
