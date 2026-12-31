# toxi-middleware

Ready-made middleware for Toxi apps: request ids, access logs, metrics,
security headers, CSRF protection, compression, response caching, rate
limiting and timeouts. Stack the layers with `ServiceBuilder` around a
`Router`.

```toml
[dependencies]
toxi-middleware = "4"
```

If you use the `toxi` crate, this comes with it as `toxi::middleware`, and
`LoggerLayer`, `CorsLayer`, `CacheLayer`, `MetricsLayer` and
`RequestIdLayer` are in the prelude.

## Quick start

```rust,no_run
use toxi_core::{CorsConfig, Request, Response, Result, Router, Server};
use toxi_middleware::{CompressLayer, LoggerLayer, RequestIdLayer, ServiceBuilder};

async fn hello(_req: Request) -> Result<Response> {
    Ok(Response::text("hi"))
}

#[tokio::main]
async fn main() -> Result<()> {
    let mut router = Router::new();
    router.get("/", hello);

    let service = ServiceBuilder::new()
        .layer(RequestIdLayer::new())
        .layer(LoggerLayer)
        .layer(CompressLayer::new())
        .service(router);

    Server::new(service)
        .with_cors(CorsConfig::permissive())
        .listen("127.0.0.1:3000")
        .await
}
```

## What is in the box

| Layer | What it does |
|---|---|
| `RequestIdLayer` | keeps the caller's `x-request-id` or makes a new one, and echoes it on the response |
| `LoggerLayer` | logs one line per request: method, path, status, duration, request id |
| `MetricsLayer` | records request counts and durations for `toxi_utils::render_prometheus()` |
| `SecurityHeadersLayer` | sets CSP, HSTS, `x-frame-options` and other security headers |
| `CsrfLayer` | checks a CSRF token on `POST`, `PUT`, `PATCH` and `DELETE`, sent in a header or a form field |
| `RateLimitLayer` | limits requests per client and answers `429` with `retry-after` |
| `CompressLayer` | gzip or deflate, whichever the client asked for |
| `CacheLayer` | stores successful responses in memory and serves them again |

And three helpers that are not layers:

| Helper | What it does |
|---|---|
| `RateLimiter` | the limiter behind `RateLimitLayer`, to call from a handler yourself |
| `TimeoutMiddleware` | puts a deadline on any future |
| `add_server_header` | sets `server` and `x-powered-by` on a response |

For CORS, use `Server::with_cors(CorsConfig)` from toxi-core, or the
re-exported tower-http `CorsLayer`. tower-http layers, `CorsLayer` and
`CompressionLayer` included, wrap a `Router` directly and mix with the
layers here in any order:

```rust
use toxi_core::{Request, Response, Result, Router};
use toxi_middleware::{CorsLayer, LoggerLayer, RequestIdLayer, ServiceBuilder};

# async fn hello(_req: Request) -> Result<Response> { Ok(Response::text("hi")) }
let mut router = Router::new();
router.get("/", hello);

let app = ServiceBuilder::new()
    .layer(CorsLayer::permissive())
    .layer(RequestIdLayer::new())
    .layer(LoggerLayer)
    .service(router);
# let _ = app;
```

Every layer here answers `http::Response<Body>` and takes any service
whose response is a `Response` or an `http::Response`, so either can sit
on the other.

## A full stack, in order

The first `.layer()` is the outermost. This order works well:

```rust,no_run
# use toxi_core::{Request, Response, Result, Router};
use toxi_middleware::{
    CacheConfig, CacheLayer, CompressLayer, CsrfLayer, LoggerLayer, MetricsLayer,
    RequestIdLayer, SecurityHeadersLayer, ServiceBuilder,
};
# async fn hello(_req: Request) -> Result<Response> { Ok(Response::text("hi")) }
# fn main() {
# let mut router = Router::new();
# router.get("/", hello);
let service = ServiceBuilder::new()
    .layer(RequestIdLayer::new())
    .layer(LoggerLayer)
    .layer(MetricsLayer)
    .layer(SecurityHeadersLayer::with_defaults())
    .layer(CsrfLayer::with_defaults())
    .layer(CacheLayer::new(CacheConfig::default()))
    .layer(CompressLayer::new())
    .service(router);
# }
```

- `RequestIdLayer` goes above `LoggerLayer`, or log lines have no `rid=`.
- `RequestIdLayer` and `SecurityHeadersLayer` turn an error from any layer
  or handler below them into its error response and add their headers to
  it, so keep them above anything that can reject (auth, CSRF, rate
  limits).
- `CacheLayer` goes below `CsrfLayer` and anything else that must run on
  every request, because a cache hit returns straight away.
- `CompressLayer` goes last, so it compresses the handler's body.

## Common tasks

### Read the request id in a handler

```rust
use toxi_core::{Request, Response, Result};
use toxi_middleware::RequestId;

async fn whoami(req: Request) -> Result<Response> {
    let id = req
        .extensions()
        .get::<RequestId>()
        .map(RequestId::as_str)
        .unwrap_or("none");

    Ok(Response::text(format!("request {id}")))
}
# fn main() {}
```

