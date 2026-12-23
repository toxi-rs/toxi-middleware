//! # Toxi Middleware
//!
//! Tower layers for a Toxi application, plus a few helpers that are not
//! layers. The [README](https://github.com/toxi-rs/toxi-middleware) has the
//! stack order and `docs/layers.md` is the per-layer reference.
//!
//! ## Layers
//!
//! These take a `ToxiRequest` and return a `ToxiResponse`, so they compose
//! above a `Router`:
//!
//! | Layer | Module | What it does |
//! |---|---|---|
//! | [`RequestIdLayer`] | [`request_id`] | accepts or mints an id, into extensions as [`RequestId`] and onto the response |
//! | [`LoggerLayer`] | [`logger`] | a line per request: method, path, status, duration, request id |
//! | [`MetricsLayer`] | [`metrics`] | counts and durations into `toxi_utils::GLOBAL_METRICS` |
//! | [`SecurityHeadersLayer`] | [`security_headers`] | CSP, HSTS, `X-Frame-Options` and three more |
//! | [`CsrfLayer`] | [`csrf`] | double submit check on POST, PUT, DELETE and PATCH |
//! | [`CompressLayer`] | [`compression`] | gzip or deflate, by what the client asked for |
//! | [`CacheLayer`] | [`cache`] | stores a response and serves it again, by method, URI and `accept-encoding` |
//!
//! ## Not layers
//!
//! | | Module | What it is |
//! |---|---|---|
//! | [`RateLimiter`] | [`rate_limit`] | a sliding window limiter you call from a handler |
//! | [`TimeoutMiddleware`] | [`timeout`] | wraps a future with a deadline |
//! | [`add_server_header`] | [`server_header`] | sets `Server` and `X-Powered-By` on a response |
//!
//! CORS is `Server::with_cors(CorsConfig)` in toxi-core. The [`CorsLayer`]
//! and [`CompressionLayer`] re-exported here are tower-http's, which work
//! on `http::Request` and cannot wrap a Toxi handler.
//!
//! ## Stacking them
//!
//! [`ServiceBuilder`] applies layers outside in, so the first one listed is
//! the outermost and the last to see the response.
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
//! ## Features
//!
//! `db-rate-limit` brings [`RateLimiter::with_db`] and toxi-db.
//! `tower-http-full` brings every tower-http layer and the
//! [`CompressionLayer`] re-export; without it tower-http is cut down to
//! `cors`. Both are on by default here.

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
pub struct ReadmeExamples;

#[cfg(doctest)]
#[doc = include_str!("../docs/layers.md")]
pub struct LayerReferenceExamples;

/// Re-export commonly used tower-http middleware.
// tower-http's CompressionLayer changes the body type, so it cannot wrap a
// Toxi handler. Kept for use with ServiceBuilder below the framework; `Compress`
// is the one that works in a Toxi stack.
#[cfg(feature = "tower-http-full")]
pub use tower_http::compression::CompressionLayer;
pub use compression::{Compress, CompressLayer};
pub use tower_http::cors::{CorsLayer, Any};

/// Request/response logging middleware.
pub mod logger;

/// Request ID generation and propagation middleware.
pub mod request_id;

/// Security headers injection middleware (X-Frame-Options, CSP, HSTS, etc.).
pub mod security_headers;

/// CSRF protection middleware.
pub mod csrf;

/// Token-bucket rate limiting middleware.
pub mod rate_limit;

/// A deadline you wrap a future in, and a request id helper.
pub mod timeout;

/// Server identification header middleware (`Server: Toxi/x.x.x`).
pub mod server_header;

/// Response caching: a bounded store, a TTL and the rules for what may
/// be kept.
pub mod cache;

/// Metrics collection middleware (request duration, counts).
pub mod metrics;

/// Response compression that works inside a Toxi stack.
pub mod compression;


pub use logger::LoggerLayer;
pub use request_id::{RequestId, RequestIdLayer, RequestIdMiddleware};
pub use security_headers::{SecurityHeadersLayer, SecurityHeadersConfig, FrameOptions};
pub use csrf::{CsrfLayer, CsrfConfig};
pub use rate_limit::{RateLimiter, RateLimitConfig};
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
