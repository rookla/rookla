//! Shared protocol types for Rookla.
//!
//! Everything that travels over the wire between clients and servers, or
//! between federated servers, is defined here so both sides agree on it.

pub mod api;
pub mod discovery;
pub mod e2ee;
pub mod federation;
pub mod gateway;
pub mod id;
pub mod moderation;
pub mod permissions;
pub mod push;
pub mod user_id;
pub mod voice;

pub use discovery::{PublicSigningKey, WellKnown, WellKnownDelegation, RETIRED_KEY_GRACE_SECS};
pub use id::Snowflake;
pub use permissions::Permissions;
pub use user_id::{UserId, UserIdError};

/// Version of the Rookla protocol implemented by this crate.
pub const PROTOCOL_VERSION: &str = "0.1";
