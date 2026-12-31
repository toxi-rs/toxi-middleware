//! With no header and no key, the limit is per client address, over a
//! real socket. Two loopback addresses stand for two clients.

use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use toxi_core::{Response, Result, Router, Server};
use toxi_middleware::{RateLimitConfig, RateLimitLayer, ServiceBuilder};

async fn hello() -> Result<Response> {
    Ok(Response::text("hi"))
}

async fn get_from(server: SocketAddr, from: [u8; 4]) -> String {
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind(SocketAddr::from((from, 0))).unwrap();
    let mut stream = socket.connect(server).await.unwrap();
    stream
        .write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut out = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut out)).await;
    String::from_utf8_lossy(&out).lines().next().unwrap_or_default().to_string()
}

#[tokio::test]
async fn each_peer_address_gets_its_own_allowance() {
    let mut router = Router::new();
    router.get("/", hello);
    let config = RateLimitConfig { requests_per_minute: 1, requests_per_hour: None };
    let service = ServiceBuilder::new().layer(RateLimitLayer::new(config)).service(router);

    let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = probe.local_addr().unwrap();
    drop(probe);
    tokio::spawn(async move {
        let _ = Server::new(service).workers(1).listen(addr).await;
    });
    for _ in 0..200 {
        if tokio::net::TcpStream::connect(addr).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // the readiness probe above made no request, so the first one counts
    assert_eq!(get_from(addr, [127, 0, 0, 1]).await, "HTTP/1.1 200 OK");
    assert_eq!(get_from(addr, [127, 0, 0, 1]).await, "HTTP/1.1 429 Too Many Requests");
    assert_eq!(get_from(addr, [127, 0, 0, 2]).await, "HTTP/1.1 200 OK");
}
