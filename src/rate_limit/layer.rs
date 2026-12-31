//! [`RateLimiter`] as a layer, so one limit covers every route it wraps.

use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use http::{HeaderName, HeaderValue};
use toxi_core::{Error, PeerAddr, ToxiRequest};
use tower::{Layer, Service};

use super::{RateLimitConfig, RateLimiter};

type KeyFn = Arc<dyn Fn(&ToxiRequest) -> Option<String> + Send + Sync>;

/// Rate limits every route under it, per client.
///
/// A caller over the limit gets `429 Too Many Requests` with a
/// `retry-after` header in seconds, and the handler does not run. Every
/// route under one layer shares one allowance per client.
///
/// Who counts as one client is up to you:
///
/// - [`RateLimitLayer::new`] keys on the address of the connection, the
///   [`PeerAddr`](toxi_core::PeerAddr) Toxi's server puts on every
///   request. Right when clients reach the server directly.
/// - [`RateLimitLayer::trusted_header`] takes the client IP from a header
///   your reverse proxy sets, such as `x-real-ip` or `x-forwarded-for`
///   (the last address in the list, the one your proxy added).
/// - [`RateLimitLayer::by_key`] takes any closure over the request: an API
///   key, a user id from a session, a tenant.
///
/// When the header or closure gives no key, the connection's address is
/// used instead. Behind a proxy that address is the proxy's, so every
/// request without the header shares the proxy's allowance. All requests
/// over unix sockets share one allowance too. Only trust a header your
/// proxy always overwrites; a client can send any header it likes.
///
/// ```rust
/// use toxi_middleware::{RateLimitConfig, RateLimitLayer, ServiceBuilder};
/// # use toxi_core::{Request, Response, Result, Router};
/// # async fn hello(_req: Request) -> Result<Response> { Ok(Response::text("hi")) }
///
/// let mut router = Router::new();
/// router.get("/", hello);
///
/// let service = ServiceBuilder::new()
///     .layer(RateLimitLayer::new(RateLimitConfig {
///         requests_per_minute: 120,
///         requests_per_hour: None,
///     }))
///     .service(router);
/// # let _ = service;
/// ```
#[derive(Clone)]
pub struct RateLimitLayer {
    limiter: Arc<RateLimiter>,
    key: KeyFn,
    scope: Arc<str>,
}

impl RateLimitLayer {
    /// Limit per client address: the IP of the connection the request came
    /// in on. Use this when clients connect to the server directly; behind
    /// a proxy, use [`trusted_header`](Self::trusted_header).
    pub fn new(config: RateLimitConfig) -> Self {
        Self::by_key(config, |_| None)
    }

    /// Limit per client IP, read from `header`.
    ///
    /// For a list such as `x-forwarded-for` the last entry is used. A port
    /// after the address is ignored, and a value that is not an IP address
    /// counts as no key.
    ///
    /// # Panics
    ///
    /// If `header` is not a valid header name.
    pub fn trusted_header(config: RateLimitConfig, header: &str) -> Self {
        let name = HeaderName::from_bytes(header.as_bytes()).expect("a valid header name");
        Self::by_key(config, move |req| client_ip(req.headers().get(&name)?))
    }

    /// Limit per whatever `key` returns for a request. `None` falls back
    /// as described on the type.
    pub fn by_key<F>(config: RateLimitConfig, key: F) -> Self
    where
        F: Fn(&ToxiRequest) -> Option<String> + Send + Sync + 'static,
    {
        Self {
            limiter: Arc::new(RateLimiter::new(config)),
            key: Arc::new(key),
            scope: Arc::from(""),
        }
    }

    /// Count against `limiter` instead of the layer's own, for a limiter
    /// built with [`RateLimiter::with_db`] or one shared with handlers.
    pub fn with_limiter(mut self, limiter: Arc<RateLimiter>) -> Self {
        self.limiter = limiter;
        self
    }

    /// The name this layer counts under, so two layers sharing one limiter
    /// keep separate allowances. Empty by default.
    pub fn scope(mut self, scope: &str) -> Self {
        self.scope = Arc::from(scope);
        self
    }

    fn key_for(&self, req: &ToxiRequest) -> String {
        (self.key)(req)
            .or_else(|| req.extensions().get::<PeerAddr>().map(peer_key))
            .or_else(|| req.extensions().get::<SocketAddr>().map(|a| a.ip().to_string()))
            .unwrap_or_else(|| "unknown".to_string())
    }
}

fn peer_key(peer: &PeerAddr) -> String {
    match peer.ip() {
        Some(ip) => ip.to_string(),
        None => "unix".to_string(),
    }
}

/// The client address in a proxy header: the last entry of a list, with
/// any port dropped.
fn client_ip(value: &HeaderValue) -> Option<String> {
    let last = value.to_str().ok()?.rsplit(',').next()?.trim();
    let ip = last
        .parse::<IpAddr>()
        .ok()
        .or_else(|| last.parse::<SocketAddr>().ok().map(|a| a.ip()))?;
    Some(ip.to_string())
}

impl<S> Layer<S> for RateLimitLayer {
    type Service = RateLimitService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        RateLimitService { inner, layer: self.clone() }
    }
}

/// The service [`RateLimitLayer`] wraps around yours.
#[derive(Clone)]
pub struct RateLimitService<S> {
    inner: S,
    layer: RateLimitLayer,
}

impl<S> Service<ToxiRequest> for RateLimitService<S>
where
    S: Service<ToxiRequest> + Clone + Send + 'static,
    S::Future: Send + 'static,
    S::Response: toxi_core::service::IntoServiceResponse,
    S::Error: Into<toxi_core::service::BoxError> + 'static,
{
    type Response = toxi_core::service::HttpResponse;
    type Error = Error;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx).map_err(toxi_core::service::into_error)
    }

    fn call(&mut self, req: ToxiRequest) -> Self::Future {
        let key = self.layer.key_for(&req);
        let limiter = self.layer.limiter.clone();
        let scope = self.layer.scope.clone();
        let mut inner = self.inner.clone();

        Box::pin(async move {
            if let Err(wait) = limiter.try_acquire(&key, &scope).await {
                let refused = Error::RateLimited("too many requests".to_string());
                let mut res = crate::error_response::into_response(refused).into_inner();
                res.headers_mut()
                    .insert(http::header::RETRY_AFTER, HeaderValue::from(wait.as_secs().max(1)));
                return Ok(res);
            }
            crate::error_response::outgoing(toxi_core::service::normalize(inner.call(req))).await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(s: &str) -> HeaderValue {
        HeaderValue::from_str(s).unwrap()
    }

    #[test]
    fn the_last_forwarded_address_is_the_client() {
        assert_eq!(client_ip(&value("10.0.0.1, 203.0.113.7")).as_deref(), Some("203.0.113.7"));
        assert_eq!(client_ip(&value("203.0.113.7:4431")).as_deref(), Some("203.0.113.7"));
        assert_eq!(client_ip(&value("[2001:db8::1]:443")).as_deref(), Some("2001:db8::1"));
        assert_eq!(client_ip(&value("not-an-ip")), None);
    }
}
