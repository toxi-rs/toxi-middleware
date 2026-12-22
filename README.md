# toxi-middleware

Tower layers for a Toxi app: CORS, logging, compression, rate limiting,
CSRF, security headers, timeouts, request ids, response caching and metrics.

```toml
[dependencies]
toxi-middleware = "4"
```

Through the facade these come with the framework; `CorsLayer`,
`LoggerLayer`, `CacheLayer` and `MetricsLayer` are in the prelude.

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

[`docs/layers.md`](docs/layers.md) is the per-layer reference: every config
field, every default, and what each layer puts on the wire. This page is the
map.

## Which layers go where

A Toxi service is `ToxiRequest -> ToxiResponse`, not `http::Request ->
http::Response`, so only layers written against those types compose into the
stack. These are those:

| Layer | What it does |
|---|---|
| `RequestIdLayer` | accepts or mints an id, puts it in extensions and on the response |
| `LoggerLayer` | one line per request with method, path, status, duration and the id |
| `MetricsLayer` | feeds `toxi_utils::GLOBAL_METRICS` with counts and durations |
| `SecurityHeadersLayer` | CSP, HSTS, `X-Frame-Options` and three more |
| `CsrfLayer` | double submit check on state-changing methods |
| `CompressLayer` | gzip or deflate, by what the client asked for |
| `CacheLayer` | carries a cache configuration through the stack |

And these are not layers at all:

| | |
|---|---|
| `RateLimiter` | an object you call from a handler, not a layer |
| `TimeoutMiddleware` | wraps a future, not a service |
| `add_server_header` | a function you apply to a response |

tower-http's layers are not in either list. `CorsLayer` and
`CompressionLayer` are re-exported here for use below the framework, but
handing either to `ServiceBuilder` above a `Router` will not type-check. For
CORS use `Server::with_cors(CorsConfig)`. For compression use `Compress` and
`CompressLayer` from this crate, which do wrap a Toxi handler.

## Order

`ServiceBuilder` applies layers outside in: the first `.layer()` is the
outermost, and it is the last to see the response. This order works:

```rust,no_run
# use toxi_core::{Request, Response, Result, Router};
use toxi_middleware::{
    CompressLayer, CsrfLayer, LoggerLayer, MetricsLayer, RequestIdLayer,
    SecurityHeadersLayer, ServiceBuilder,
};
# async fn hello(_req: Request) -> Result<Response> { Ok(Response::text("hi")) }
# fn main() {
# let mut router = Router::new();
# router.get("/", hello);
let service = ServiceBuilder::new()
    .layer(RequestIdLayer::new())           // 1. outermost
    .layer(LoggerLayer)                     // 2.
    .layer(MetricsLayer)                    // 3.
    .layer(SecurityHeadersLayer::with_defaults())  // 4.
    .layer(CsrfLayer::with_defaults())      // 5.
    .layer(CompressLayer::new())            // 6. innermost
    .service(router);
# }
```

Why that order:

1. **`RequestIdLayer` first.** It puts the id in extensions on the way in,
   so everything underneath can read it. `LoggerLayer` only prints `rid=` if
   the id is already there, which means request id has to be outside it.
2. **`LoggerLayer` next,** so the duration it measures includes every layer
   below it and so a request rejected further in is still logged.
3. **`MetricsLayer`** inside the logger for the same reason, and because its
   concurrency gauge should count a request for as long as it is being
   worked on.
4. **`SecurityHeadersLayer`** above anything that rejects, so the headers go
   on an error response too.
5. **`CsrfLayer`** last of the gates: it returns `Err` before calling
   inwards, and everything outside it has already started its timer.
6. **`CompressLayer` innermost,** so it compresses the handler's body and
   the layers above it still see headers they can add to. A layer that
   rewrites the body after compression would be writing into a gzip stream.

Two layers do not fit anywhere in that list:

- **`CacheLayer` has to be outermost,** or not in the stack at all. Its
  service is not `Clone`, and every other layer here requires a `Clone`
  inner service, so nothing can wrap it.
- **CORS is not in the stack.** `Server::with_cors(CorsConfig)` applies it
  around the whole service.

## Features

Both are on by default on this crate.

| Feature | Brings |
|---|---|
| `db-rate-limit` | `RateLimiter::with_db`, which needs toxi-db |
| `tower-http-full` | every tower-http layer, and the `CompressionLayer` re-export |

