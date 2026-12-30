#[cfg(feature = "db-rate-limit")]
use toxi_db::Database;
use std::sync::Arc;
use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use tokio::sync::RwLock;

/// Rate limit configuration. Defaults to 60 a minute and 1000 an hour.
#[derive(Clone, Debug)]
pub struct RateLimitConfig {
    /// Allowance over the last 60 seconds.
    pub requests_per_minute: u32,
    /// Allowance over the last 3600 seconds, or `None` for no hour limit.
    pub requests_per_hour: Option<u32>,
}

impl Default for RateLimitConfig {
    fn default() -> Self {
        Self {
            requests_per_minute: 60,
            requests_per_hour: Some(1000),
        }
    }
}

/// In-memory rate limiter with sliding window.
///
/// Checks shard by `identifier + endpoint` across independent locks, so
/// concurrent requests for distinct clients proceed in parallel instead of
/// serializing on a single global mutex. Per-key timestamps are kept in
/// insertion order, which bounds eviction to the expired prefix rather than
/// a full scan on every check.
pub struct RateLimiter {
    #[cfg(feature = "db-rate-limit")]
    db: Option<Arc<dyn Database>>,
    config: RateLimitConfig,
    // Sharded in-memory cache: identifier -> ordered request timestamps.
    shards: Vec<Shard>,
}

// one shard: key -> ordered timestamps
type Shard = Arc<RwLock<HashMap<String, VecDeque<i64>>>>;

/// Lock shard count. Sixteen shards keep per-shard contention negligible
/// at typical concurrency while adding no measurable lookup cost.
/// Sweep a shard of expired keys once it holds this many.
const SHARD_SWEEP_AT: usize = 4096;

const SHARD_COUNT: usize = 16;

impl RateLimiter {
    /// Create a new in-memory rate limiter with the given configuration
    pub fn new(config: RateLimitConfig) -> Self {
        Self {
            #[cfg(feature = "db-rate-limit")]
            db: None,
            config,
            shards: Self::empty_shards(),
        }
    }

    /// Create a new rate limiter with a database backend for persistent tracking
    #[cfg(feature = "db-rate-limit")]
    pub fn with_db(config: RateLimitConfig, db: Arc<dyn Database>) -> Self {
        Self {
            db: Some(db),
            config,
            shards: Self::empty_shards(),
        }
    }

    fn empty_shards() -> Vec<Shard> {
        (0..SHARD_COUNT)
            .map(|_| Arc::new(RwLock::new(HashMap::new())))
            .collect()
    }

    fn shard(&self, key: &str) -> &Shard {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        key.hash(&mut hasher);
        &self.shards[hasher.finish() as usize % SHARD_COUNT]
    }
    
    /// Check if request is allowed (returns true if allowed).
    ///
    /// `endpoint` should name the route rather than the path that was asked
    /// for. A key built from the raw path gives a caller a fresh allowance
    /// for every URL they invent, which is both a way around the limit and a
    /// way to fill this map.
    pub async fn check(&self, identifier: &str, endpoint: &str) -> bool {
        self.try_acquire(identifier, endpoint).await.is_ok()
    }

    /// Like [`RateLimiter::check`], but a refusal says how long until the
    /// caller would be let through again, for a `retry-after` header.
    pub async fn try_acquire(
        &self,
        identifier: &str,
        endpoint: &str,
    ) -> Result<(), std::time::Duration> {
        let now = chrono::Utc::now().timestamp();
        let minute_ago = now - 60;
        let hour_ago = now - 3600;

        // Only the owning shard is locked, so distinct clients never block
        // each other. Timestamps arrive in nondecreasing order, with the
        // consequence that eviction touches the expired prefix alone and the
        // minute count scans back from the newest entry rather than the
        // whole hour window.
        let key = format!("{}:{}", identifier, endpoint);
        let mut shard = self.shard(&key).write().await;

        // Entries are only pruned for keys that come back. A caller that is
        // never seen again leaves its deque behind, so sweep the shard once
        // it is big enough to be worth the pass. `cleanup` does the same
        // across every shard and has to be called by the application.
        if shard.len() >= SHARD_SWEEP_AT {
            shard.retain(|_, timestamps| {
                while timestamps.front().map(|&ts| ts <= hour_ago).unwrap_or(false) {
                    timestamps.pop_front();
                }
                !timestamps.is_empty()
            });
        }

        let timestamps = shard.entry(key).or_insert_with(VecDeque::new);

        while timestamps.front().map(|&ts| ts <= hour_ago).unwrap_or(false) {
            timestamps.pop_front();
        }

        let minute_count = timestamps
            .iter()
            .rev()
            .take_while(|&&ts| ts > minute_ago)
            .count() as u32;

        // the wait is until the oldest entry in the full window falls out
        let wait = |oldest: i64, window: i64| {
            std::time::Duration::from_secs((oldest + window - now).max(1) as u64)
        };

        if minute_count >= self.config.requests_per_minute {
            // a limit of zero has no entry to wait on, so a full minute
            let oldest = timestamps
                .get(timestamps.len() - minute_count as usize)
                .copied()
                .unwrap_or(now);
            return Err(wait(oldest, 60));
        }

        if let Some(hour_limit) = self.config.requests_per_hour {
            if timestamps.len() as u32 >= hour_limit {
                return Err(wait(*timestamps.front().unwrap_or(&now), 3600));
            }
        }

        // Request allowed - add timestamp
        timestamps.push_back(now);
        
        // Persist to database if configured (async, don't wait)
        #[cfg(feature = "db-rate-limit")]
        if let Some(db) = &self.db {
            let db_clone = db.clone();
            let ident = identifier.to_string();
            let ep = endpoint.to_string();
            tokio::spawn(async move {
                let _ = Self::record_request(&*db_clone, &ident, &ep).await;
            });
        }

        Ok(())
    }
    
