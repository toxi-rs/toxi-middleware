# Changelog: `toxi-middleware`

Per-crate history extracted from the monolith changelog
([toxi-rs/toxi-middleware](https://github.com/toxi-rs/toxi-middleware/blob/main/CHANGELOG.md)),
which remains the full documentation hub.

## 4.0.0 - 2026-12-18

### Security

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
