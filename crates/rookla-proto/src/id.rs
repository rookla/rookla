//! Time-ordered 64-bit identifiers.
//!
//! Layout (most significant bit first):
//! - 1 bit: always zero, so ids fit in a signed 64-bit database column
//! - 41 bits: milliseconds since [`EPOCH_MS`] (~69 years)
//! - 10 bits: worker id (0..=1023), unique per server process
//! - 12 bits: per-millisecond sequence (0..=4095)
//!
//! IDs sort by creation time, which makes them a good primary key for
//! paginated message history.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Custom epoch: 2026-01-01T00:00:00Z in Unix milliseconds.
pub const EPOCH_MS: u64 = 1_767_225_600_000;

const TIMESTAMP_BITS: u32 = 41;
const WORKER_BITS: u32 = 10;
const SEQUENCE_BITS: u32 = 12;
/// Largest valid worker id.
pub const MAX_WORKER_ID: u16 = (1 << WORKER_BITS) - 1;
/// Largest sequence number within one millisecond.
pub const MAX_SEQUENCE: u16 = (1 << SEQUENCE_BITS) - 1;

/// A time-ordered 64-bit identifier.
///
/// Serialized as a decimal string in JSON, because JavaScript numbers
/// cannot represent all 64-bit integers exactly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Snowflake(pub u64);

impl Snowflake {
    /// Builds an id from its parts. Out-of-range parts are masked.
    pub fn from_parts(timestamp_ms: u64, worker_id: u16, sequence: u16) -> Self {
        let ts = timestamp_ms.saturating_sub(EPOCH_MS) & ((1 << TIMESTAMP_BITS) - 1);
        let worker = u64::from(worker_id & MAX_WORKER_ID);
        let seq = u64::from(sequence & MAX_SEQUENCE);
        Self((ts << (WORKER_BITS + SEQUENCE_BITS)) | (worker << SEQUENCE_BITS) | seq)
    }

    /// Creation time in Unix milliseconds.
    pub fn timestamp_ms(self) -> u64 {
        (self.0 >> (WORKER_BITS + SEQUENCE_BITS)) + EPOCH_MS
    }

    /// Worker id that generated this id.
    pub fn worker_id(self) -> u16 {
        ((self.0 >> SEQUENCE_BITS) & u64::from(MAX_WORKER_ID)) as u16
    }

    /// Sequence number within the millisecond.
    pub fn sequence(self) -> u16 {
        (self.0 & u64::from(MAX_SEQUENCE)) as u16
    }
}

impl fmt::Display for Snowflake {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A string that is not a decimal id from 0 to `i64::MAX`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidSnowflake;

impl fmt::Display for InvalidSnowflake {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid id")
    }
}

impl std::error::Error for InvalidSnowflake {}

impl FromStr for Snowflake {
    type Err = InvalidSnowflake;

    /// Accepts what an id can be: generated ids fit in 63 bits (they are
    /// stored as `BIGINT`), so larger numbers are refused rather than
    /// wrapping around to negative values.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.parse::<u64>() {
            Ok(v) if i64::try_from(v).is_ok() => Ok(Self(v)),
            _ => Err(InvalidSnowflake),
        }
    }
}

impl Serialize for Snowflake {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Snowflake {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_parts() {
        let ts = EPOCH_MS + 123_456_789;
        let id = Snowflake::from_parts(ts, 42, 7);
        assert_eq!(id.timestamp_ms(), ts);
        assert_eq!(id.worker_id(), 42);
        assert_eq!(id.sequence(), 7);
    }

    #[test]
    fn ordered_by_time() {
        let a = Snowflake::from_parts(EPOCH_MS + 1, MAX_WORKER_ID, MAX_SEQUENCE);
        let b = Snowflake::from_parts(EPOCH_MS + 2, 0, 0);
        assert!(a < b);
    }

    #[test]
    fn fits_in_i64() {
        let max = Snowflake::from_parts(u64::MAX, MAX_WORKER_ID, MAX_SEQUENCE);
        assert!(i64::try_from(max.0).is_ok());
    }

    #[test]
    fn json_is_string() {
        let id = Snowflake(i64::MAX as u64);
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, format!("\"{}\"", i64::MAX));
        let back: Snowflake = serde_json::from_str(&json).unwrap();
        assert_eq!(back, id);
    }

    #[test]
    fn refuses_ids_beyond_i64() {
        let too_big = format!("\"{}\"", i64::MAX as u64 + 1);
        assert!(serde_json::from_str::<Snowflake>(&too_big).is_err());
        assert!("-1".parse::<Snowflake>().is_err());
        assert!("".parse::<Snowflake>().is_err());
    }
}
