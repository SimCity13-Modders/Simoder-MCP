use super::session_timeout;
use crate::config::max_wait_timeout_secs;
use serde_json::json;

/// Reject invalid deadlines before entering the game or loading a city.
#[test]
fn session_deadlines_are_bounded_and_do_not_wrap() {
    let max = max_wait_timeout_secs();
    assert_eq!(session_timeout(&json!({}), 90).unwrap(), 90);
    for value in [json!(1), json!(max)] {
        assert!(session_timeout(&json!({"timeoutSeconds": value}), 60).is_ok());
    }
    for value in [
        json!(0),
        json!(-1),
        json!(max + 1),
        json!(4294967297u64),
        json!("60"),
        json!(null),
    ] {
        assert!(session_timeout(&json!({"timeoutSeconds": value}), 60).is_err());
    }
}