Without `tower-http-full`, tower-http is cut down to its `cors` feature, so
`CorsLayer` and `Any` are still there and `CompressionLayer` is not. Without
`db-rate-limit` the rate limiter is in-memory only and toxi-db, with sqlx
and its drivers, leaves the build.

On the facade, `tower-http-full` is opt in and `db-rate-limit` comes with
`database`.

```toml
# just the Toxi layers, no tower-http beyond cors, no sqlx
toxi-middleware = { version = "4", default-features = false }
```

## The request id is a `RequestId`, not a `String`

`RequestIdLayer` puts the id into `http::Extensions` as
`RequestId(String)`. Extensions are a map keyed by type, so there is exactly
one slot for any given type and a bare `String` in there would be the same
slot every other layer's `String` uses. Ask for the newtype:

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

`RequestId` is `Clone`, `Debug`, `Display`, `PartialEq`, `Eq` and `Hash`, so
it goes into a log line or a map key without unwrapping.

An inbound `x-request-id` is kept when it is at most 128 bytes of visible
ASCII with no `"` and no `\`. Anything else, including an empty header, is
replaced with a fresh UUIDv4 rather than truncated: a prefix of somebody
else's id is worse than a new one. Whichever it ends up being, the same
value goes back out in the response's `x-request-id`.

## Rate limiting

`RateLimiter` is an object, not a layer. You hold one and call it:

```rust
use toxi_middleware::{RateLimitConfig, RateLimiter};

# #[tokio::main(flavor = "current_thread")] async fn main() {
let limiter = RateLimiter::new(RateLimitConfig {
    requests_per_minute: 2,
    requests_per_hour: Some(100),
});

assert!(limiter.check("203.0.113.9", "list_users").await);
assert!(limiter.check("203.0.113.9", "list_users").await);
assert!(!limiter.check("203.0.113.9", "list_users").await);

assert_eq!(limiter.get_remaining("203.0.113.9", "list_users").await, 0);
// a different caller is unaffected
assert!(limiter.check("198.51.100.4", "list_users").await);
# }
```

**`check` wants the route, not the path.** The key is
`identifier:endpoint`, so `check(ip, "/users/4192")` and
`check(ip, "/users/4193")` are two different buckets and a caller gets a
fresh allowance for every URL they invent. Pass the route pattern, or a name
you chose, and ids stay out of the key.

`check` records the request when it allows it, so call it once per request.
It is the deciding call and the recording call at the same time.

The window is sliding, counted from timestamps rather than reset on a clock
boundary: `requests_per_minute` looks back 60 seconds and
`requests_per_hour`, if set, looks back 3600.

Keys live in 16 sharded maps, so two callers that hash to different shards
never block each other. A shard past 4096 keys is swept on the next request,
dropping keys whose timestamps are all over an hour old. That bounds the map
in time, not in size, so a scanner producing fresh keys can still grow a
shard for an hour, and each sweep is an O(shard) pass under the write lock.
`cleanup()` does the same across every shard and is yours to call on a
timer.

With `db-rate-limit`, `RateLimiter::with_db` also writes a per minute
counter row to a `rate_limits` table. That write is spawned and not awaited:
the decision is always the in-memory one, and the table is a record rather
than the source of truth.

## Metrics

`MetricsLayer` feeds `toxi_utils::GLOBAL_METRICS`, keyed on the request
path, and `toxi_utils::render_prometheus()` renders it. The path is
whatever the caller asked for, so the key is attacker controlled; the
registry holds at most 1024 distinct keys and counts the rest under
`<other>`, which is why this crate needs toxi-utils 4. See
[toxi-utils](https://github.com/toxi-rs/toxi-utils) for the shape of what
comes out.

## 4.0.0

The request id lands in `http::Extensions` as `RequestId` rather than as a
bare `String`, `RateLimiter::with_db` is behind `db-rate-limit`, and the
tower-http layers past `cors` are behind `tower-http-full`. See
[CHANGELOG.md](CHANGELOG.md).

[Docs](https://rust-toxi.dev/docs/toxi-middleware) ·
[Layer reference](docs/layers.md) ·
[Repo](https://github.com/toxi-rs/toxi-middleware) ·
[Changelog](https://github.com/toxi-rs/toxi-middleware/blob/main/CHANGELOG.md)
