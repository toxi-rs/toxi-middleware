# Changelog — `toxi-middleware`

Per-crate history extracted from the monolith changelog
([meshackbahati/toxi](https://github.com/meshackbahati/toxi/blob/main/CHANGELOG.md)),
which remains the full documentation hub.

## 3.2.0 - 2026-12-17

- Added `Compress`, response compression that can actually wrap a Toxi handler. tower-http's `CompressionLayer` changes the body type and has never been usable in a Toxi stack. gzip and deflate, the client's order, `q=0` honoured; already-encoded bodies, small bodies and incompressible content types are left alone, and a body that does not shrink is sent as it was.
- The rate limiter's two writes were built on sqlx directly and run untranslated, so on PostgreSQL no request was ever counted.

## [3.1.2] - 2026-09-28

- **toxi-middleware** (`3.1.2`): CSRF token comparison runs without
  early exit, so matching time no longer reveals correct prefix bytes.

## Unreleased

- **toxi-middleware** (`3.1.2`): CSRF tokens draw one RNG fill instead
  of thirty-two generator setups; logger skips method clone and path
  allocation when info logging is disabled.

## Unreleased

- **toxi-middleware** (`3.1.1`): request logger writes through the `log`
  facade instead of blocking standard output per request; server header
  values precomputed once instead of formatted and parsed per response.

## 3.1.5

- **toxi-middleware** (`3.1.1`): `RateLimiter` replaces the global mutex
  with 16 sharded read-write locks, ordered timestamp deques with prefix
  eviction, and reverse minute counting.
