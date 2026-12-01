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
    /// Per client IP for register, login and refresh.
    pub auth: Rule,
    /// Per user for sending messages.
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
}

struct Bucket {
    tokens: f64,
    updated: Instant,
}

/// In-process token buckets.
#[derive(Default)]
pub struct MemoryLimiter {
    buckets: Mutex<HashMap<String, Bucket>>,
}

/// Buckets idle this long are full again and can be dropped.
const IDLE_EVICT: Duration = Duration::from_secs(3600);
const PRUNE_ABOVE: usize = 50_000;

impl RateLimiter for MemoryLimiter {
    fn check(&self, key: &str, rule: Rule) -> Result<(), Duration> {
        let now = Instant::now();
        let mut buckets = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        if buckets.len() > PRUNE_ABOVE {
            buckets.retain(|_, b| now.duration_since(b.updated) < IDLE_EVICT);
        }
        let burst = f64::from(rule.burst);
        let rate = burst / rule.per.as_secs_f64();
        let bucket = buckets.entry(key.to_owned()).or_insert(Bucket {
            tokens: burst,
            updated: now,
        });
        let elapsed = now.duration_since(bucket.updated).as_secs_f64();
        bucket.tokens = (bucket.tokens + elapsed * rate).min(burst);
        bucket.updated = now;
        if bucket.tokens >= 1.0 {
            bucket.tokens -= 1.0;
            Ok(())
        } else {
            Err(Duration::from_secs_f64((1.0 - bucket.tokens) / rate))
        }
    }
}

/// A limiter that allows everything (rate limiting disabled).
pub struct NoLimiter;

impl RateLimiter for NoLimiter {
    fn check(&self, _key: &str, _rule: Rule) -> Result<(), Duration> {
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
            assert!(limiter.check("a", rule).is_ok());
        }
        let wait = limiter.check("a", rule).unwrap_err();
        assert!(wait > Duration::from_secs(15) && wait <= Duration::from_secs(20));
        assert!(limiter.check("b", rule).is_ok(), "keys are independent");
    }
}
