# Layer reference

Every layer and helper in toxi-middleware, with its configuration, its
defaults and what it puts on the wire. The [README](../README.md) has the
stack order and the feature gates.

Each layer here is a tower `Layer` whose service takes `ToxiRequest` and
returns `ToxiResponse`, unless the entry says otherwise.

---

## `RequestIdLayer`

```rust
use toxi_middleware::RequestIdLayer;

let _layer = RequestIdLayer::new();      // or RequestIdLayer::default()
```

No configuration. The header is `x-request-id`, in and out.

**On the way in.** If the request carries `x-request-id` and the value is
acceptable, it is kept. Acceptable means non empty, at most 128 bytes, and
every byte `is_ascii_graphic()` and neither `"` nor `\`. Anything else, a
longer id, an empty one, one with a space, a tab, a newline or a quote in
it, is replaced with a fresh UUIDv4. Replaced, not truncated: half of
somebody else's id is a worse identifier than a new one.

The id goes into `http::Extensions` as `RequestId(String)`, never as a bare
`String`, because extensions are keyed by type and a `String` slot is
shared with every other layer that wants one.

**On the way out.** The same value is set as `x-request-id` on the
response, replacing one the handler set.

```rust
use toxi_core::{Request, Response, Result};
use toxi_middleware::RequestId;

async fn handler(req: Request) -> Result<Response> {
    let id = req.extensions().get::<RequestId>().map(RequestId::as_str);
    Ok(Response::text(id.unwrap_or("none").to_string()))
}
# fn main() {}
```

`RequestId` derives `Clone`, `Debug`, `PartialEq`, `Eq` and `Hash`, and
implements `Display` and `as_str`.

---

## `LoggerLayer`

```rust
use toxi_middleware::LoggerLayer;

let _layer = LoggerLayer;   // a unit struct, not a constructor
```

One line per request through the `log` facade at `Info`:

```text
GET /users 200 (4ms) rid=0cced0f1-cb46-4746-97e8-59aa5e4c952f
```

On an error the line carries the error's status and its `Display` instead
of the response status:

```text
POST /users 400 Bad request: name is required (1ms) rid=...
```

The `rid=` suffix is present only when a `RequestId` is already in
extensions, which means `RequestIdLayer` has to be **outside** this layer.
Without it the line ends after the duration.

If `log::log_enabled!(Level::Info)` is false the layer returns the inner
future directly and does not clone the method or allocate the path, so a
deployment with no logger installed pays nothing for having this in the
stack. It writes through `log` rather than to standard output, so an
unbuffered per request write cannot stall the worker.

---

## `MetricsLayer`

```rust
use toxi_middleware::MetricsLayer;

let _layer = MetricsLayer;
```

No configuration, and no registry argument: it writes to
`toxi_utils::GLOBAL_METRICS`, the process wide registry.

Per request it increments the concurrency gauge on the way in, decrements
it on the way out, and records the path, the duration in milliseconds and
whether it succeeded. Success means a status under 400; an `Err` from the
inner service counts as a failure.

The key is `req.uri().path()`, exactly as asked for, so `/users/1` and
`/users/2` are separate keys and a caller can invent as many as they like.
The registry holds at most `toxi_utils::metrics::MAX_TRACKED_ROUTES`, which
is 1024, and counts everything after that under `<other>`. Totals stay
right; the keys stop multiplying.

Read it back with `toxi_utils::render_prometheus()`.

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

`SecurityHeadersConfig::default()`, which is what `with_defaults` uses:

| Field | Default | Header |
|---|---|---|
| `csp` | `Some("default-src 'self'")` | `content-security-policy` |
| `hsts_max_age` | `Some(31536000)` | `strict-transport-security: max-age=N; includeSubDomains` |
| `frame_options` | `FrameOptions::SameOrigin` | `x-frame-options: SAMEORIGIN` |
| `content_type_options` | `true` | `x-content-type-options: nosniff` |
| `xss_protection` | `true` | `x-xss-protection: 1; mode=block` |
| `referrer_policy` | `Some("strict-origin-when-cross-origin")` | `referrer-policy` |

`None` on an `Option` field leaves that header off. `false` on a `bool`
field does the same.

Headers are applied in the order of the table and each one is `insert`ed,
so a value the handler set is replaced.

`FrameOptions` has three variants. `Deny` and `SameOrigin` write
`x-frame-options`. `Allow` writes no `x-frame-options` and returns the
response at that point, so the three headers below it in the table,
`x-content-type-options`, `x-xss-protection` and `referrer-policy`, are not
added either. The two above it, CSP and HSTS, are. Reach for `Allow` when
you want a frameable response and set the rest some other way.

`strict-transport-security` is sent on plain HTTP as well as HTTPS, which a
browser ignores over HTTP. HSTS with `includeSubDomains` applies to every
subdomain of the host, so check that before shipping a year of it.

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

A double submit check. The request has to carry the same token twice, once
in the `x-csrf-token` header and once in a `csrf_token` cookie, and they
have to match.

**Which requests are checked.** `POST`, `PUT`, `DELETE` and `PATCH`, and
only those: `GET`, `HEAD` and `OPTIONS` pass through. A path matched by
`exempt_paths` is skipped, and the match is `str::starts_with`, so
`"/webhooks/"` covers everything beneath it and `"/web"` would cover
`/webhooks` and `/website` both.

**What a failure looks like.** Either token missing is
`Error::BadRequest("Missing CSRF token")`. Both present and different is
`Error::BadRequest("Invalid CSRF token")`. Both are 400 and both come back
before the handler runs.

**How the tokens are compared.** Lengths first, then a byte by byte xor
with no early exit, so the time a comparison takes does not say how many
leading bytes were right.

**How the cookie is parsed.** The `cookie` header is split on `;`, the
first entry whose trimmed text starts with `csrf_token` is taken, and the
value is the text between its first `=` and the next `=` or the end. A
value that itself contains `=`, base64 padding for instance, is therefore
read up to that character, and the header has to carry the same bytes for
the comparison to match.

**The cookie it sets.** When a request arrives with no `csrf_token`
cookie, the response gets:

```text
set-cookie: csrf_token=<44 chars of base64>; HttpOnly; SameSite=Strict; Path=/
```

32 bytes from the thread CSPRNG, standard base64. There is no `Secure`
attribute, so add one at the proxy or the cookie travels over plain HTTP
too. `CsrfConfig::token_length` is carried on the config and the generated
token is 32 bytes.

**Getting the token to the client.** The cookie is `HttpOnly`, so page
JavaScript cannot read it back out to put in the `x-csrf-token` header.
Render the value into the page from the server, as a hidden field or a meta
tag, and have your client read it from there.

`SameSite=Strict` is doing real work here on its own: it stops the cookie
being sent on any cross site request at all, which is most of the attack
this layer exists for.

---

## `CompressLayer` and `Compress`

```rust
use toxi_middleware::{Compress, CompressLayer};

