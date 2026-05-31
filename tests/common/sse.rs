#[allow(dead_code)]
/// Count the number of SSE frames with the given event type in a raw SSE string.
pub fn count_event_frames(s: &str, event: &str) -> usize {
    let needle = format!("event: {event}\n");
    s.matches(&needle).count()
}
