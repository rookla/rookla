//! Snowflake id generation.

use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use rookla_proto::id::{MAX_SEQUENCE, MAX_WORKER_ID};
use rookla_proto::Snowflake;

/// Generates unique, time-ordered ids for one worker.
///
/// Every server process in a cluster needs its own worker id.
pub struct IdGenerator {
    worker_id: u16,
    state: Mutex<State>,
}

struct State {
    last_ms: u64,
    sequence: u16,
}

impl IdGenerator {
    pub fn new(worker_id: u16) -> Self {
        assert!(worker_id <= MAX_WORKER_ID, "worker id out of range");
        Self {
            worker_id,
            state: Mutex::new(State {
                last_ms: 0,
                sequence: 0,
            }),
        }
    }

    /// Continues after `id`, even if the clock has gone back since it was
    /// made (before a restart).
    pub fn start_after(&self, id: Snowflake) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if id.timestamp_ms() >= state.last_ms {
            state.last_ms = id.timestamp_ms();
            state.sequence = MAX_SEQUENCE;
        }
    }

    pub fn next(&self) -> Snowflake {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        // Never go backwards, even if the system clock does.
        let mut now = now_ms().max(state.last_ms);
        if now == state.last_ms {
            if state.sequence == MAX_SEQUENCE {
                // Sequence exhausted for this millisecond: use the next
                // one. Waiting for it could take long if the clock is behind.
                now = state.last_ms + 1;
                state.sequence = 0;
            } else {
                state.sequence += 1;
            }
        } else {
            state.sequence = 0;
        }
        state.last_ms = now;
        Snowflake::from_parts(now, self.worker_id, state.sequence)
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_increasing() {
        let generator = IdGenerator::new(3);
        let ids: Vec<_> = (0..20_000).map(|_| generator.next()).collect();
        assert!(ids.windows(2).all(|w| w[0] < w[1]));
        assert!(ids.iter().all(|id| id.worker_id() == 3));
    }

    #[test]
    fn continues_after_the_last_id() {
        let generator = IdGenerator::new(3);
        // The clock was an hour ahead before the restart.
        let last = Snowflake::from_parts(now_ms() + 3_600_000, 3, 7);
        generator.start_after(last);
        let next = generator.next();
        assert!(next > last);
        assert!(generator.next() > next);
        // An older one changes nothing.
        generator.start_after(Snowflake(1));
        assert!(generator.next() > next);
    }
}
