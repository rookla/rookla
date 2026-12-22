//! Rate limiting with token buckets.
//!
//! The [`RateLimiter`] trait keeps the policy independent of the storage:
//! [`MemoryLimiter`] is exact for a single node. A cluster needs a shared
//! implementation (e.g. Redis or NATS KV) behind the same trait.

use std::collections::HashMap;
use std::fmt;
use std::str::FromStr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Allows `burst` requests at once, refilled evenly over `per`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rule {
    pub burst: u32,
    pub per: Duration,
}

impl Rule {
    pub const fn new(burst: u32, per_secs: u64) -> Self {
        Self {
            burst,
            per: Duration::from_secs(per_secs),
        }
    }
}

impl FromStr for Rule {
    type Err = String;

    /// Parses `"<count>/<seconds>"`, e.g. `"10/60"`.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (count, secs) = s
            .split_once('/')
            .ok_or_else(|| format!("expected <count>/<seconds>, got {s:?}"))?;
        let burst: u32 = count
            .trim()
            .parse()
            .map_err(|_| format!("bad count in {s:?}"))?;
        let secs: u64 = secs
            .trim()
            .parse()
            .map_err(|_| format!("bad seconds in {s:?}"))?;
        if burst == 0 || secs == 0 {
            return Err(format!("count and seconds must be positive in {s:?}"));
        }
        Ok(Self::new(burst, secs))
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.burst, self.per.as_secs())
    }
}

/// Per-action limits. See `Config::from_env` for the variables.
#[derive(Debug, Clone, PartialEq)]
pub struct RateLimits {
    pub enabled: bool,
    /// Per client IP for registering and password resets, and separately
    /// for logins.
    pub auth: Rule,
    /// Per client IP for refreshing sessions: many people can share one
    /// address, and their open apps all refresh.
    pub refresh: Rule,
    /// Per username for login attempts, so guessing one account's password
    /// from many addresses is bounded too.
    pub login: Rule,
    /// Per user for all requests that change something, on top of the
    /// specific limits.
    pub writes: Rule,
    /// Per user for sending and editing messages.
    pub messages: Rule,
    /// Per user for creating invites.
    pub invites: Rule,
    /// Per user for creating guilds.
    pub guilds: Rule,
    /// Per user for opening DMs.
    pub dms: Rule,
    /// Per user for filing reports.
    pub reports: Rule,
    /// Federation: per client IP and per origin server for S2S calls, per
    /// IP for federated sessions, per user for minting federation tokens.
    pub federation: Rule,
    /// Per client IP for opening gateway connections.
    pub gateway: Rule,
    /// Per user for voice join tokens.
    pub voice: Rule,
    /// Per user for end-to-end encryption calls (devices, key packages,
    /// commits, backup).
    pub keys: Rule,
    /// Per user for link previews (pages and images).
    pub previews: Rule,
    /// Per user for uploading attachments and avatars.
    pub uploads: Rule,
    /// Concurrent gateway connections per user.
    pub gateway_connections: u32,
}

impl Default for RateLimits {
    fn default() -> Self {
        Self {
            enabled: true,
            auth: Rule::new(10, 60),
            refresh: Rule::new(120, 60),
            login: Rule::new(10, 600),
            writes: Rule::new(300, 60),
            messages: Rule::new(10, 10),
            invites: Rule::new(10, 300),
            guilds: Rule::new(10, 3600),
            dms: Rule::new(20, 600),
            reports: Rule::new(10, 600),
            federation: Rule::new(60, 60),
            gateway: Rule::new(30, 60),
            voice: Rule::new(20, 60),
            keys: Rule::new(120, 60),
            previews: Rule::new(60, 60),
            uploads: Rule::new(30, 60),
            gateway_connections: 10,
        }
    }
}

pub trait RateLimiter: Send + Sync {
    /// Takes one token for `key`. On failure returns how long to wait.
    fn check(&self, key: &str, rule: Rule) -> Result<(), Duration>;
    /// Like `check`, but takes nothing: for limits on failures only.
    fn peek(&self, key: &str, rule: Rule) -> Result<(), Duration>;
}

struct Bucket {
    tokens: f64,
    updated: Instant,
    /// When the bucket is full again and can be forgotten.
    full_at: Instant,
}

/// In-process token buckets.
pub struct MemoryLimiter {
    state: Mutex<Buckets>,
    prune_above: usize,
    max_buckets: usize,
}

struct Buckets {
    map: HashMap<String, Bucket>,
    next_prune: Instant,
}

impl Default for MemoryLimiter {
    fn default() -> Self {
        Self::with_capacity(PRUNE_ABOVE, MAX_BUCKETS)
    }
}

