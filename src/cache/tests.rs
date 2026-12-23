//! Unit tests for the config and the store. The behaviour of the layer in
//! a stack is in `tests/cache.rs`, against a real server.

use std::time::Duration;

use bytes::Bytes;
use http::{HeaderMap, HeaderValue, StatusCode};

use super::store::{Store, Stored};
use super::*;

fn entry(body_len: usize, ttl: Duration) -> Stored {
    Stored::new(
        StatusCode::OK,
        HeaderMap::new(),
        Bytes::from(vec![b'x'; body_len]),
        ttl,
        8,
    )
}

const FOREVER: Duration = Duration::from_secs(3600);

#[test]
fn the_builder_carries_every_setting() {
    let layer = CacheLayer::builder()
        .max_entries(42)
        .max_bytes(4096)
        .max_body_bytes(512)
        .default_ttl(Duration::from_secs(5))
        .cache_get(false)
        .cache_post(true)
        .build();

    let middleware = layer.layer(());
    assert_eq!(middleware.config.max_entries, 42);
    assert_eq!(middleware.config.max_bytes, 4096);
    assert_eq!(middleware.config.max_body_bytes, 512);
    assert_eq!(middleware.config.default_ttl, Duration::from_secs(5));
    assert!(!middleware.config.cache_get);
    assert!(middleware.config.cache_post);
}

#[test]
fn the_method_policy_is_the_config() {
    let config = CacheConfig {
        cache_get: true,
        cache_post: false,
        ..CacheConfig::default()
    };
    assert!(config.allows(&Method::GET));
    assert!(!config.allows(&Method::POST));
    assert!(!config.allows(&Method::PUT));
    assert!(!config.allows(&Method::DELETE));

    let both = CacheConfig {
        cache_post: true,
        ..config
    };
    assert!(both.allows(&Method::POST));
}

#[test]
fn every_service_the_layer_builds_shares_one_store() {
    let layer = CacheLayer::builder().build();
    let one = layer.layer(());
    let two = layer.clone().layer(());
    assert!(Arc::ptr_eq(&one.store, &two.store));
}

#[test]
fn a_stored_response_comes_back_with_age_and_a_hit_marker() {
    let mut store = Store::new(8, 1 << 20);
    store.insert("k", entry(4, FOREVER));

    let replayed = store.get("k").expect("it is live").replay();
    assert_eq!(replayed.status(), StatusCode::OK);
    assert_eq!(
        replayed.headers().get("x-cache"),
        Some(&HeaderValue::from_static("HIT"))
    );
    assert!(replayed.headers().contains_key(http::header::AGE));
}

#[test]
fn an_expired_entry_is_not_served_and_does_not_stay() {
    let mut store = Store::new(8, 1 << 20);
    store.insert("k", entry(4, Duration::from_millis(5)));
    assert!(store.get("k").is_some());

    std::thread::sleep(Duration::from_millis(20));
    assert!(store.get("k").is_none());
    assert_eq!(store.len(), 0, "the read dropped it");
    assert_eq!(store.bytes(), 0, "and gave its bytes back");
}

#[test]
fn the_entry_count_is_a_ceiling() {
    let mut store = Store::new(8, 1 << 30);
    for i in 0..1_000 {
        store.insert(&format!("k{i}"), entry(16, FOREVER));
    }
    assert_eq!(store.len(), 8);
}

#[test]
fn the_byte_total_is_a_ceiling_too() {
    let mut store = Store::new(10_000, 16 * 1024);
    for i in 0..1_000 {
        store.insert(&format!("k{i}"), entry(1024, FOREVER));
    }
    assert!(store.len() < 1_000, "entries were evicted: {}", store.len());
    assert!(
        store.bytes() <= 16 * 1024,
        "bytes over the ceiling: {}",
        store.bytes()
    );
}

#[test]
fn one_entry_bigger_than_the_whole_store_is_refused_not_obeyed() {
    let mut store = Store::new(8, 1024);
    store.insert("small", entry(16, FOREVER));
    store.insert("huge", entry(8192, FOREVER));

    assert!(store.get("huge").is_none(), "it was not taken");
    assert!(store.get("small").is_some(), "and did not empty the store");
}

#[test]
fn a_read_buys_an_entry_a_second_chance() {
    let mut store = Store::new(3, 1 << 30);
    for k in ["a", "b", "c"] {
        store.insert(k, entry(16, FOREVER));
    }
    store.get("a").expect("a is live");
    store.insert("d", entry(16, FOREVER));

    assert!(store.get("a").is_some(), "the one that was read survived");
    assert!(store.get("b").is_none(), "the cold one went instead");
}

#[test]
fn replacing_a_key_does_not_double_count_its_bytes() {
    let mut store = Store::new(8, 1 << 20);
    store.insert("k", entry(1024, FOREVER));
    let once = store.bytes();
    store.insert("k", entry(1024, FOREVER));

    assert_eq!(store.len(), 1);
    assert_eq!(store.bytes(), once);
}
