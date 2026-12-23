//! The cache layer in a real stack: a real server on a real port, driven
//! over a socket, with a handler that counts how often it ran.

use std::net::TcpListener as StdListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use toxi_core::{Request, Response, Router, Server};
use toxi_middleware::{CacheConfig, CacheLayer, ServiceBuilder};

/// How often the handler behind the cache ran.
type Counter = Arc<AtomicUsize>;

/// A port nothing else holds. Bound and dropped, which races in theory and
/// has not in practice; the alternative is reaching inside `Server` for the
/// listener it makes itself.
fn free_port() -> u16 {
    StdListener::bind("127.0.0.1:0")
        .expect("a loopback port")
        .local_addr()
        .expect("its address")
        .port()
}

/// Put the handler behind the cache, serve it, and hand back the port and
/// the handler's call count.
///
/// `build` gets the counter so the handler can bump it, and returns the
/// router to put under the layer.
fn serve<F>(config: CacheConfig, build: F) -> (u16, Counter)
where
    F: FnOnce(Counter) -> Router,
{
    let hits: Counter = Arc::new(AtomicUsize::new(0));
    let router = build(Arc::clone(&hits));
    let port = free_port();

    let service = ServiceBuilder::new()
        .layer(CacheLayer::new(config))
        .service(router);

    tokio::spawn(async move {
        let _ = Server::new(service).listen(("127.0.0.1", port)).await;
    });

    (port, hits)
}

/// Write a raw request, read the whole answer back.
async fn raw(port: u16, request: &str) -> String {
    // The server needs a moment on the first call of a test.
    for attempt in 0..50 {
        match TcpStream::connect(("127.0.0.1", port)).await {
            Ok(mut stream) => {
                stream.write_all(request.as_bytes()).await.expect("write");
                stream.flush().await.expect("flush");
                let mut answer = String::new();
                stream
                    .read_to_string(&mut answer)
                    .await
                    .expect("read the answer");
                return answer;
            }
            Err(e) if attempt == 49 => panic!("the server never came up: {e}"),
            Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
        }
    }
    unreachable!()
}

async fn get(port: u16, path: &str) -> String {
    raw(
        port,
        &format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"),
    )
    .await
}

fn is_hit(answer: &str) -> bool {
    answer.to_ascii_lowercase().contains("x-cache: hit")
}

fn body_of(answer: &str) -> &str {
    answer.split("\r\n\r\n").nth(1).unwrap_or("")
}

/// A handler that counts its calls and answers with the text it is given.
fn counting_router(hits: Counter, path: &'static str, text: &'static str) -> Router {
    let mut router = Router::new();
    router.get(path, move |_req: Request| {
        let hits = Arc::clone(&hits);
        async move {
            hits.fetch_add(1, Ordering::SeqCst);
            Response::text(text)
        }
    });
    router
}

#[tokio::test]
async fn the_second_request_is_served_from_the_store() {
    let (port, hits) = serve(CacheConfig::default(), |hits| {
        counting_router(hits, "/items", "the answer")
    });

    let first = get(port, "/items").await;
    let second = get(port, "/items").await;

    assert!(first.starts_with("HTTP/1.1 200"), "first: {first}");
    assert!(!is_hit(&first), "the first one came from the handler");
    assert!(is_hit(&second), "the second one came from the store: {second}");
    assert_eq!(body_of(&first), "the answer");
    assert_eq!(body_of(&second), body_of(&first), "same body both times");
    assert_eq!(hits.load(Ordering::SeqCst), 1, "the handler ran once");
}

#[tokio::test]
async fn the_query_string_is_part_of_the_key() {
    let (port, hits) = serve(CacheConfig::default(), |hits| {
        counting_router(hits, "/items", "listing")
    });

    get(port, "/items?page=1").await;
    get(port, "/items?page=2").await;
    let again = get(port, "/items?page=1").await;

    assert!(is_hit(&again), "page=1 was already stored");
    assert_eq!(hits.load(Ordering::SeqCst), 2, "one call per distinct query");
}

