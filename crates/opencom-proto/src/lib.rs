//! Shared protocol types for OpenCom.
//!
//! Everything that travels over the wire between clients and servers, or
//! between federated servers, is defined here so both sides agree on it.

pub mod discovery;
pub mod id;
pub mod user_id;

pub use discovery::{PublicSigningKey, WellKnown};
pub use id::Snowflake;
pub use user_id::{UserId, UserIdError};

/// Version of the OpenCom protocol implemented by this crate.
pub const PROTOCOL_VERSION: &str = "0.1";
