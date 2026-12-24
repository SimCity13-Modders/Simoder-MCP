#![forbid(unsafe_code)]

//! Unit tests for session target resolution, load-abort detection and snapshot validation.

use super::*;

/// Resolve exact targets and reject stale, duplicate or unsafe city identities.
#[test]
fn resolves_unique_claimed_sandbox_city() {
    let regions = json!({"regions":[{"id":6,"name":"Test","sandbox":true,"boxes":[{"id":34,"uid":1026,"name":"City","isClaimed":"true"}]}]});
    let latest = json!({"id":34,"uid":1026});
    let expected = json!({"regionId":"6","cityId":"34","cityUid":"1026"});
    assert_eq!(
        resolve_session_target(&regions, Some(&latest), LaunchMode::Continue, None, None).unwrap(),
        expected
    );
    assert_eq!(
        resolve_session_target(&regions, None, LaunchMode::Play, Some("Test"), Some("City"))
            .unwrap(),
        expected
    );
    assert!(
        resolve_session_target(
            &regions,
            Some(&json!({"id":34,"uid":999})),
            LaunchMode::Continue,
            None,
            None
        )
        .is_err()
    );
    let duplicates =
        json!({"regions":[regions["regions"][0].clone(),regions["regions"][0].clone()]});
    assert!(
        resolve_session_target(
            &duplicates,
            None,
            LaunchMode::Play,
            Some("Test"),
            Some("City")
        )
        .is_err()
    );
    let unsafe_region = json!({"regions":[{"id":6,"name":"Test","sandbox":false,"boxes":[{"id":34,"uid":1026,"name":"City","isClaimed":true}]}]});
    assert!(
        resolve_session_target(
            &unsafe_region,
            None,
            LaunchMode::Play,
            Some("Test"),
            Some("City")
        )
        .is_err()
    );
    assert!(canonical_id(Some(&json!("+1"))).is_err());
    assert!(canonical_id(Some(&json!("01"))).is_err());
}

/// A load aborts only after the loading phase was observed, so a slow dispatch is not
/// mistaken for a refusal.
#[test]
fn detects_an_aborted_city_load() {
    assert!(load_aborted("main_menu", true));
    assert!(!load_aborted("main_menu", false));
    assert!(!load_aborted("loading", true));
    assert!(!load_aborted("city", true));
}

/// The loader log's retail failure report is recognised; a normal log is not.
#[test]
fn detects_the_retail_load_failure_report() {
    assert!(log_reports_load_failure(
        "[GAME] AddTelemetry(SC_CITY_LOAD_FAILED_ERROR 102)"
    ));
    assert!(!log_reports_load_failure(
        "[LOADER] UI view phase -> 'city'"
    ));
}

/// Reject malformed, partial and duplicate snapshots and detect a changed city.
#[test]
fn validates_unit_snapshot_and_city_identity() {
    let valid =
        json!({"regionId":"3", "cityId":"4", "cityUid":"5", "total":2, "unitRefs":["1,2", "3,4"]});
    assert_eq!(extract_unit_ref_set(&valid).unwrap().len(), 2);
    assert!(extract_unit_ref_set(&json!({"total":0})).is_err());
    assert!(extract_unit_ref_set(&json!({"total":2,"unitRefs":["1,2"]})).is_err());
    assert!(extract_unit_ref_set(&json!({"total":2,"unitRefs":["1,2","1,2"]})).is_err());
    assert!(extract_unit_ref_set(&json!({"total":1,"unitRefs":["01,2"]})).is_err());
    assert!(same_city_snapshot(&valid, &valid));
    assert!(!same_city_snapshot(
        &valid,
        &json!({"regionId":"3", "cityId":"4", "cityUid":"6"})
    ));
}
