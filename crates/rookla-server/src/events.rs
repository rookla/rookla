//! Event bus fanning out real-time events to gateway connections.
//!
//! Events are published to a [`Topic`]: a guild (all members receive it) or
//! a single user (DMs, personal updates). Each gateway connection filters
//! the stream by the topics it is subscribed to.
//!
//! This is the in-process implementation for a single node. A NATS-backed
//! bus with the same interface (subject per topic) is planned for clusters.

use std::sync::Arc;

use rookla_proto::gateway::ServerEvent;
use rookla_proto::Snowflake;
use tokio::sync::broadcast;

/// Buffered events per subscriber before it counts as lagging and is
/// disconnected (the client then reconnects and resyncs).
const CAPACITY: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Topic {
    Guild(Snowflake),
    User(Snowflake),
}

/// An event plus its pre-serialized JSON, so it is encoded only once no
/// matter how many connections receive it.
#[derive(Debug)]
pub struct Envelope {
    pub topic: Topic,
    pub event: ServerEvent,
    pub json: String,
    /// Guild permission data, loaded by the first connection that needs it
    /// and shared by all others receiving this event.
    pub guild_snapshot: GuildSnapshotCell,
}

/// Lazily loaded [`crate::api::perms::GuildSnapshot`] (`None` on error).
#[derive(Default)]
pub struct GuildSnapshotCell(
    pub tokio::sync::OnceCell<Option<Arc<crate::api::perms::GuildSnapshot>>>,
);

impl std::fmt::Debug for GuildSnapshotCell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GuildSnapshotCell")
    }
}

#[derive(Clone)]
pub struct EventBus {
    tx: broadcast::Sender<Arc<Envelope>>,
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

impl EventBus {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(CAPACITY);
        Self { tx }
    }

    pub fn publish(&self, topic: Topic, event: ServerEvent) {
        let json = match serde_json::to_string(&event) {
            Ok(json) => json,
            Err(err) => {
                tracing::error!(error = %err, "failed to serialize event");
                return;
            }
        };
        // An error only means nobody is listening right now.
        let _ = self.tx.send(Arc::new(Envelope {
            topic,
            event,
            json,
            guild_snapshot: GuildSnapshotCell::default(),
        }));
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Arc<Envelope>> {
        self.tx.subscribe()
    }
}
