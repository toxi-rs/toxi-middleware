# Changelog: `toxi-middleware`

Per-crate history extracted from the monolith changelog
([toxi-rs/toxi-middleware](https://github.com/toxi-rs/toxi-middleware/blob/main/CHANGELOG.md)),
which remains the full documentation hub.

## Unreleased

### Added

- `RateLimitLayer` rate limits every route under it, per client. The client is the IP in a header your proxy sets (`RateLimitLayer::trusted_header`) or any key a closure picks (`RateLimitLayer::by_key`). A client over the limit gets `429` with `retry-after`.
- `RateLimitLayer::new` keys on the client address of the connection (`toxi_core::PeerAddr`, on every request from toxi-core 4.0.1), and `trusted_header` and `by_key` fall back to it when they find no key. Needs toxi-core 4.0.1.
- `RateLimiter::try_acquire`, like `check` but a refusal says how long to wait.
- `CsrfToken`, the request's CSRF token for a handler to render into the page, with `hidden_input()` for forms.
- `CsrfLayer` accepts the token from a `csrf_token` form field, urlencoded or multipart, as well as the `x-csrf-token` header. The cookie stays `HttpOnly`.

### Changed

- The `CompressLayer::each_route` docs use `Router::route_layer` (toxi-core 4.0.1), which wraps only the routes registered after it. On `Router::layer` it wraps the whole router.
- A `csrf_token` cookie that does not look like a token Toxi issued is replaced with a new one.

## 4.0.0 - 2026-12-18

Response caching and per-route compression that cost the routes you leave out nothing.

### Added

- `CompressLayer::each_route` compresses only the routes registered after it, so the rest of the router pays nothing for compression (`CompressRoutes`, `CompressEndpoint`).
- `CacheLayer` caches responses in memory and serves them again. Cached responses carry `age` and `x-cache: HIT`.
- The cache is limited by entry count (`max_entries`) and total size (`max_bytes`), and only stores bodies of known length up to `max_body_bytes`.
- Cache keys include the method, full URI and `accept-encoding`. With `cache_post` on, a `POST` key also includes a hash of the body.
- The cache never stores error statuses, responses with `set-cookie`, `cache-control: no-store`, `private`, `no-cache` or `max-age=0`, or a `vary` on anything other than `accept-encoding`. A response's own `max-age` overrides `default_ttl`.
- `db-rate-limit` and `tower-http-full` features, both on by default.
- The access log includes the request id when `RequestIdLayer` is above `LoggerLayer`.
- `docs/layers.md`, a reference for every layer and helper.

### Changed

- `Compress` is faster on small responses: each thread keeps its gzip and deflate encoders and resets them between responses rather than setting up a new one every time, and a request that accepts no compression goes through without an extra allocation.
- Every layer answers `http::Response<Body>` and takes any inner service whose response is a `Response` or an `http::Response<B>` and whose error converts into a boxed error, so tower-http layers sit above or below them in one `ServiceBuilder`, around a `Router`.
- **Breaking:** the request id is stored in request extensions as `RequestId` instead of `String`.
- **Breaking:** `CacheMiddleware` takes a `ToxiRequest` and is `Clone`, so it can sit anywhere in a stack.
- **Breaking:** `CacheConfig` has new `max_bytes` and `max_body_bytes` fields. Use `..CacheConfig::default()` in struct literals.
- **Breaking:** `RateLimiter::with_db` needs the `db-rate-limit` feature, and tower-http layers other than CORS, including the `CompressionLayer` re-export, need `tower-http-full`.
- An incoming `x-request-id` is kept only if it is 1 to 128 visible ASCII characters with no `"` or `\`; otherwise a new UUID is used.
- CSRF tokens are url-safe base64 without padding, `CsrfConfig::token_length` sets their size (at least 16 bytes), and the cookie carries `Secure`. The cookie is added alongside cookies the handler sets.
- `RequestIdLayer` and `SecurityHeadersLayer` turn an error from below into the error response the server would send and add their headers to it, so rejections and 5xx responses carry the request id and security headers. A 5xx is logged with its cause at `error` level.
- `FrameOptions::Allow` only leaves out `x-frame-options`; the other security headers are still sent.
- The rate limiter drops idle callers automatically.
- flate2 uses the zlib-rs backend, and the dependency tree is smaller.
- Needs toxi-utils 4.
- The minimum supported Rust version is now 1.89.

### Fixed

- CSRF cookies are read whole and cookie names are matched exactly, so a client with the right token passes.
- `CacheLayer` serves cached responses.

### Security

- The request id taken from a caller is bounded and checked before it reaches the logs, so a caller cannot forge log lines through `x-request-id`.
- `FrameOptions::Allow` no longer drops `x-content-type-options`, `x-xss-protection` and `referrer-policy` along with `x-frame-options`.

## 3.1.3 - 2026-12-17

- Added `Compress`, response compression that can actually wrap a Toxi handler. tower-http's `CompressionLayer` changes the body type and has never been usable in a Toxi stack. gzip and deflate, the client's order, `q=0` honoured; already-encoded bodies, small bodies and incompressible content types are left alone, and a body that does not shrink is sent as it was.
- The rate limiter's two writes were built on sqlx directly and run untranslated, so on PostgreSQL no request was ever counted.

## 3.1.2 - 2026-09-28

- **toxi-middleware** (`3.1.2`): CSRF token comparison runs without
  early exit, so matching time no longer reveals correct prefix bytes.

## 3.1.1 - 2026-09-25

- **toxi-middleware** (`3.1.1`): `RateLimiter` replaces the global mutex
  with 16 sharded read-write locks, ordered timestamp deques with prefix
  eviction, and reverse minute counting.
