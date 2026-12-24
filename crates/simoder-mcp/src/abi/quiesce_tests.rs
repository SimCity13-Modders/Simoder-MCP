use super::*;
use std::sync::{Arc, mpsc};
use std::time::Duration;

/// Admission is closed before teardown can block, while existing calls remain drainable.
#[test]
fn quiesce_closes_admission_before_teardown() {
    let lifecycle = Arc::new(NativeMcpLifecycle::new());
    let owner = SdHandle {
        slot: 1,
        generation: 1,
    };
    assert_eq!(lifecycle.prepare_v2(&SdHostApiV2::new(owner)), SdResult::Ok);
    assert_eq!(lifecycle.admit_v2(owner), SdResult::Ok);
    assert_eq!(lifecycle.try_enter_call(), Ok(owner));
    let (entered_tx, entered_rx) = mpsc::channel();
    let (finish_tx, finish_rx) = mpsc::channel();
    let worker_lifecycle = Arc::clone(&lifecycle);
    let worker = std::thread::spawn(move || {
        worker_lifecycle.quiesce_then(owner, || {
            entered_tx.send(()).unwrap();
            finish_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        })
    });
    entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(lifecycle.try_enter_call(), Err(SdResult::NotReady));
    assert_eq!(lifecycle.drain_v2(owner), SdResult::Busy);
    lifecycle.leave_call(owner);
    finish_tx.send(()).unwrap();
    assert_eq!(worker.join().unwrap(), SdResult::Ok);
    assert_eq!(lifecycle.drain_v2(owner), SdResult::Ok);
}

/// Unknown or already drained owners cannot tear down another live generation.
#[test]
fn stale_and_drained_owners_cannot_run_teardown() {
    let lifecycle = NativeMcpLifecycle::new();
    let old = SdHandle {
        slot: 1,
        generation: 1,
    };
    let current = SdHandle {
        slot: 2,
        generation: 2,
    };
    assert_eq!(lifecycle.prepare_v2(&SdHostApiV2::new(old)), SdResult::Ok);
    assert_eq!(lifecycle.admit_v2(old), SdResult::Ok);
    assert_eq!(lifecycle.quiesce_v2(old), SdResult::Ok);
    assert_eq!(lifecycle.drain_v2(old), SdResult::Ok);
    assert_eq!(
        lifecycle.prepare_v2(&SdHostApiV2::new(current)),
        SdResult::Ok
    );
    assert_eq!(lifecycle.admit_v2(current), SdResult::Ok);
    let unexpected = || panic!("teardown must not run for a stale generation");
    assert_eq!(lifecycle.quiesce_then(old, unexpected), SdResult::Ok);
    assert_eq!(
        lifecycle.quiesce_then(
            SdHandle {
                slot: 99,
                generation: 99
            },
            unexpected
        ),
        SdResult::Stale
    );
    assert_eq!(lifecycle.active_owner(), Some(current));
}