An incoming `x-request-id` is kept if it is 1 to 128 visible ASCII
characters with no `"` or `\`. Otherwise a new UUID is used.

### Rate limit a group of routes

```rust
use toxi_core::{Request, Response, Result, Router};
use toxi_middleware::{RateLimitConfig, RateLimitLayer, ServiceBuilder};

# async fn list(_req: Request) -> Result<Response> { Ok(Response::text("[]")) }
# fn main() {
let mut api = Router::new();
api.get("/orders", list);

// behind a proxy that sets x-real-ip to the client address
let service = ServiceBuilder::new()
    .layer(RateLimitLayer::trusted_header(
        RateLimitConfig { requests_per_minute: 60, requests_per_hour: Some(1000) },
        "x-real-ip",
    ))
    .service(api);
# let _ = service;
# }
```

A client over the limit gets `429 Too Many Requests` with `retry-after`
in seconds. Only name a header your proxy always sets; clients can send
any header. To limit by something else, such as an API key, use
`RateLimitLayer::by_key(config, |req| ...)`. When clients reach the server
directly, with no proxy in front, `RateLimitLayer::new(config)` limits per
client IP, taken from the connection. A header or key that is missing
falls back to that address too.

### Rate limit inside a handler

```rust
use std::sync::LazyLock;
use toxi_core::{Error, Request, Response, Result};
use toxi_middleware::{RateLimitConfig, RateLimiter};

static LIMITER: LazyLock<RateLimiter> = LazyLock::new(|| {
    RateLimiter::new(RateLimitConfig {
        requests_per_minute: 30,
        requests_per_hour: Some(500),
    })
});

async fn create_order(req: Request) -> Result<Response> {
    let caller = req
        .headers()
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("anonymous");

    if !LIMITER.check(caller, "create_order").await {
        return Err(Error::RateLimited("slow down".into()));
    }
    Ok(Response::text("created"))
}
# fn main() {}
```

`check` counts the request when it allows it, so call it once per request.
Use `get_remaining` to look without counting. Pass a route name as the
second argument, not the URL path, or every distinct URL gets its own
allowance.

### Security headers

```rust
use toxi_middleware::{FrameOptions, SecurityHeadersConfig, SecurityHeadersLayer};

let _defaults = SecurityHeadersLayer::with_defaults();

let _custom = SecurityHeadersLayer::new(SecurityHeadersConfig {
    csp: Some("default-src 'self'; img-src https:".to_string()),
    frame_options: FrameOptions::Deny,
    ..SecurityHeadersConfig::default()
});
```

### CSRF protection

```rust
use toxi_middleware::{CsrfConfig, CsrfLayer};

let _layer = CsrfLayer::new(CsrfConfig {
    exempt_paths: vec!["/webhooks/".to_string()],
    ..CsrfConfig::default()
});
```

The layer sets a `csrf_token` cookie, and unsafe requests must send the
same value back, in an `x-csrf-token` header or a `csrf_token` form field.
The cookie is `HttpOnly`, so the page gets the token from the server: a
handler takes a `CsrfToken` and renders it into the form.

```rust
use toxi_core::{Response, Result};
use toxi_middleware::CsrfToken;

async fn edit_profile(csrf: CsrfToken) -> Result<Response> {
    Ok(Response::html(format!(
        r#"<form method="post" action="/profile">{}<input name="bio"><button>Save</button></form>"#,
        csrf.hidden_input()
    )))
}
# fn main() {}
```

For `fetch`, put `csrf.as_str()` in a meta tag and send it in the
`x-csrf-token` header. Plain and multipart forms both work.

### Response caching

```rust
use std::time::Duration;
use toxi_middleware::CacheLayer;

let _layer = CacheLayer::builder()
    .max_entries(5_000)
    .max_bytes(32 * 1024 * 1024)
    .default_ttl(Duration::from_secs(60))
    .build();
```

Only successful `GET` responses are cached by default. Responses with
`set-cookie`, `cache-control: private` or `no-store`, or a streamed body
are never stored. A cached response carries `x-cache: HIT` and `age`.

### Put a deadline on a slow call

```rust
use std::time::Duration;
use toxi_middleware::{TimeoutError, TimeoutMiddleware};

# #[tokio::main(flavor = "current_thread")] async fn main() {
let deadline = TimeoutMiddleware::new(Duration::from_millis(250));

match deadline.wrap(async { 42 }).await {
    Ok(n) => assert_eq!(n, 42),
    Err(TimeoutError::Elapsed) => unreachable!(),
}
# }
```

## Feature flags

Both are on by default.

| Feature | Adds |
|---|---|
| `db-rate-limit` | `RateLimiter::with_db`, which also records counts in a database table (pulls in toxi-db) |
| `tower-http-full` | every tower-http layer, and the `CompressionLayer` re-export |

```toml
# just the Toxi layers, without toxi-db or the full tower-http
toxi-middleware = { version = "4", default-features = false }
```

## More

[docs/layers.md](https://github.com/toxi-rs/toxi-middleware/blob/main/docs/layers.md) covers every layer in detail: each setting,
its default, and the headers it reads and writes.

[Docs](https://rust-toxi.dev/docs/toxi-middleware) ·
[Repo](https://github.com/toxi-rs/toxi-middleware) ·
[Changelog](https://github.com/toxi-rs/toxi-middleware/blob/main/CHANGELOG.md)
