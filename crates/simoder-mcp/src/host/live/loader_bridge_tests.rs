use super::*;

/// Waiting for an occupied session must not grant a fresh native execution budget.
#[test]
fn front_end_timeout_expires_while_waiting_for_other_work() {
    use crate::abi::{NativeMcpLifecycle, SdHandle, SdHostApiV2, SdResult};
    use crate::auth::McpAuthManager;

    let lifecycle = NativeMcpLifecycle::new();
    let owner = SdHandle {
        slot: 1,
        generation: 1,
    };
    assert_eq!(lifecycle.prepare_v2(&SdHostApiV2::new(owner)), SdResult::Ok);
    assert_eq!(lifecycle.admit_v2(owner), SdResult::Ok);
    let auth = Mutex::new(McpAuthManager::default());
    let session = {
        let mut auth = auth.lock();
        auth.register_full_session("test", "client", "token");
        auth.authorize_execution("test", "token", &["session.mutate".into()])
            .unwrap()
    };
    let permit = ExecutionPermit::new(owner, &lifecycle, &auth, session);
    let backend = Arc::new(
        LiveHostBackend::new(1, None).with_authorized_game_operations(Some(Arc::new(|_, _, _| {
            panic!("the expired request was dispatched")
        }))),
    );
    let worker = Arc::clone(&backend);
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let holder = thread::spawn(move || {
        let _guard = worker.session_mutex.lock();
        ready_tx.send(()).unwrap();
        thread::sleep(Duration::from_millis(1_250));
    });
    ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let result = backend.scoped_session_transition(
        NativeSessionRequest {
            consent_id: None,
            operation: NativeSessionOperation::EnterMenu,
            region_id: None,
            city_id: None,
            template_id: None,
            name: None,
            argument: None,
            timeout_seconds: 1,
        },
        &permit,
    );
    holder.join().unwrap();
    assert!(result.is_err());
}

/// Propagate loader success and failure and expose only a real snapshot as fresh.
#[test]
fn loader_control_and_snapshot_use_host_callbacks() {
    let backend = LiveHostBackend::new(1, None)
        .with_mod_control(Some(Arc::new(|id, enabled| {
            if id == "example.mod" && enabled {
                Ok(())
            } else {
                Err("rejected".into())
            }
        })))
        .with_runtime_snapshot(Some(Arc::new(|| {
            Ok(json!({"authoringMods": [{"modId": "example.mod"}]}))
        })));
    assert_eq!(
        backend.get_capabilities()["result"]["loaderControlReady"],
        true
    );
    assert_eq!(
        backend.set_mod_enabled("example.mod", true).unwrap()["result"]["enabled"],
        true
    );
    assert!(backend.set_mod_enabled("unknown", false).is_err());
    let state = backend.get_runtime_state().unwrap();
    assert_eq!(state["result"]["fresh"], true);
    assert_eq!(
        state["result"]["snapshot"]["loaderState"]["authoringMods"][0]["modId"],
        "example.mod"
    );
}

/// A client claim cannot substitute for an observed stage.
#[test]
fn stage_confirmation_requires_native_observation() {
    let backend = LiveHostBackend::new(1, None);
    assert!(
        backend
            .confirm_stage("missing", StartupStage::MainMenu, 1.0, None)
            .is_err()
    );
}

/// A process or window alone cannot establish that the game reached its menu.
#[test]
fn startup_without_bridge_is_only_a_process_observation() {
    let state = LiveHostBackend::new(std::process::id(), None)
        .get_startup_state()
        .unwrap();
    assert_eq!(state["stage"], "gameStarting");
    assert_eq!(state["source"], "processObservation");
    assert_eq!(state["confidence"], 0.3);
}

/// Waiting reports a timeout instead of claiming an unobserved stage.
#[test]
fn wait_for_stage_distinguishes_success_from_timeout() {
    let backend = LiveHostBackend::new(std::process::id(), None);
    assert!(
        backend
            .wait_for_stage(StartupStage::GameStarting, 1)
            .is_ok()
    );
    assert!(backend.wait_for_stage(StartupStage::MainMenu, 1).is_err());
}

/// The v5 overlay bridge forwards the host payload and fails closed when no bridge is connected.
#[test]
fn debug_tool_overlay_uses_host_bridge_and_fails_closed_when_absent() {
    let backend = LiveHostBackend::new(1, None);
    assert!(backend.unlock_debug_tools(None, None).is_err());
    let backend = LiveHostBackend::new(1, None).with_debug_tool_overlay(Some(Arc::new(
        |category, ui_category| {
            Ok(json!({
                "patches": [],
                "selectableVerified": false,
                "category": category,
                "uiCategory": ui_category
            }))
        },
    )));
    let result = backend.unlock_debug_tools(Some(7), Some(9)).unwrap();
    assert_eq!(result["result"]["selectableVerified"], false);
    assert_eq!(result["result"]["category"], 7);
    assert_eq!(result["result"]["uiCategory"], 9);
}

/// A second owning-thread request is refused after a bounded wait instead of hanging.
#[test]
fn session_lock_refuses_a_second_client_after_a_bounded_wait() {
    let backend = LiveHostBackend::new(1, None);
    let held = backend.session_mutex.lock();
    let started = Instant::now();
    assert!(backend.lock_session().is_err());
    assert!(started.elapsed() >= SESSION_LOCK_TIMEOUT);
    drop(held);
    assert!(backend.lock_session().is_ok());
}
