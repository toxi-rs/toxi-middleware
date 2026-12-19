# toxi-middleware

Tower layers for a Toxi app: CORS, logging, compression, rate limiting,
CSRF, security headers, timeouts, request ids, response caching and metrics.

```toml
[dependencies]
toxi-middleware = "4"
```

Through the facade these come with the framework; `CorsLayer`,
`LoggerLayer`, `CacheLayer` and `MetricsLayer` are in the prelude.

```rust
use toxi_core::{CorsConfig, Request, Response, Result, Router, Server};
use toxi_middleware::{CompressLayer, LoggerLayer, ServiceBuilder};

async fn hello(_req: Request) -> Result<Response> {
    Ok(Response::text("hi"))
}

#[tokio::main]
async fn main() -> Result<()> {
    let mut router = Router::new();
    router.get("/", hello);

    let service = ServiceBuilder::new()
        .layer(LoggerLayer)
        .layer(CompressLayer::new())
        .service(router);

    Server::new(service)
        .with_cors(CorsConfig::permissive())
        .listen("127.0.0.1:3000")
        .await
}
```

## Which layers go where

A Toxi service is `ToxiRequest -> ToxiResponse`, not `http::Request ->
http::Response`, so only layers written against those types compose into the
stack. That is everything in this crate: `LoggerLayer`, `CompressLayer`,
`CacheLayer`, `MetricsLayer`, `SecurityHeadersLayer`, `CsrfLayer`,
`RequestIdLayer`, `TimeoutMiddleware`.

tower-http's layers are not among them. `CorsLayer` and `CompressionLayer`
are re-exported here for use below the framework, but handing either to
`ServiceBuilder` above a `Router` will not type-check. For CORS use
`Server::with_cors(CorsConfig)`. For compression use `Compress` and
`CompressLayer` from this crate, which do wrap a Toxi handler.

## Features

`tower-http-full` brings every tower-http layer and the `CompressionLayer`
re-export. Without it tower-http is cut down to `cors`. `db-rate-limit`
brings `RateLimiter::with_db`, which needs toxi-db. Both are on by default
on this crate; on the facade, `tower-http-full` is opt in and
`db-rate-limit` comes with `database`.

## Rate limiting

`RateLimiter::check` wants the route pattern, not the request path. Give it
the path and a caller gets a fresh allowance for every URL they invent.

A shard past 4096 keys is swept on the next request, dropping keys whose
timestamps are all over an hour old. That bounds the map in time, not in
size, so a scanner producing fresh keys can still grow a shard for an hour,
and each sweep is an O(shard) pass under the write lock.

[Docs](https://rust-toxi.dev/docs/toxi-middleware) ·
[Repo](https://github.com/toxi-rs/toxi-middleware) ·
[Changelog](https://github.com/toxi-rs/toxi-middleware/blob/main/CHANGELOG.md)
