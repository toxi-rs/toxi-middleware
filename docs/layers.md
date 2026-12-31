# Layer reference

Every layer and helper in toxi-middleware: how to set it up, its defaults,
and what it does to requests and responses. The [README](../README.md) has
the quick start and the recommended stack order.

---

## `RequestIdLayer`

```rust
use toxi_middleware::RequestIdLayer;

let _layer = RequestIdLayer::new();
```

No settings. The header is `x-request-id`, in and out.

- If the request has an `x-request-id` of 1 to 128 visible ASCII
  characters, with no `"` or `\`, it is kept. Anything else is replaced with
  a new UUIDv4.
- The id is stored in the request extensions as `RequestId`.
- The same id is set as `x-request-id` on the response.
- An error from a layer or handler below is turned into its error
  response here, the same one the server would send, so a 401 or a 500
  carries the id too. A 5xx is logged with its cause at `error` level,
  since the server now sees a response rather than an error.

```rust
use toxi_core::{Request, Response, Result};
use toxi_middleware::RequestId;

async fn handler(req: Request) -> Result<Response> {
    let id = req.extensions().get::<RequestId>().map(RequestId::as_str);
    Ok(Response::text(id.unwrap_or("none").to_string()))
}
# fn main() {}
```

`RequestId` implements `Clone`, `Debug`, `Display`, `PartialEq`, `Eq` and
`Hash`, and `as_str()` gives you the text.

---

## `LoggerLayer`

```rust
use toxi_middleware::LoggerLayer;

let _layer = LoggerLayer;
```

Writes one line per request through the `log` crate at `Info` level, so you
need a logger installed (for example `env_logger`) to see it:

```text
GET /users 200 (4ms) rid=0cced0f1-cb46-4746-97e8-59aa5e4c952f
```

When the handler returns an error, the line shows the error's status and
message:

```text
POST /users 400 Bad request: name is required (1ms) rid=...
```

The `rid=` part appears only when `RequestIdLayer` is above this layer.

---

## `MetricsLayer`

```rust
use toxi_middleware::MetricsLayer;

let _layer = MetricsLayer;
```

Records each request in `toxi_utils::GLOBAL_METRICS`: path, duration in
milliseconds, and success or failure (a status of 400 or more, or an error,
is a failure). It also tracks how many requests are in flight. Render it
for Prometheus with `toxi_utils::render_prometheus()`.

Metrics are keyed by the request path as sent, so `/users/1` and `/users/2`
are separate entries. At most 1024 paths are tracked; the rest are counted
under `<other>`.

---

## `SecurityHeadersLayer`

```rust
use toxi_middleware::{FrameOptions, SecurityHeadersConfig, SecurityHeadersLayer};

let _default = SecurityHeadersLayer::with_defaults();

let _custom = SecurityHeadersLayer::new(SecurityHeadersConfig {
    csp: Some("default-src 'self'; img-src https:".to_string()),
    hsts_max_age: Some(63_072_000),
    frame_options: FrameOptions::Deny,
    content_type_options: true,
    xss_protection: false,
    referrer_policy: Some("no-referrer".to_string()),
});
```

| Field | Default | Header |
|---|---|---|
| `csp` | `Some("default-src 'self'")` | `content-security-policy` |
| `hsts_max_age` | `Some(31536000)` | `strict-transport-security: max-age=N; includeSubDomains` |
| `frame_options` | `FrameOptions::SameOrigin` | `x-frame-options: SAMEORIGIN` |
| `content_type_options` | `true` | `x-content-type-options: nosniff` |
| `xss_protection` | `true` | `x-xss-protection: 1; mode=block` |
| `referrer_policy` | `Some("strict-origin-when-cross-origin")` | `referrer-policy` |

`None` or `false` leaves that header off. Each header replaces any value
the handler already set.

Error responses get the headers too: an error from below is turned into
the error response the server would send, and the headers are added to
it. A 5xx is logged with its cause at `error` level.

`FrameOptions` is `Deny`, `SameOrigin` or `Allow`. `Allow` sends no
`x-frame-options`, so the page can be framed; the other headers are still
sent.

HSTS always includes `includeSubDomains`, which covers every subdomain of
your host. Make sure they all serve HTTPS before turning it on for a year.

---

## `CsrfLayer`

```rust
use toxi_middleware::{CsrfConfig, CsrfLayer};

let _default = CsrfLayer::with_defaults();

