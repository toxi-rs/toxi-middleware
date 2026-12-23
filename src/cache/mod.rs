//! Response caching: store what a handler returned, serve it again.
//!
//! ```rust
//! use std::time::Duration;
//! use toxi_middleware::CacheLayer;
//!
//! let _layer = CacheLayer::builder()
//!     .max_entries(5_000)
//!     .max_bytes(32 * 1024 * 1024)
//!     .default_ttl(Duration::from_secs(60))
//!     .build();
//! ```
//!
//! One [`CacheLayer`] holds one store. Cloning the layer, and every service
//! it builds, shares that store, so a stack built once and handed to a
//! server with several workers is one cache and not one per worker.
//!
//! ## What is keyed
//!
//! The method, the full URI including its query, and the request's
//! `accept-encoding`. For a `POST`, when [`CacheConfig::cache_post`] is on,
//! a digest of the request body as well: two `POST`s to one URI differ only
//! in the body, and without it the second caller would be handed the
//! first one's answer.
//!
//! `accept-encoding` is in the key in the order the client sent it, because
//! [`CompressLayer`](crate::CompressLayer) picks the first encoding it
//! recognises from that list. The layer works on either side of the
//! compressor: outside it the stored body is already encoded, inside it the
//! stored body is plain and is encoded after each hit.
//!
//! ## What it refuses to store
//!
//! - Any method other than `GET` or `POST`, and either of those when
//!   [`CacheConfig::cache_get`] or [`CacheConfig::cache_post`] is off.
//! - Anything but a success status.
//! - A response carrying `set-cookie`, which is per caller by definition.
//! - A response whose `cache-control` says `no-store`, `private`,
//!   `no-cache` or `max-age=0`. `no-cache` means revalidate before reuse,
//!   and nothing here can revalidate, so it keeps nothing instead.
//! - A response whose `vary` names anything other than `accept-encoding`,
//!   `*` included. That is the only header in the key, so it is the only
//!   one that can be honoured.
//! - A request carrying `cache-control: no-store`. A request carrying
//!   `no-cache` reaches the handler, and that fresh answer is still stored
//!   for the next caller who does not ask for one.
//!
//! ## Streaming bodies are passed through, never buffered
//!
//! A response is stored only when its body reports an exact length and that
//! length is within [`CacheConfig::max_body_bytes`]. A streamed body has no
//! exact length and the only way to learn one is to hold all of it, so it
//! goes to the client untouched and nothing is stored. The same rule
//! applies to a `POST` body on the way in. Nothing is ever collected
//! without knowing its size first.
//!
//! ## What a hit looks like
//!
//! The stored status, headers and body, plus `age` in seconds and
//! `x-cache: HIT`. A response that came from the handler carries neither.

mod policy;
mod service;
mod store;

#[cfg(test)]
mod tests;

pub use service::CacheMiddleware;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use http::Method;
use tower::Layer;

use store::Store;

/// Configuration for the caching middleware.
#[derive(Clone, Debug)]
pub struct CacheConfig {
    /// Maximum number of entries the store holds.
    pub max_entries: usize,
    /// Maximum total size of the store, in bytes. Counts each entry's body,
    /// its headers and its key.
    pub max_bytes: usize,
    /// Largest body that will be held. Anything above this, and anything
    /// whose length is not known in advance, is passed through unstored.
    pub max_body_bytes: usize,
    /// How long a stored response stays fresh, unless the response's own
    /// `cache-control: max-age` is shorter or longer.
    pub default_ttl: Duration,
    /// Whether `GET` responses are cached.
    pub cache_get: bool,
    /// Whether `POST` responses are cached. The request body is part of the
    /// key when this is on.
    pub cache_post: bool,
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self {
            max_entries: 1000,
            max_bytes: 64 * 1024 * 1024,
            max_body_bytes: 1024 * 1024,
            default_ttl: Duration::from_secs(300),
            cache_get: true,
            cache_post: false,
        }
    }
}

impl CacheConfig {
    fn allows(&self, method: &Method) -> bool {
        match *method {
            Method::GET => self.cache_get,
            Method::POST => self.cache_post,
            _ => false,
        }
    }
}

/// Response caching as a tower Layer.
///
/// ```rust
/// use std::time::Duration;
/// use toxi_middleware::{CacheConfig, CacheLayer};
///
/// let _built = CacheLayer::builder()
///     .default_ttl(Duration::from_secs(60))
///     .cache_post(true)
///     .build();
///
/// let _direct = CacheLayer::new(CacheConfig::default());
/// ```
#[derive(Clone)]
pub struct CacheLayer {
    config: CacheConfig,
    store: Arc<Mutex<Store>>,
}

impl CacheLayer {
    /// Create a `CacheLayer`, and the store behind it, from a config.
    pub fn new(config: CacheConfig) -> Self {
        let store = Store::new(config.max_entries, config.max_bytes);
        Self {
            config,
            store: Arc::new(Mutex::new(store)),
        }
    }

    /// Create a builder for constructing a `CacheLayer` with a fluent API.
    pub fn builder() -> CacheLayerBuilder {
        CacheLayerBuilder::new()
    }
}

impl<S> Layer<S> for CacheLayer {
    type Service = CacheMiddleware<S>;

    fn layer(&self, inner: S) -> Self::Service {
        CacheMiddleware {
            inner,
            config: self.config.clone(),
            store: Arc::clone(&self.store),
        }
    }
}

/// Builder for [`CacheLayer`].
pub struct CacheLayerBuilder {
    config: CacheConfig,
}

impl Default for CacheLayerBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl CacheLayerBuilder {
    /// Create a new `CacheLayerBuilder` with default settings.
    pub fn new() -> Self {
        Self {
            config: CacheConfig::default(),
        }
    }

    /// Set the maximum number of cache entries.
    pub fn max_entries(mut self, max: usize) -> Self {
        self.config.max_entries = max;
        self
    }

    /// Set the ceiling on the whole store, in bytes.
    pub fn max_bytes(mut self, max: usize) -> Self {
        self.config.max_bytes = max;
        self
    }

    /// Set the largest body that will be held, in bytes.
    pub fn max_body_bytes(mut self, max: usize) -> Self {
        self.config.max_body_bytes = max;
        self
    }

    /// Set the default TTL for cached responses.
    pub fn default_ttl(mut self, ttl: Duration) -> Self {
        self.config.default_ttl = ttl;
        self
    }

    /// Enable or disable caching of GET responses.
    pub fn cache_get(mut self, enable: bool) -> Self {
        self.config.cache_get = enable;
        self
    }

    /// Enable or disable caching of POST responses.
    pub fn cache_post(mut self, enable: bool) -> Self {
        self.config.cache_post = enable;
        self
    }

    /// Build the `CacheLayer` with the configured settings.
    pub fn build(self) -> CacheLayer {
        CacheLayer::new(self.config)
    }
}
