//! # Toxi Middleware
//!
//! Ready-made middleware for Toxi apps. Stack the layers with
//! [`ServiceBuilder`] around a `Router`; the first `.layer()` is the
//! outermost.
//!
//! ```rust,no_run
//! use toxi_core::{Request, Response, Result, Router};
//! use toxi_middleware::{
//!     CompressLayer, LoggerLayer, MetricsLayer, RequestIdLayer, ServiceBuilder,
//! };
//!
//! # async fn hello(_req: Request) -> Result<Response> { Ok(Response::text("hi")) }
//! # fn main() {
//! let mut router = Router::new();
//! router.get("/", hello);
//!
//! let service = ServiceBuilder::new()
//!     .layer(RequestIdLayer::new())
//!     .layer(LoggerLayer)
//!     .layer(MetricsLayer)
//!     .layer(CompressLayer::new())
//!     .service(router);
//! # }
//! ```
//!
//! ## Layers
//!
//! | Layer | What it does |
//! |---|---|
//! | [`RequestIdLayer`] | keeps or creates an `x-request-id`, readable as [`RequestId`] |
//! | [`LoggerLayer`] | one log line per request |
//! | [`MetricsLayer`] | request counts and durations into `toxi_utils::GLOBAL_METRICS` |
//! | [`SecurityHeadersLayer`] | CSP, HSTS, `x-frame-options` and more |
//! | [`CsrfLayer`] | CSRF token check on `POST`, `PUT`, `PATCH` and `DELETE`, from a header or a form field; handlers get the token as [`CsrfToken`] |
//! | [`RateLimitLayer`] | per-client rate limit, `429` with `retry-after` |
//! | [`CompressLayer`] | gzip or deflate responses |
//! | [`CacheLayer`] | in-memory response cache |
//!
//! ## Helpers
//!
//! | Helper | What it does |
//! |---|---|
//! | [`RateLimiter`] | the sliding window limiter behind `RateLimitLayer`, to call from a handler |
//! | [`TimeoutMiddleware`] | a deadline for any future |
//! | [`add_server_header`] | sets `server` and `x-powered-by` |
//!
//! For CORS use `Server::with_cors(CorsConfig)` from toxi-core, or the
//! re-exported tower-http [`CorsLayer`]. tower-http layers, including the
//! re-exported `CompressionLayer`, wrap a `Router` directly and stack with
//! the layers here in any order: every layer in this crate answers
//! `http::Response<Body>`, which is what tower-http expects underneath it.
//!
//! ## Features
//!
//! Both on by default. `db-rate-limit` adds [`RateLimiter::with_db`].
//! `tower-http-full` adds every tower-http layer and the
//! `CompressionLayer` re-export.

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
pub struct ReadmeExamples;

#[cfg(doctest)]
#[doc = include_str!("../docs/layers.md")]
pub struct LayerReferenceExamples;

/// tower-http's compression layer, for plain `http` services. In a Toxi
/// stack use [`CompressLayer`].
#[cfg(feature = "tower-http-full")]
pub use tower_http::compression::CompressionLayer;
pub use compression::{Compress, CompressEndpoint, CompressLayer, CompressRoutes};
pub use tower_http::cors::{CorsLayer, Any};

/// Request/response logging middleware.
pub mod logger;

/// Request ID generation and propagation middleware.
pub mod request_id;

/// Security headers injection middleware (X-Frame-Options, CSP, HSTS, etc.).
pub mod security_headers;

/// CSRF protection middleware.
pub mod csrf;

/// Sliding window rate limiting, as a layer or called directly.
pub mod rate_limit;

/// A deadline you wrap a future in, and a request id helper.
pub mod timeout;

/// Server identification header middleware (`Server: Toxi/x.x.x`).
pub mod server_header;

/// Response caching: a bounded store, a TTL and the rules for what may
/// be kept.
#[allow(rustdoc::redundant_explicit_links)]
pub mod cache;

/// Metrics collection middleware (request duration, counts).
pub mod metrics;

/// Response compression that works inside a Toxi stack.
pub mod compression;

mod error_response;


pub use logger::LoggerLayer;
pub use request_id::{RequestId, RequestIdLayer, RequestIdMiddleware};
pub use security_headers::{SecurityHeadersLayer, SecurityHeadersConfig, FrameOptions};
pub use csrf::{CsrfLayer, CsrfConfig, CsrfToken};
pub use rate_limit::{RateLimiter, RateLimitConfig, RateLimitLayer};
pub use timeout::{TimeoutMiddleware, TimeoutError};
pub use server_header::add_server_header;
pub use cache::{CacheLayer, CacheMiddleware, CacheConfig, CacheLayerBuilder};
pub use metrics::{Metrics, MetricsLayer};

/// Re-export [`ServiceBuilder`] for convenient middleware stacking.
pub use tower::ServiceBuilder;

/// Re-export the `tower` crate for service and layer traits.
pub use tower;

/// Re-export the `tower-http` crate for HTTP-specific middleware.
pub use tower_http;
