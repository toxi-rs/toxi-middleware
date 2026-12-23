# Changelog: `toxi-middleware`

Per-crate history extracted from the monolith changelog
([toxi-rs/toxi-middleware](https://github.com/toxi-rs/toxi-middleware/blob/main/CHANGELOG.md)),
which remains the full documentation hub.

## 4.0.0 - 2026-12-18

### Documentation

- `docs/layers.md`, a reference for every layer and helper: its configuration, its defaults and what it puts on the wire. The README is now the map, at 308 lines, and points at it. Every example in both, and in the crate docs, is compiled as a doctest, 25 of them where there were two `ignore` blocks.
- Documented the stack order and why each layer sits where it does. `RequestIdLayer` has to be outside `LoggerLayer` or the access log carries no `rid=`. `CompressLayer` goes innermost so the layers above it are adding headers rather than writing into a gzip stream. `CacheLayer` goes below `CsrfLayer`, because a hit returns without calling inward.
- Documented that the request id lands in `http::Extensions` as `RequestId`, that extensions are keyed by type, and what an inbound `x-request-id` has to look like to be kept: non empty, at most 128 bytes, visible ASCII, no quote and no backslash, replaced rather than truncated otherwise.
- Documented the feature gates on the layers they gate. `RateLimiter::with_db` needs `db-rate-limit`; every tower-http layer past `cors`, the `CompressionLayer` re-export included, needs `tower-http-full`.
- `RateLimiter::check` documents that the endpoint names the route and not the path, that the key is `identifier:endpoint`, and that `check` is the deciding call and the recording call at once, so `get_remaining` is the one to read with.
- Documented what each of the six security headers is, what `None` and `false` do, and that `FrameOptions::Allow` returns at that point, so the three headers below it in the sequence are not added and the two above it are.
- Documented the CSRF contract in full: which methods are checked, that `exempt_paths` is a prefix match, how the cookie value is read out of the `cookie` header, what the cookie it sets carries and what it does not, and that the cookie being `HttpOnly` means the token has to reach the client some other way.
- Documented what `CompressLayer` leaves alone, that `vary: accept-encoding` goes on either way, and that the body is buffered whole before it is encoded.
- Documented the cache in full: what is in the key, what it refuses to store and why, that a streamed body is passed through rather than buffered, that the bound counts bodies, headers and keys but not allocator overhead, and where the layer goes in a stack now that anything can wrap it.

### Security

- The CSRF layer could not match the token it issued, so every correct client was refused. The cookie was read with `split('=').nth(1)`, which returns the text up to the second `=`, and the token was standard base64 of 32 bytes, which ends in one. A browser holding the 44 character cookie and sending it back in `x-csrf-token` was compared against the 43 character truncation and answered `400 Invalid CSRF token`. Tokens are url-safe base64 without padding now, so the value carries no `=` at all, and the cookie is parsed on its first `=` with the name matched exactly, so `csrf_token_other` is no longer read as the CSRF cookie. `CsrfConfig::token_length` is honoured rather than ignored, with a floor of 16 bytes. The `set-cookie` is appended rather than inserted, so a session cookie the handler set survives, and it carries `Secure`.

- `FrameOptions::Allow` turned off three unrelated headers. The match arm returned the response instead of skipping one header, so an application that allowed framing also lost `x-content-type-options`, `x-xss-protection` and `referrer-policy`. Each header is independent of the others now.


- `RequestIdMiddleware` echoed back whatever the caller put in `x-request-id`, and put it in `http::Extensions` and so into logs. Reproduced with a 4 KiB id and with `ok" level="FATAL`: both came back in the response header, and the second is a forged record in half the log formats there are. An inbound id is kept only if it is at most 128 bytes of visible ASCII with no quote or backslash, and replaced with a fresh UUID otherwise.

- The rate limiter pruned a shard only for keys that came back, so a caller seen once left its deque behind and a scanner grew the map for the life of the process. A shard past 4096 keys is swept on the next request, dropping every key whose timestamps are all over an hour old. That bounds the map in time rather than in size, so a scanner producing fresh keys can still grow a shard for an hour, and each sweep is an O(shard) pass under the write lock.

### Added

- `CacheLayer` stores responses and serves them. It read its method policy into a binding, dropped it and passed every request inward, so nothing was ever written to a store and nothing was ever read from one: two identical `GET`s both reached the handler, measured at 2 handler calls for 2 requests. It now holds the response and answers the second request out of the store, measured at 1 handler call for 2 requests by a counter behind a real server on a real socket in `tests/cache.rs`, with 10 cases there and 13 more in the unit tests. A served response carries `age` and `x-cache: HIT`; one from the handler carries neither.

- The cache store is bounded twice over, by `max_entries` and by `max_bytes`, and evicts by CLOCK second chance. Defaults are 1000 entries and 64 MiB. An unbounded response cache is a memory leak with a nice name, and a count of entries alone does not bound one: a thousand 4 MiB responses and a thousand 200 byte responses are the same number of entries. Measured: 1000 inserts of 1 KiB into a 16 KiB store leave the store at or under 16 KiB. A single entry larger than the whole store is refused rather than emptying it.

- Caching keys on the method, the full URI including its query, and the request's `accept-encoding` in the order the client sent it, since `CompressLayer` picks the first encoding it recognises from that list. With `cache_post` on, a `POST` key carries a SHA-256 of the request body as well: keyed on the URI alone, a second `POST` to a search endpoint would be answered with the first one's results.

- The cache refuses to store a non-success status, a response carrying `set-cookie`, a response whose `cache-control` says `no-store`, `private`, `no-cache` or `max-age=0`, and a response whose `vary` names anything other than `accept-encoding`, `*` included, that being the only header the key carries. A request's `cache-control: no-store` is passed through untouched; its `no-cache` skips the lookup and still stores the fresh answer. A response's own `max-age` overrides `default_ttl`.

- `db-rate-limit` and `tower-http-full` features, both on by default here.
- The access log carries the request id when `RequestIdLayer` sits outside `LoggerLayer`. Without it the access log of a service two hops in cannot be joined to the log of the service in front of it, which is most of what an access log is for in a microservice.

### Changed

- **Breaking:** `CacheMiddleware` is `Clone` and takes a `ToxiRequest` rather than an `http::Request<ReqBody>`. Every other layer here needs a `Clone` inner service that speaks `ToxiRequest`, so nothing could wrap it and it had to be the first `.layer()` in a chain. It now composes anywhere, and the reference puts it below `CsrfLayer`: a hit returns without calling inward, and with `cache_post` on, a cache above the CSRF check would answer an unchecked `POST` out of the store.

- **Breaking:** `CacheConfig` gained `max_bytes` and `max_body_bytes`. The fields are public and the struct is not `#[non_exhaustive]`, so a struct literal needs both or `..CacheConfig::default()`.

- A response body is stored only when it reports an exact length within `max_body_bytes`, which is 1 MiB by default. A streamed body has no exact length and learning one means holding all of it, so it goes to the client untouched and unstored, as does a `POST` body on the way in. Nothing is collected without its size being known first.

- `src/cache.rs` is `src/cache/`, split into the config and layer, the policy, the store and the service, none of them over 260 lines.

- http-body is a direct dependency, for `Body::size_hint` on the path that decides whether a body can be held.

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