let _custom = CsrfLayer::new(CsrfConfig {
    token_length: 32,
    exempt_paths: vec!["/webhooks/".to_string(), "/health".to_string()],
});
```

| Field | Default | Meaning |
|---|---|---|
| `token_length` | 32 | random bytes in each new token (at least 16) |
| `exempt_paths` | empty | path prefixes that skip the check |

**What is checked.** `POST`, `PUT`, `PATCH` and `DELETE` must send the same
token as the `csrf_token` cookie, either in the `x-csrf-token` header or in
a `csrf_token` field of a urlencoded or multipart form. To find the field
the layer reads the form body, under the server's body limit, and passes
it on to the handler unchanged. A request with the header is not read. `GET`,
`HEAD` and `OPTIONS` pass through. A path that starts with one of
`exempt_paths` is skipped; note that `"/web"` matches `/webhooks` and
`/website` too, so end prefixes with `/` where it matters.

**What a failure looks like.** A missing token gives
`Error::BadRequest("Missing CSRF token")`. Two tokens that differ give
`Error::BadRequest("Invalid CSRF token")`. Both are 400 and the handler does
not run.

**The cookie.** A request without a `csrf_token` cookie gets one on the
response:

```text
set-cookie: csrf_token=<token>; HttpOnly; Secure; SameSite=Strict; Path=/
```

The token is url-safe base64. The cookie is added alongside any cookies
your handler sets.

**Getting the token to the client.** The cookie is `HttpOnly`, so page
JavaScript cannot read it. Every request through the layer carries the
token, and a handler takes it as a `CsrfToken` argument:

```rust
use toxi_core::{Response, Result};
use toxi_middleware::CsrfToken;

async fn form(csrf: CsrfToken) -> Result<Response> {
    Ok(Response::html(format!(
        r#"<meta name="csrf-token" content="{}">
<form method="post">{}<button>Send</button></form>"#,
        csrf.as_str(),
        csrf.hidden_input(),
    )))
}
# fn main() {}
```

`hidden_input()` writes `<input type="hidden" name="csrf_token" value="...">`
for a form. For `fetch`, read the meta tag and send it in `x-csrf-token`.
On a first visit the token is the one the response is about to set as the
cookie. A cookie that does not look like a token Toxi issued is replaced.

---

## `CompressLayer` and `Compress`

```rust
use toxi_middleware::{Compress, CompressLayer};

let _layer = CompressLayer::new();                 // level 4, from 1 KiB up
let _tuned = CompressLayer::new().level(1).min_size(4096);
# fn wrap<S>(inner: S) -> Compress<S> { Compress::new(inner).level(9) }
```

`CompressLayer` is the layer; `Compress` is the same thing as a service you
can wrap around a router directly.

`CompressLayer::new().each_route()` applies the same settings route by
route. Given to `router.route_layer(..)` it wraps the routes registered
after it and nothing else, so routes that never return large bodies do no
extra work:

```rust
use toxi_core::{Response, Result, Router};
use toxi_middleware::CompressLayer;

