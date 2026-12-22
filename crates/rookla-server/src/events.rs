//! Event bus fanning out real-time events to gateway connections.
//!
//! Events are published to a [`Topic`]: a guild (all members receive it) or
//! a single user (DMs, personal updates). Each subscription has its own
//! queue and receives only the topics it is subscribed to, so busy guilds
//! neither wake nor overflow connections that aren't in them.
//!
//! A user's subscriptions follow guild membership at publish time:
//! `GUILD_CREATE` adds the guild's topic, `GUILD_DELETE` and the user's own
//! `MEMBER_REMOVE` remove it. Doing this under the publish lock keeps the
//! order handlers rely on (e.g. `GUILD_CREATE` to the user before
//! `MEMBER_ADD` to the guild): every guild event published after the
//! `GUILD_CREATE` reaches the new member.
//!
//! This is the in-process implementation for a single node. A NATS-backed
//! bus with the same interface (subject per topic) is planned for clusters.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use rookla_proto::gateway::ServerEvent;
use rookla_proto::Snowflake;
use tokio::sync::mpsc::{self, error::TrySendError};

/// Queued events per subscription before it counts as lagging and is
/// dropped (a gateway client then reconnects and resyncs).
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
    /// Who is in the guild's voice channels, shared the same way.
    pub voice_states: VoiceStatesCell,
}

/// Lazily loaded voice states of a guild (`None` on error).
#[derive(Debug, Default)]
pub struct VoiceStatesCell(pub tokio::sync::OnceCell<Option<Vec<rookla_proto::voice::VoiceState>>>);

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

/// Why [`Subscription::recv`] returned no event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecvError {
    /// The queue overflowed and events were lost; the subscription is dead.
    Lagged,
    /// The bus is gone.
    Closed,
}

struct Subscriber {
    /// The user whose guild memberships this subscription follows.
    user: Option<Snowflake>,
    topics: HashSet<Topic>,
    tx: mpsc::Sender<Arc<Envelope>>,
    lagged: Arc<AtomicBool>,
}

#[derive(Default)]
struct Registry {
    next_id: u64,
    subscribers: HashMap<u64, Subscriber>,
    by_topic: HashMap<Topic, HashSet<u64>>,
    /// Subscriptions receiving every event (internal listeners, tests).
    all: HashSet<u64>,
}

impl Registry {
    fn add_topic(&mut self, id: u64, topic: Topic) {
        if let Some(sub) = self.subscribers.get_mut(&id) {
            if sub.topics.insert(topic) {
                self.by_topic.entry(topic).or_default().insert(id);
            }
        }
    }

    fn remove_topic(&mut self, id: u64, topic: Topic) {
        if let Some(sub) = self.subscribers.get_mut(&id) {
            if sub.topics.remove(&topic) {
                self.unindex(id, topic);
            }
        }
    }

    fn unindex(&mut self, id: u64, topic: Topic) {
        if let Some(ids) = self.by_topic.get_mut(&topic) {
            ids.remove(&id);
            if ids.is_empty() {
                self.by_topic.remove(&topic);
            }
        }
    }

    fn remove(&mut self, id: u64) {
        self.all.remove(&id);
        if let Some(sub) = self.subscribers.remove(&id) {
            for topic in sub.topics {
                self.unindex(id, topic);
            }
        }
    }

    /// Queues the event for one subscription, then applies the membership
    /// change it implies for that subscription's user.
    fn deliver(&mut self, id: u64, envelope: &Arc<Envelope>) {
        let Some(sub) = self.subscribers.get(&id) else {
            return;
        };
        match sub.tx.try_send(envelope.clone()) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                sub.lagged.store(true, Ordering::SeqCst);
                self.remove(id);
                return;
            }
            Err(TrySendError::Closed(_)) => {
                self.remove(id);
                return;
            }
        }
        let Some(user) = sub.user else {
            return;
        };
        match &envelope.event {
            ServerEvent::GuildCreate(detail) => self.add_topic(id, Topic::Guild(detail.guild.id)),
            ServerEvent::GuildDelete { id: guild_id } => {
                self.remove_topic(id, Topic::Guild(*guild_id));
            }
            ServerEvent::MemberRemove { guild_id, user_id } if *user_id == user => {
                self.remove_topic(id, Topic::Guild(*guild_id));
            }
            _ => {}
        }
    }
}

#[derive(Clone, Default)]
pub struct EventBus {
    registry: Arc<Mutex<Registry>>,
}

impl EventBus {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn publish(&self, topic: Topic, event: ServerEvent) {
        let json = match serde_json::to_string(&event) {
            Ok(json) => json,
            Err(err) => {
                tracing::error!(error = %err, "failed to serialize event");
                return;
            }
        };
        let envelope = Arc::new(Envelope {
            topic,
            event,
            json,
            guild_snapshot: GuildSnapshotCell::default(),
            voice_states: VoiceStatesCell::default(),
        });
        let mut registry = lock(&self.registry);
        let ids: Vec<u64> = registry
            .by_topic
            .get(&topic)
            .into_iter()
            .flatten()
            .chain(registry.all.iter())
            .copied()
            .collect();
        for id in ids {
            registry.deliver(id, &envelope);
        }
    }

