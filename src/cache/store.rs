//! The bounded store behind [`CacheLayer`](super::CacheLayer).
//!
//! Two ceilings, because one is not enough: a count of entries and a total
//! of bytes. A response cache holding a thousand 4 MB entries and one
//! holding a thousand 200 byte entries are not the same thing, and only the
//! first one is a problem.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use http::header::AGE;
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use toxi_core::types::Body;
use toxi_core::ToxiResponse;

/// Goes on every response served from the store.
pub(super) const X_CACHE: HeaderName = HeaderName::from_static("x-cache");

/// A whole response, ready to be handed out again.
pub(super) struct Stored {
    status: StatusCode,
    headers: HeaderMap,
    body: Bytes,
    stored_at: Instant,
    expires_at: Instant,
    footprint: usize,
    /// CLOCK second chance bit. The whole store sits behind one mutex, so a
    /// plain `bool` does what an atomic would.
    referenced: bool,
}

impl Stored {
    pub(super) fn new(
        status: StatusCode,
        headers: HeaderMap,
        body: Bytes,
        ttl: Duration,
        key_len: usize,
    ) -> Self {
        let now = Instant::now();
        let footprint =
            key_len + body.len() + header_bytes(&headers) + std::mem::size_of::<Stored>();
        Self {
            status,
            headers,
            body,
            stored_at: now,
            expires_at: now + ttl,
            footprint,
            referenced: false,
        }
    }

    fn is_expired(&self) -> bool {
        Instant::now() >= self.expires_at
    }

    /// Rebuild the response, with `age` and `x-cache: HIT` on it.
    pub(super) fn replay(&self) -> ToxiResponse {
        let mut response = http::Response::new(Body::from(self.body.clone()));
        *response.status_mut() = self.status;
        *response.headers_mut() = self.headers.clone();

        let age = self.stored_at.elapsed().as_secs();
        if let Ok(value) = HeaderValue::from_str(&age.to_string()) {
            response.headers_mut().insert(AGE, value);
        }
        response
            .headers_mut()
            .insert(X_CACHE, HeaderValue::from_static("HIT"));

        ToxiResponse(response)
    }
}

fn header_bytes(headers: &HeaderMap) -> usize {
    headers
        .iter()
        .map(|(name, value)| name.as_str().len() + value.len())
        .sum()
}

pub(super) struct Store {
    map: HashMap<Arc<str>, Stored>,
    /// CLOCK hand order. Holds keys that may already be gone; those are
    /// skipped on eviction and dropped when the ring is compacted.
    ring: VecDeque<Arc<str>>,
    max_entries: usize,
    max_bytes: usize,
    bytes: usize,
}

impl Store {
    pub(super) fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            map: HashMap::new(),
            ring: VecDeque::new(),
            max_entries: max_entries.max(1),
            max_bytes: max_bytes.max(1),
            bytes: 0,
        }
    }

    /// The live entry under `key`, if there is one. Expiry is checked here
    /// rather than on a timer, so a key nobody asks for costs nothing until
    /// the capacity pushes it out.
    pub(super) fn get(&mut self, key: &str) -> Option<&Stored> {
        if self.map.get(key).is_some_and(Stored::is_expired) {
            self.discard(key);
            return None;
        }
        let entry = self.map.get_mut(key)?;
        entry.referenced = true;
        Some(entry)
    }

    pub(super) fn insert(&mut self, key: &str, entry: Stored) {
        // One entry that alone would blow the ceiling is refused rather than
        // emptying the store to fit it.
        if entry.footprint > self.max_bytes {
            return;
        }
        self.discard(key);

        while self.map.len() >= self.max_entries
            || self.bytes + entry.footprint > self.max_bytes
        {
            if !self.evict_one() {
                break;
            }
        }

        let shared: Arc<str> = Arc::from(key);
        self.bytes += entry.footprint;
        self.ring.push_back(Arc::clone(&shared));
        self.map.insert(shared, entry);
        self.compact();
    }

    fn discard(&mut self, key: &str) {
        if let Some(old) = self.map.remove(key) {
            self.bytes -= old.footprint;
        }
    }

    fn evict_one(&mut self) -> bool {
        let mut chances = self.ring.len();
        while let Some(key) = self.ring.pop_front() {
            let Some(entry) = self.map.get_mut(&key) else {
                continue; // a ring slot for a key that is already gone
            };
            if chances > 0 && std::mem::replace(&mut entry.referenced, false) {
                chances -= 1;
                self.ring.push_back(key);
                continue;
            }
            let footprint = entry.footprint;
            self.map.remove(&key);
            self.bytes -= footprint;
            return true;
        }
        false
    }

    /// Drop ring slots that no longer name a live entry. The ring grows by
    /// at most one per write and shrinks only here, so the threshold sits
    /// above the live size: each pass is linear in what it clears and
    /// cannot run again until as many writes have gone by.
    fn compact(&mut self) {
        let slack = 2 * self.map.len() + 64;
        if self.ring.len() > slack {
            let map = &self.map;
            self.ring.retain(|k| map.contains_key(k));
        }
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.map.len()
    }

    #[cfg(test)]
    pub(super) fn bytes(&self) -> usize {
        self.bytes
    }
}