# async fn health() -> Result<Response> { Ok(Response::text("ok")) }
# async fn report() -> Result<Response> { Ok(Response::text("...")) }
let mut router = Router::new();
router.get("/health", health);
let mut router = router.route_layer(CompressLayer::new().each_route());
router.get("/report", report);
```

Each thread that compresses keeps one encoder per encoding, a few hundred
KB, and resets it between responses instead of setting up a new one.

| Setting | Default | Meaning |
|---|---|---|
| `level(n)` | 4 | 0 is none, 9 is smallest and slowest |
| `min_size(n)` | 1024 | bodies smaller than this are sent as they are |

**Which encoding.** The first of `gzip` or `deflate` listed in the
client's `accept-encoding`. Entries with `q=0` are skipped. Other encodings
such as `br` are ignored. No usable encoding means no compression.

**What is left alone.**

- responses that already have `content-encoding`
- content types other than `text/*` or ones containing `json`,
  `javascript`, `xml`, `html`, `yaml`, `csv`, `wasm` or `x-shellscript`
  (a response with no content type is compressed)
- bodies under `min_size`
- bodies that would not get smaller

`vary: accept-encoding` is added whenever the client offered an encoding,
so caches in front of you keep the versions apart.

The whole body is held in memory while it is compressed. That suits JSON
and HTML; serve large downloads with a content type outside the list above.

---

## `CacheLayer`

```rust
use std::time::Duration;
use toxi_middleware::{CacheConfig, CacheLayer};

let _built = CacheLayer::builder()
    .max_entries(5_000)
    .max_bytes(32 * 1024 * 1024)
    .max_body_bytes(256 * 1024)
    .default_ttl(Duration::from_secs(60))
    .cache_get(true)
    .cache_post(false)
    .build();

let _direct = CacheLayer::new(CacheConfig::default());
```

| Setting | Default | Meaning |
|---|---|---|
| `max_entries` | 1000 | most responses held at once |
| `max_bytes` | 64 MiB | most total size held (bodies, headers and keys) |
| `max_body_bytes` | 1 MiB | largest single body that will be stored |
| `default_ttl` | 300 s | how long a response stays fresh |
| `cache_get` | `true` | cache `GET` responses |
| `cache_post` | `false` | cache `POST` responses |

An in-memory cache shared by every clone of the layer. When it is full,
entries that have not been read recently are dropped first.

**The key** is the method, the full URI with query, and the request's
`accept-encoding`. With `cache_post` on, a `POST` key also includes a hash
of the request body.

**Freshness.** A response's own `cache-control: max-age` overrides
`default_ttl`.

**Never stored:**

- methods other than `GET` and `POST`, or either one when its flag is off
- non-success statuses
- responses with `set-cookie`
- responses whose `cache-control` says `no-store`, `private`, `no-cache`
  or `max-age=0`
- responses whose `vary` names anything other than `accept-encoding`
- bodies without a known length (streams) or larger than `max_body_bytes`

**Request headers.** `cache-control: no-store` on the request skips the
cache entirely. `no-cache` skips the lookup but stores the fresh response.

**On a hit** the stored response is sent with `age` (in seconds) and
`x-cache: HIT` added.

Put it below `CsrfLayer` and any authentication layer, since a hit returns
without calling the layers beneath it.

---

## `RateLimitLayer`

```rust
use std::sync::Arc;
use toxi_middleware::{RateLimitConfig, RateLimitLayer, RateLimiter};

let config = RateLimitConfig { requests_per_minute: 60, requests_per_hour: None };

// client IP from the connection, for a server clients reach directly
let _by_peer = RateLimitLayer::new(config.clone());

// client IP from a header your proxy sets
let _by_ip = RateLimitLayer::trusted_header(config.clone(), "x-forwarded-for");

// any key you like
let _by_key = RateLimitLayer::by_key(config.clone(), |req| {
    req.headers().get("x-api-key")?.to_str().ok().map(str::to_string)
});

// two layers counting in one limiter, kept apart by scope
let shared = Arc::new(RateLimiter::new(config.clone()));
let _a = RateLimitLayer::by_key(config.clone(), |_| None).with_limiter(shared.clone()).scope("a");
```

A client over the limit gets `429 Too Many Requests` and a `retry-after`
header with the seconds until it may try again. The handler does not run.
All routes under one layer share one allowance per client.

`trusted_header` takes the client IP from the named header. For a list
such as `x-forwarded-for` it takes the last entry, the one your proxy
added, and drops a port after the address. Only name a header your proxy
always overwrites, since a client can send any header it likes.

`new` keys on the address of the connection, which Toxi's server attaches
to every request. `trusted_header` and `by_key` fall back to it when they
find no key. Behind a proxy that address is the proxy's, so requests
missing the header share the proxy's allowance. Requests over a unix
socket all share one allowance.

`with_limiter` counts in a limiter you built, for example one made with
`with_db`, or one a handler also checks.

---

## `RateLimiter`

The limiter behind `RateLimitLayer`, for calling from a handler.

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

// another caller has its own allowance
assert!(limiter.check("198.51.100.4", "list_users").await);
# }
```

| Method | |
|---|---|
| `new(config)` | in-memory limiter |
| `with_db(config, db)` | also records per-minute counts in a `rate_limits` table; needs `db-rate-limit` |
| `check(identifier, endpoint) -> bool` | allows or refuses, and counts the request if allowed |
| `try_acquire(identifier, endpoint) -> Result<(), Duration>` | the same, and a refusal says how long to wait |
| `get_remaining(identifier, endpoint) -> u32` | what is left of this minute's allowance, without counting |
| `cleanup()` | drops callers with no requests in the last hour |

`RateLimitConfig` defaults to 60 a minute and 1000 an hour. Windows slide:
the minute limit looks at the last 60 seconds, the hour limit at the last
3600.

Use a route name as `endpoint`, not the request path. With the path, every
distinct URL (`/users/1`, `/users/2`) gets its own allowance.

Idle callers are dropped automatically over time. If you see many one-off
callers, call `cleanup()` on a timer as well.

With `with_db`, the database write happens in the background. The decision
always comes from memory, so a database error never refuses a request.

---

## `TimeoutMiddleware`

Puts a deadline on a future.

```rust
use std::time::Duration;
use toxi_middleware::{TimeoutError, TimeoutMiddleware};

# #[tokio::main(flavor = "current_thread")] async fn main() {
let deadline = TimeoutMiddleware::seconds(5);

let result = deadline.wrap(async { 42 }).await;
assert_eq!(result.unwrap(), 42);

let timed_out = TimeoutMiddleware::new(Duration::from_millis(1))
    .wrap(tokio::time::sleep(Duration::from_secs(60)))
    .await;
assert!(matches!(timed_out, Err(TimeoutError::Elapsed)));
# }
```

The only error is `TimeoutError::Elapsed`. Wrap the slow call inside a
handler, such as an upstream request or a query, so you can answer the
client yourself when it runs out.

---

## `add_server_header`

```rust
use toxi_core::ToxiResponse;
use toxi_middleware::add_server_header;

let response = add_server_header(ToxiResponse::text("hi"));

assert!(response.headers()["server"].to_str().unwrap().starts_with("Toxi/"));
assert_eq!(response.headers()["x-powered-by"], "Toxi Framework");
```

Sets `server: Toxi/<version>` and `x-powered-by: Toxi Framework`. If you
prefer not to advertise your stack, leave this out or strip the headers at
your proxy.

---

## tower and tower-http

```rust
use toxi_middleware::{Any, CorsLayer};
# fn main() {}
```

`CorsLayer` and `Any` (and `CompressionLayer`, with `tower-http-full`) are
re-exported from tower-http. They work on plain `http` services, not on a
Toxi `Router`. The whole crates are available as `toxi_middleware::tower`
and `toxi_middleware::tower_http`, so you do not need to match versions
yourself.

For CORS in a Toxi app, use `Server::with_cors(CorsConfig)`.
