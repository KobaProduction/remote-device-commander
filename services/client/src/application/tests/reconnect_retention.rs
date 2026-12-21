//! Reconnect uses monotonic durations and never expires children based on process uptime.
use remote_device_commander_application::reconnect::ReconnectPolicy;
use std::time::Duration;

#[test]
fn retention_begins_at_actual_disconnect_after_long_uptime() {
    let mut policy = ReconnectPolicy::default();
    policy.established();
    let disconnect = Duration::from_hours(3);
    policy.disconnected(disconnect);
    policy.disconnected(disconnect + Duration::from_mins(14));
    assert!(!policy.take_expired(disconnect + Duration::from_mins(14)));
    assert!(policy.take_expired(disconnect + Duration::from_mins(15)));
    assert!(!policy.take_expired(disconnect + Duration::from_mins(16)));
}
#[test]
fn successful_reconnect_resets_retention_and_retry_backoff() {
    let mut policy = ReconnectPolicy::default();
    policy.disconnected(Duration::ZERO);
    let first = policy.next_delay(0);
    assert!(policy.next_delay(0) > first);
    policy.established();
    assert!(!policy.take_expired(Duration::from_hours(4)));
    assert_eq!(policy.next_delay(0), first);
    policy.disconnected(Duration::from_hours(4));
    assert!(!policy.take_expired(Duration::from_hours(4) + Duration::from_mins(14)));
}
#[test]
fn retry_delay_is_jittered_exponential_and_bounded() {
    let mut left = ReconnectPolicy::default();
    let mut right = ReconnectPolicy::default();
    assert_ne!(left.next_delay(0), right.next_delay(1));
    for attempt in 0..64 {
        let delay = left.next_delay(attempt);
        assert!(delay >= Duration::from_millis(125));
        assert!(delay <= Duration::from_secs(30));
    }
}