/// Above this many buckets, full ones are dropped (at most once per
/// [`PRUNE_EVERY`], so the scan doesn't run on every request).
const PRUNE_ABOVE: usize = 50_000;
const PRUNE_EVERY: Duration = Duration::from_secs(1);
/// Hard cap on remembered buckets. Beyond it new keys are not tracked
/// (they get a fresh bucket each time) while existing buckets keep their
/// limits; reaching it needs far more distinct clients than one attacker
/// has, since IPv6 clients are keyed by their /64.
const MAX_BUCKETS: usize = 1_000_000;

impl MemoryLimiter {
    fn with_capacity(prune_above: usize, max_buckets: usize) -> Self {
        Self {
            state: Mutex::new(Buckets {
                map: HashMap::new(),
                next_prune: Instant::now(),
            }),
            prune_above,
            max_buckets,
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.state.lock().unwrap().map.len()
    }
}

impl RateLimiter for MemoryLimiter {
    fn check(&self, key: &str, rule: Rule) -> Result<(), Duration> {
        let now = Instant::now();
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.map.len() > self.prune_above && now >= state.next_prune {
            state.map.retain(|_, b| b.full_at > now);
            state.next_prune = now + PRUNE_EVERY;
        }
        let burst = f64::from(rule.burst);
        let rate = burst / rule.per.as_secs_f64();
        let tracked = state.map.contains_key(key) || state.map.len() < self.max_buckets;
        let mut fresh = Bucket {
            tokens: burst,
            updated: now,
            full_at: now,
        };
        let bucket = if tracked {
            state.map.entry(key.to_owned()).or_insert(fresh)
        } else {
            &mut fresh
        };
        let elapsed = now.duration_since(bucket.updated).as_secs_f64();
        bucket.tokens = (bucket.tokens + elapsed * rate).min(burst);
        bucket.updated = now;
        let result = if bucket.tokens >= 1.0 {
            bucket.tokens -= 1.0;
            Ok(())
        } else {
            Err(Duration::from_secs_f64((1.0 - bucket.tokens) / rate))
        };
        bucket.full_at = now + Duration::from_secs_f64((burst - bucket.tokens) / rate);
        result
    }

    fn peek(&self, key: &str, rule: Rule) -> Result<(), Duration> {
        let now = Instant::now();
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(bucket) = state.map.get(key) else {
            return Ok(());
        };
        let rate = f64::from(rule.burst) / rule.per.as_secs_f64();
        let tokens = bucket.tokens + now.duration_since(bucket.updated).as_secs_f64() * rate;
        if tokens >= 1.0 {
            Ok(())
        } else {
            Err(Duration::from_secs_f64((1.0 - tokens) / rate))
        }
    }
}

/// A limiter that allows everything (rate limiting disabled).
pub struct NoLimiter;

impl RateLimiter for NoLimiter {
    fn check(&self, _key: &str, _rule: Rule) -> Result<(), Duration> {
        Ok(())
    }

    fn peek(&self, _key: &str, _rule: Rule) -> Result<(), Duration> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rules() {
        assert_eq!("10/60".parse::<Rule>(), Ok(Rule::new(10, 60)));
        assert!("0/60".parse::<Rule>().is_err());
        assert!("ten".parse::<Rule>().is_err());
        assert_eq!(Rule::new(3, 5).to_string(), "3/5");
    }

    #[test]
    fn allows_burst_then_limits_per_key() {
        let limiter = MemoryLimiter::default();
        let rule = Rule::new(3, 60);
        for _ in 0..3 {
            assert!(limiter.peek("a", rule).is_ok());
            assert!(limiter.check("a", rule).is_ok());
        }
        assert!(limiter.peek("a", rule).is_err());
        let wait = limiter.check("a", rule).unwrap_err();
        assert!(wait > Duration::from_secs(15) && wait <= Duration::from_secs(20));
        assert!(limiter.check("b", rule).is_ok(), "keys are independent");
    }

    #[test]
    fn full_buckets_are_pruned_and_the_map_is_capped() {
        let limiter = MemoryLimiter::with_capacity(2, 4);
        // Refills within a millisecond, so the buckets are full right away.
        let quick = Rule {
            burst: 1,
            per: Duration::from_millis(1),
        };
        for key in ["a", "b", "c"] {
            assert!(limiter.check(key, quick).is_ok());
        }
        std::thread::sleep(Duration::from_millis(5));
        assert!(limiter.check("d", quick).is_ok());
        assert_eq!(limiter.len(), 1, "full buckets were dropped");

        // At the cap, existing buckets keep their limits and new keys are
        // not remembered.
        let slow = Rule::new(1, 60);
        for key in ["s1", "s2", "s3"] {
            assert!(limiter.check(key, slow).is_ok());
        }
        assert_eq!(limiter.len(), 4);
        assert!(limiter.check("new", slow).is_ok());
        assert!(limiter.check("new", slow).is_ok());
        assert_eq!(limiter.len(), 4);
        assert!(limiter.check("s1", slow).is_err());
    }
}
