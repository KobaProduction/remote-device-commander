//! Monotonic reconnect and disconnected-resource retention decisions.
use std::time::Duration;

/// Runtime retry state, independent of TLS adapters and wall-clock timestamps.
#[derive(Default)]
pub struct ReconnectPolicy {
    disconnected_at: Option<Duration>,
    attempts: u32,
    resources_reaped: bool,
}
impl ReconnectPolicy {
    /// A completed authenticated handshake resets retry and retention state.
    pub fn established(&mut self) {
        self.disconnected_at = None;
        self.attempts = 0;
        self.resources_reaped = false;
    }
    /// Record actual loss of connection once; failed retries never extend retention.
    pub fn disconnected(&mut self, now: Duration) {
        self.disconnected_at.get_or_insert(now);
    }
    /// Return true once when disconnected resource retention has expired.
    pub fn take_expired(&mut self, now: Duration) -> bool {
        if self.resources_reaped {
            return false;
        }
        let expired = self
            .disconnected_at
            .and_then(|start| now.checked_sub(start))
            .is_some_and(|elapsed| elapsed >= Duration::from_mins(15));
        if expired {
            self.resources_reaped = true;
        }
        expired
    }
    /// Advance bounded exponential delay with caller-supplied nonsecret jitter.
    pub fn next_delay(&mut self, jitter: u64) -> Duration {
        let nominal = (250_u64 * (1_u64 << self.attempts.min(7))).min(30000);
        self.attempts = self.attempts.saturating_add(1).min(7);
        let lower = nominal / 2;
        Duration::from_millis(lower + jitter % (nominal - lower + 1))
    }
}