#[tokio::test]
async fn a_post_is_not_cached_when_cache_post_is_off() {
    let config = CacheConfig {
        cache_post: false,
        ..CacheConfig::default()
    };
    let hits: Counter = Arc::new(AtomicUsize::new(0));
    let mut router = Router::new();
    let counter = Arc::clone(&hits);
    router.post("/search", move |_req: Request| {
        let counter = Arc::clone(&counter);
        async move {
            counter.fetch_add(1, Ordering::SeqCst);
            Response::text("results")
        }
    });

    let port = free_port();
    let service = ServiceBuilder::new()
        .layer(CacheLayer::new(config))
        .service(router);
    tokio::spawn(async move {
        let _ = Server::new(service).listen(("127.0.0.1", port)).await;
    });

    let post = "POST /search HTTP/1.1\r\nHost: localhost\r\nContent-Length: 4\r\n\
                Connection: close\r\n\r\ncats";
    let first = raw(port, post).await;
    let second = raw(port, post).await;

    assert!(!is_hit(&first));
    assert!(!is_hit(&second), "nothing was stored: {second}");
    assert_eq!(hits.load(Ordering::SeqCst), 2, "the handler ran both times");
}

#[tokio::test]
async fn two_posts_with_different_bodies_get_their_own_answers() {
    let config = CacheConfig {
        cache_post: true,
        ..CacheConfig::default()
    };
    let hits: Counter = Arc::new(AtomicUsize::new(0));
    let mut router = Router::new();
    let counter = Arc::clone(&hits);
    router.post("/search", move |_req: Request| {
        let counter = Arc::clone(&counter);
        async move {
            counter.fetch_add(1, Ordering::SeqCst);
            Response::text("results")
        }
    });

    let port = free_port();
    let service = ServiceBuilder::new()
        .layer(CacheLayer::new(config))
        .service(router);
    tokio::spawn(async move {
        let _ = Server::new(service).listen(("127.0.0.1", port)).await;
    });

    let post = |body: &str| {
        format!(
            "POST /search HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{body}",
            body.len()
        )
    };

    raw(port, &post("cats")).await;
    raw(port, &post("dogs")).await;
    let cats_again = raw(port, &post("cats")).await;

    assert!(is_hit(&cats_again), "the first body was stored: {cats_again}");
    assert_eq!(
        hits.load(Ordering::SeqCst),
        2,
        "a different body is a different key"
    );
}

#[tokio::test]
async fn an_expired_entry_is_not_served() {
    let config = CacheConfig {
        default_ttl: Duration::from_millis(80),
        ..CacheConfig::default()
    };
    let (port, hits) = serve(config, |hits| counting_router(hits, "/clock", "tick"));

    get(port, "/clock").await;
    let fresh = get(port, "/clock").await;
    assert!(is_hit(&fresh), "still inside the ttl");

    tokio::time::sleep(Duration::from_millis(200)).await;
    let stale = get(port, "/clock").await;

    assert!(!is_hit(&stale), "the entry had expired: {stale}");
    assert_eq!(hits.load(Ordering::SeqCst), 2, "the handler ran again");
}