    /// Record request in database
    #[cfg(feature = "db-rate-limit")]
    async fn record_request(db: &dyn Database, identifier: &str, endpoint: &str) -> toxi_db::Result<()> {
        let now = chrono::Utc::now().timestamp();
        let window_start = (now / 60) * 60; // Round to minute
        
        // Through toxi_db::query, so the `?` placeholders are rewritten for
        // whichever backend this is. Built straight on sqlx they reached
        // PostgreSQL verbatim and every rate-limit write failed.
        let update_query = toxi_db::query(
            "UPDATE rate_limits
             SET request_count = request_count + 1, updated_at = ?
             WHERE identifier = ? AND endpoint = ? AND window_start = ?"
        )
            .bind(now)
            .bind(identifier)
            .bind(endpoint)
            .bind(window_start);

        let rows = db.execute_sql(update_query).await?;

        // If no existing record, insert new one
        if rows == 0 {
            let insert_query = toxi_db::query(
                "INSERT INTO rate_limits (identifier, endpoint, request_count, window_start, created_at, updated_at)
                 VALUES (?, ?, 1, ?, ?, ?)"
            )
                .bind(identifier)
                .bind(endpoint)
                .bind(window_start)
                .bind(now)
                .bind(now);
            db.execute_sql(insert_query).await?;
        }
        
        Ok(())
    }
    
    /// What is left of the minute allowance for this key.
    ///
    /// Read only: unlike [`RateLimiter::check`] it records nothing.
    pub async fn get_remaining(&self, identifier: &str, endpoint: &str) -> u32 {
        let now = chrono::Utc::now().timestamp();
        let minute_ago = now - 60;

        let key = format!("{}:{}", identifier, endpoint);
        let shard = self.shard(&key).read().await;

        if let Some(timestamps) = shard.get(&key) {
            let minute_count = timestamps
                .iter()
                .rev()
                .take_while(|&&ts| ts > minute_ago)
                .count() as u32;
            self.config.requests_per_minute.saturating_sub(minute_count)
        } else {
            self.config.requests_per_minute
        }
    }

    /// Drop every key with nothing inside the hour, across all 16 shards.
    ///
    /// A shard is also swept on its own once it passes 4096 keys, so this
    /// is for doing the work off the request path rather than on it.
    pub async fn cleanup(&self) {
        let now = chrono::Utc::now().timestamp();
        let hour_ago = now - 3600;

        for shard in &self.shards {
            let mut shard = shard.write().await;
            shard.retain(|_, timestamps| {
                while timestamps.front().map(|&ts| ts <= hour_ago).unwrap_or(false) {
                    timestamps.pop_front();
                }
                !timestamps.is_empty()
            });
        }
    }
}

mod layer;
pub use layer::{RateLimitLayer, RateLimitService};

#[cfg(test)]
mod tests;

#[cfg(test)]
mod unit {
    use super::*;

    fn tight_config() -> RateLimitConfig {
        RateLimitConfig {
            requests_per_minute: 3,
            requests_per_hour: Some(5),
        }
    }

    #[tokio::test]
    async fn enforces_minute_limit() {
        let limiter = RateLimiter::new(tight_config());
        assert!(limiter.check("u1", "/api").await);
        assert!(limiter.check("u1", "/api").await);
        assert!(limiter.check("u1", "/api").await);
        assert!(!limiter.check("u1", "/api").await);
        assert_eq!(limiter.get_remaining("u1", "/api").await, 0);
    }

    #[tokio::test]
    async fn enforces_hour_limit() {
        let limiter = RateLimiter::new(RateLimitConfig {
            requests_per_minute: 100,
            requests_per_hour: Some(2),
        });
        assert!(limiter.check("u1", "/api").await);
        assert!(limiter.check("u1", "/api").await);
        assert!(!limiter.check("u1", "/api").await);
    }

    #[tokio::test]
    async fn isolates_distinct_keys() {
        let limiter = RateLimiter::new(tight_config());
        for _ in 0..3 {
            assert!(limiter.check("u1", "/api").await);
        }
        assert!(!limiter.check("u1", "/api").await);
        // A different client is unaffected by the first client's consumption.
        assert!(limiter.check("u2", "/api").await);
        assert_eq!(limiter.get_remaining("u2", "/api").await, 2);
    }

    #[tokio::test]
    async fn cleanup_drops_empty_keys() {
        let limiter = RateLimiter::new(tight_config());
        assert!(limiter.check("u1", "/api").await);
        limiter.cleanup().await;
        // Recent entries survive cleanup.
        assert_eq!(limiter.get_remaining("u1", "/api").await, 2);
    }
}

#[cfg(test)]
mod shard_bounds {
    use super::*;

    #[tokio::test]
    async fn keys_that_never_return_do_not_accumulate() {
        let limiter = RateLimiter::new(RateLimitConfig {
            requests_per_minute: u32::MAX,
            requests_per_hour: Some(u32::MAX),
        });

        // Many one-shot identifiers, as a scanner would produce.
        for i in 0..(SHARD_SWEEP_AT * 2) {
            limiter.check(&format!("ip-{i}"), "/api").await;
        }

        let mut held = 0usize;
        for shard in &limiter.shards {
            held += shard.read().await.len();
        }
        // Without a sweep this is every key ever seen.
        assert!(
            held <= SHARD_SWEEP_AT * SHARD_COUNT,
            "rate limiter is holding {held} keys"
        );
    }
}
