# Changelog: `toxi-middleware`

Per-crate history extracted from the monolith changelog
([toxi-rs/toxi-middleware](https://github.com/toxi-rs/toxi-middleware/blob/main/CHANGELOG.md)),
which remains the full documentation hub.

## 4.0.0 - 2026-12-18

### Documentation

- `docs/layers.md`, a reference for every layer and helper: its configuration, its defaults and what it puts on the wire. The README is now the map, at 249 lines, and points at it. Every example in both, and in the crate docs, is compiled as a doctest, 23 of them where there were two `ignore` blocks.
- Documented the stack order and why each layer sits where it does. `RequestIdLayer` has to be outside `LoggerLayer` or the access log carries no `rid=`. `CompressLayer` goes innermost so the layers above it are adding headers rather than writing into a gzip stream. `CacheLayer`'s service is not `Clone`, so nothing in this crate can wrap it and it has to be the first `.layer()` in a chain.
- Documented that the request id lands in `http::Extensions` as `RequestId`, that extensions are keyed by type, and what an inbound `x-request-id` has to look like to be kept: non empty, at most 128 bytes, visible ASCII, no quote and no backslash, replaced rather than truncated otherwise.
- Documented the feature gates on the layers they gate. `RateLimiter::with_db` needs `db-rate-limit`; every tower-http layer past `cors`, the `CompressionLayer` re-export included, needs `tower-http-full`.
- `RateLimiter::check` documents that the endpoint names the route and not the path, that the key is `identifier:endpoint`, and that `check` is the deciding call and the recording call at once, so `get_remaining` is the one to read with.
- Documented what each of the six security headers is, what `None` and `false` do, and that `FrameOptions::Allow` returns at that point, so the three headers below it in the sequence are not added and the two above it are.
- Documented the CSRF contract in full: which methods are checked, that `exempt_paths` is a prefix match, how the cookie value is read out of the `cookie` header, what the cookie it sets carries and what it does not, and that the cookie being `HttpOnly` means the token has to reach the client some other way.
- Documented what `CompressLayer` leaves alone, that `vary: accept-encoding` goes on either way, and that the body is buffered whole before it is encoded.

### Security

- The CSRF layer could not match the token it issued, so every correct client was refused. The cookie was read with `split('=').nth(1)`, which returns the text up to the second `=`, and the token was standard base64 of 32 bytes, which ends in one. A browser holding the 44 character cookie and sending it back in `x-csrf-token` was compared against the 43 character truncation and answered `400 Invalid CSRF token`. Tokens are url-safe base64 without padding now, so the value carries no `=` at all, and the cookie is parsed on its first `=` with the name matched exactly, so `csrf_token_other` is no longer read as the CSRF cookie. `CsrfConfig::token_length` is honoured rather than ignored, with a floor of 16 bytes. The `set-cookie` is appended rather than inserted, so a session cookie the handler set survives, and it carries `Secure`.

- `FrameOptions::Allow` turned off three unrelated headers. The match arm returned the response instead of skipping one header, so an application that allowed framing also lost `x-content-type-options`, `x-xss-protection` and `referrer-policy`. Each header is independent of the others now.


- `RequestIdMiddleware` echoed back whatever the caller put in `x-request-id`, and put it in `http::Extensions` and so into logs. Reproduced with a 4 KiB id and with `ok" level="FATAL`: both came back in the response header, and the second is a forged record in half the log formats there are. An inbound id is kept only if it is at most 128 bytes of visible ASCII with no quote or backslash, and replaced with a fresh UUID otherwise.

- The rate limiter pruned a shard only for keys that came back, so a caller seen once left its deque behind and a scanner grew the map for the life of the process. A shard past 4096 keys is swept on the next request, dropping every key whose timestamps are all over an hour old. That bounds the map in time rather than in size, so a scanner producing fresh keys can still grow a shard for an hour, and each sweep is an O(shard) pass under the write lock.

### Added

- `db-rate-limit` and `tower-http-full` features, both on by default here.
- The access log carries the request id when `RequestIdLayer` sits outside `LoggerLayer`. Without it the access log of a service two hops in cannot be joined to the log of the service in front of it, which is most of what an access log is for in a microservice.

### Changed

- **Breaking:** the request id lands in `http::Extensions` as `RequestId`, not as a bare `String`. Extensions are keyed by type, so a `String` in there collided with every other `String` any other layer put in.
- **Breaking:** `RateLimiter::with_db` needs `db-rate-limit`, and every tower-http layer past `cors`, including the `CompressionLayer` re-export, needs `tower-http-full`.
- `check` documents that the endpoint should name the route and not the path, or a caller gets a fresh allowance for every URL they invent.
- flate2 uses the zlib-rs backend.
- tower is `util` only, tokio is the four features actually used, and the unused `hyper` dependency is gone.
- Needs toxi-utils 4, which caps the metrics registry this crate feeds.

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