#[tokio::test]
async fn a_response_that_sets_a_cookie_is_not_stored() {
    let hits: Counter = Arc::new(AtomicUsize::new(0));
    let mut router = Router::new();
    let counter = Arc::clone(&hits);
    router.get("/login", move |_req: Request| {
        let counter = Arc::clone(&counter);
        async move {
            counter.fetch_add(1, Ordering::SeqCst);
            let mut response = Response::text("welcome");
            response
                .headers_mut()
                .insert("set-cookie", "session=abc".parse().unwrap());
            response
        }
    });

    let port = free_port();
    let service = ServiceBuilder::new()
        .layer(CacheLayer::new(CacheConfig::default()))
        .service(router);
    tokio::spawn(async move {
        let _ = Server::new(service).listen(("127.0.0.1", port)).await;
    });

    let first = get(port, "/login").await;
    let second = get(port, "/login").await;

    assert!(!is_hit(&first));
    assert!(!is_hit(&second), "a per caller answer is not shared: {second}");
    assert_eq!(hits.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_request_asking_for_no_cache_reaches_the_handler() {
    let (port, hits) = serve(CacheConfig::default(), |hits| {
        counting_router(hits, "/news", "today")
    });

    get(port, "/news").await;
    let forced = raw(
        port,
        "GET /news HTTP/1.1\r\nHost: localhost\r\nCache-Control: no-cache\r\n\
         Connection: close\r\n\r\n",
    )
    .await;

    assert!(!is_hit(&forced), "it went past the store: {forced}");
    assert_eq!(hits.load(Ordering::SeqCst), 2, "the handler ran again");

    // The fresh answer is still kept, for the next caller who did not ask.
    let plain = get(port, "/news").await;
    assert!(is_hit(&plain), "the forced answer was stored: {plain}");
    assert_eq!(hits.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_body_too_large_to_hold_is_passed_through_unstored() {
    let config = CacheConfig {
        max_body_bytes: 64,
        ..CacheConfig::default()
    };
    let hits: Counter = Arc::new(AtomicUsize::new(0));
    let mut router = Router::new();
    let counter = Arc::clone(&hits);
    router.get("/big", move |_req: Request| {
        let counter = Arc::clone(&counter);
        async move {
            counter.fetch_add(1, Ordering::SeqCst);
            Response::text("x".repeat(4096))
        }
    });

    let port = free_port();
    let service = ServiceBuilder::new()
        .layer(CacheLayer::new(config))
        .service(router);
    tokio::spawn(async move {
        let _ = Server::new(service).listen(("127.0.0.1", port)).await;
    });

    let first = get(port, "/big").await;
    let second = get(port, "/big").await;

    assert_eq!(body_of(&first).len(), 4096, "the client still got all of it");
    assert!(!is_hit(&second), "nothing that large was stored: {second}");
    assert_eq!(hits.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_streamed_body_is_passed_through_unstored() {
    let hits: Counter = Arc::new(AtomicUsize::new(0));
    let mut router = Router::new();
    let counter = Arc::clone(&hits);
    router.get("/stream", move |_req: Request| {
        let counter = Arc::clone(&counter);
        async move {
            counter.fetch_add(1, Ordering::SeqCst);
            let (tx, body) = toxi_core::Body::channel();
            tokio::spawn(async move {
                for chunk in ["one ", "two ", "three"] {
                    if tx.send(chunk).await.is_err() {
                        return;
                    }
                }
            });
            toxi_core::Response::new(http::Response::new(body))
        }
    });

    let port = free_port();
    let service = ServiceBuilder::new()
        .layer(CacheLayer::new(CacheConfig::default()))
        .service(router);
    tokio::spawn(async move {
        let _ = Server::new(service).listen(("127.0.0.1", port)).await;
    });

    let first = get(port, "/stream").await;
    let second = get(port, "/stream").await;

    assert!(first.contains("one "), "the stream reached the client: {first}");
    assert!(!is_hit(&second), "a stream is never held to be stored");
    assert_eq!(hits.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn the_cache_composes_under_another_layer() {
    use toxi_middleware::{RequestIdLayer, SecurityHeadersLayer};

    let hits: Counter = Arc::new(AtomicUsize::new(0));
    let router = counting_router(Arc::clone(&hits), "/wrapped", "inner");
    let port = free_port();

    // The point of this one: the cache is no longer forced to be outermost.
    let service = ServiceBuilder::new()
        .layer(RequestIdLayer::new())
        .layer(SecurityHeadersLayer::with_defaults())
        .layer(CacheLayer::new(CacheConfig::default()))
        .service(router);

    tokio::spawn(async move {
        let _ = Server::new(service).listen(("127.0.0.1", port)).await;
    });

    let first = get(port, "/wrapped").await;
    let second = get(port, "/wrapped").await;

    assert!(is_hit(&second), "the wrapped cache still serves: {second}");
    assert!(
        second.to_ascii_lowercase().contains("x-request-id"),
        "the layers above it still run on a hit: {second}"
    );
    assert!(second.to_ascii_lowercase().contains("x-frame-options"));
    assert!(first.starts_with("HTTP/1.1 200"));
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}