    /// Subscribes a gateway connection to a user's own topic. Guild topics
    /// are added with [`Subscription::add_topic`] for the guilds the user is
    /// in at that point and follow membership events from then on.
    pub fn subscribe(&self, user: Snowflake) -> Subscription {
        self.register(Some(user), false)
    }

    /// Subscribes to every event on every topic.
    pub fn subscribe_all(&self) -> Subscription {
        self.register(None, true)
    }

    fn register(&self, user: Option<Snowflake>, all: bool) -> Subscription {
        let (tx, rx) = mpsc::channel(CAPACITY);
        let lagged = Arc::new(AtomicBool::new(false));
        let mut registry = lock(&self.registry);
        let id = registry.next_id;
        registry.next_id += 1;
        registry.subscribers.insert(
            id,
            Subscriber {
                user,
                topics: HashSet::new(),
                tx,
                lagged: lagged.clone(),
            },
        );
        if all {
            registry.all.insert(id);
        }
        if let Some(user) = user {
            registry.add_topic(id, Topic::User(user));
        }
        drop(registry);
        Subscription {
            id,
            rx,
            lagged,
            registry: self.registry.clone(),
        }
    }
}

fn lock(registry: &Mutex<Registry>) -> std::sync::MutexGuard<'_, Registry> {
    // The registry stays consistent even if a holder panicked.
    registry.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A subscription's own event queue. Dropping it unsubscribes.
pub struct Subscription {
    id: u64,
    rx: mpsc::Receiver<Arc<Envelope>>,
    lagged: Arc<AtomicBool>,
    registry: Arc<Mutex<Registry>>,
}

impl Subscription {
    pub async fn recv(&mut self) -> Result<Arc<Envelope>, RecvError> {
        if self.lagged.load(Ordering::SeqCst) {
            return Err(RecvError::Lagged);
        }
        match self.rx.recv().await {
            Some(envelope) => Ok(envelope),
            None if self.lagged.load(Ordering::SeqCst) => Err(RecvError::Lagged),
            None => Err(RecvError::Closed),
        }
    }

    pub fn add_topic(&self, topic: Topic) {
        lock(&self.registry).add_topic(self.id, topic);
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        lock(&self.registry).remove(self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sf(n: u64) -> Snowflake {
        Snowflake(n)
    }

    fn event(channel: u64) -> ServerEvent {
        ServerEvent::MessageDelete {
            id: sf(1),
            channel_id: sf(channel),
        }
    }

    #[tokio::test]
    async fn other_guilds_neither_reach_nor_overflow_a_subscription() {
        let bus = EventBus::new();
        let mut quiet = bus.subscribe(sf(1));
        quiet.add_topic(Topic::Guild(sf(10)));
        for _ in 0..CAPACITY * 2 {
            bus.publish(Topic::Guild(sf(20)), event(5));
        }
        bus.publish(Topic::Guild(sf(10)), event(7));
        let envelope = quiet.recv().await.unwrap();
        assert_eq!(envelope.topic, Topic::Guild(sf(10)));
    }

    #[tokio::test]
    async fn overflow_marks_the_subscription_lagged() {
        let bus = EventBus::new();
        let mut busy = bus.subscribe(sf(1));
        for _ in 0..=CAPACITY {
            bus.publish(Topic::User(sf(1)), event(5));
        }
        assert_eq!(busy.recv().await.unwrap_err(), RecvError::Lagged);
        // Dropped from the registry: later events don't pile up.
        bus.publish(Topic::User(sf(1)), event(5));
        assert!(lock(&bus.registry).subscribers.is_empty());
    }

    #[tokio::test]
    async fn leaving_a_guild_stops_its_events() {
        let bus = EventBus::new();
        let mut sub = bus.subscribe(sf(1));
        sub.add_topic(Topic::Guild(sf(10)));
        // Someone else leaving changes nothing for this user.
        let other_leaves = ServerEvent::MemberRemove {
            guild_id: sf(10),
            user_id: sf(2),
        };
        bus.publish(Topic::Guild(sf(10)), other_leaves);
        let me_leaves = ServerEvent::MemberRemove {
            guild_id: sf(10),
            user_id: sf(1),
        };
        bus.publish(Topic::Guild(sf(10)), me_leaves);
        bus.publish(Topic::Guild(sf(10)), event(5));
        bus.publish(Topic::User(sf(1)), event(6));
        for _ in 0..2 {
            let envelope = sub.recv().await.unwrap();
            assert!(envelope.json.contains("MEMBER_REMOVE"), "{}", envelope.json);
        }
        // The guild's next event is skipped, the user's own arrives.
        assert_eq!(sub.recv().await.unwrap().topic, Topic::User(sf(1)));
        assert!(!lock(&bus.registry)
            .by_topic
            .contains_key(&Topic::Guild(sf(10))));
    }

    #[tokio::test]
    async fn dropping_unsubscribes() {
        let bus = EventBus::new();
        let all = bus.subscribe_all();
        let sub = bus.subscribe(sf(1));
        drop((all, sub));
        let registry = lock(&bus.registry);
        assert!(registry.subscribers.is_empty() && registry.by_topic.is_empty());
        assert!(registry.all.is_empty());
    }
}