let _layer = CompressLayer::new();                 // level 4, from 1 KiB up
let _tuned = CompressLayer::new().level(1).min_size(4096);
# fn wrap<S>(inner: S) -> Compress<S> { Compress::new(inner).level(9) }
```

`CompressLayer` is the layer, `Compress` is the service, and both take the
same two settings:

| Setting | Default | Meaning |
|---|---|---|
| `level(n)` | 4 | 0 is none, 9 is smallest and slowest; clamped to 9 |
| `min_size(n)` | 1024 | bodies under this many bytes are sent as they are |

Level 4 rather than zlib's 6: on JSON, 6 costs roughly twice the CPU for a
few percent of size.

**Negotiation.** `accept-encoding` is read left to right and the first of
`gzip` and `deflate` the client listed wins. An entry with `q=0` is a
refusal and is skipped. Entries this crate cannot produce, `br` and `zstd`,
are skipped rather than treated as an error. No `accept-encoding`, or one
naming nothing usable, means no compression.

**What is left alone.** A response that already has `content-encoding`. A
`content-type` that is not `text/*` and does not contain one of `json`,
`javascript`, `xml`, `html`, `yaml`, `csv`, `wasm` or `x-shellscript`; a
response with no `content-type` is tried. A body under `min_size`. A body
that did not get smaller, which happens on short or already compressed
data. If the encoder itself fails, the original body is sent and a warning
is logged.

**What it always does.** Sets `vary: accept-encoding` on any response where
the client offered an encoding, whether or not this one was compressed, so
a cache in front does not serve a gzip body to a client that cannot read
it.

**When it compresses.** Sets `content-encoding` and a recomputed
`content-length`.

The whole body is buffered before it is encoded, which suits the JSON and
HTML this is for and does not suit a long download. Stream those past the
layer, or set a `content-type` that is not on the list above.

---

## `CacheLayer`

```rust
use std::time::Duration;
use toxi_middleware::{CacheConfig, CacheLayer};

let _built = CacheLayer::builder()
    .max_entries(5_000)
    .default_ttl(Duration::from_secs(60))
    .cache_get(true)
    .cache_post(false)
    .build();

let _direct = CacheLayer::new(CacheConfig::default());
```

`CacheConfig::default()` is 1000 entries, a 300 second TTL, GET cacheable
and POST not.

This layer carries that configuration through the stack and passes every
request to the inner service. Response bodies are not stored in it: the
in-memory and Redis backends are their own thing, and this is the
configuration and the method policy they read.

Two constraints on where it can go. Its service is generic over
`http::Request<ReqBody>` rather than specifically `ToxiRequest`, and it is
not `Clone`, so no other layer in this crate can wrap it. In a
`ServiceBuilder` chain it has to be the first `.layer()`.

---

## `RateLimiter`

Not a layer. An object with async methods, called from a handler or from a
layer of your own.

```rust
use toxi_middleware::{RateLimitConfig, RateLimiter};

# #[tokio::main(flavor = "current_thread")] async fn main() {
let limiter = RateLimiter::new(RateLimitConfig::default());
// 60 a minute, 1000 an hour

if !limiter.check("203.0.113.9", "create_order").await {
    // 429 from here
}
# }
```

| Method | |
|---|---|
| `new(config)` | in-memory only |
| `with_db(config, db)` | in-memory, plus a row per minute; needs `db-rate-limit` |
| `check(identifier, endpoint) -> bool` | decides **and** records |
| `get_remaining(identifier, endpoint) -> u32` | what is left of the minute allowance |
| `cleanup()` | drop keys with nothing inside the hour, across every shard |

`RateLimitConfig` is `requests_per_minute: u32` and
`requests_per_hour: Option<u32>`, defaulting to 60 and `Some(1000)`.

The key is `format!("{identifier}:{endpoint}")`. Pass a route name as the
endpoint, never the request path: a key built from the path hands a caller
a fresh allowance for every URL they can type, and fills the map while they
do it.

`check` appends a timestamp when it allows the request, so one call per
request. Calling it twice to "look" costs an allowance; `get_remaining` is
the read-only one.

The minute count walks backwards from the newest timestamp and stops at the
first one older than 60 seconds, so it touches only the recent tail. The
hour count is the length of the deque, and entries older than an hour are
dropped from the front first.

Sixteen shards, chosen by hashing the key. A shard that has grown past 4096
keys is swept on the next request through it, which drops every key whose
timestamps are all over an hour old. That bounds the map in time rather
than in size, so a scanner producing fresh keys can still grow a shard for
an hour, and each sweep is an O(shard) pass under the write lock. Call
`cleanup()` on a timer if you would rather pay for that off the request
path.

With `db-rate-limit` and `with_db`, an allowed request also spawns a task
that increments a per minute row in a `rate_limits` table with columns
`identifier`, `endpoint`, `request_count`, `window_start`, `created_at` and
`updated_at`. It is spawned and never awaited, so the decision is always
the in-memory one and a database failure cannot reject a request. The
statements go through `toxi_db::query`, so the `?` placeholders are
rewritten for whichever backend is behind it.

---

## `TimeoutMiddleware`

Not a layer either. It wraps a future.

```rust
use std::time::Duration;
use toxi_middleware::{TimeoutError, TimeoutMiddleware};

# #[tokio::main(flavor = "current_thread")] async fn main() {
let deadline = TimeoutMiddleware::seconds(5);
// or TimeoutMiddleware::new(Duration::from_millis(250))

let result = deadline.wrap(async { 42 }).await;
assert_eq!(result.unwrap(), 42);

let timed_out = TimeoutMiddleware::new(Duration::from_millis(1))
    .wrap(tokio::time::sleep(Duration::from_secs(60)))
    .await;
assert!(matches!(timed_out, Err(TimeoutError::Elapsed)));
# }
```

`wrap` is `tokio::time::timeout` with the configured duration, and the
only error is `TimeoutError::Elapsed`. Put it around the slow call inside a
handler, the upstream request or the query, rather than around the whole
service: the future is dropped when the deadline passes, and dropping a
whole request is a blunter cancellation than dropping one call inside it.

The `timeout` module also holds a `RequestIdMiddleware` with a
`generate_id()` associated function and a configurable header name. The
layer that actually puts an id on a request is
`toxi_middleware::RequestIdLayer`, in the `request_id` module.

---

## `add_server_header`

A function on a response, not a layer.

```rust
use toxi_core::ToxiResponse;
use toxi_middleware::add_server_header;

let response = add_server_header(ToxiResponse::text("hi"));

assert!(response.headers()["server"].to_str().unwrap().starts_with("Toxi/"));
assert_eq!(response.headers()["x-powered-by"], "Toxi Framework");
```

Sets `server` to `Toxi/<this crate's version>` and `x-powered-by` to
`Toxi Framework`. Both header values are built once and cloned, not
formatted per call.

Responses built through `toxi_core::Response` already carry a `server`
header naming the toxi-core version; this replaces it with this crate's.
Neither header tells a client anything it needs, and both tell a scanner
what you are running, so strip them at the proxy if that matters to you.

The module also exposes `server_header_middleware`, an async function over
a response that does the same thing.

---

## The tower-http re-exports

```rust
use toxi_middleware::{Any, CorsLayer};
# fn main() {}
```

`CorsLayer` and `Any` come from `tower_http::cors`, and
`CompressionLayer` from `tower_http::compression` behind the
`tower-http-full` feature. All three operate on `http::Request` and
`http::Response` with their own body types, so none of them can wrap a Toxi
handler: they are here for a service you build below the framework. The
whole `tower` and `tower_http` crates are re-exported too, as
`toxi_middleware::tower` and `toxi_middleware::tower_http`, so you do not
have to pin matching versions yourself.

For CORS in a Toxi application, use `Server::with_cors(CorsConfig)`.
