#![forbid(unsafe_code)]

//! Integration tests for the native module `ABI v2` lifecycle, single-owner guard, and drain behavior.

use std::sync::Arc;

use serde_json::json;
use simoder_mcp::{
    McpAuthManager, McpError, McpServerEngine, ModuleScopeState, NativeMcpLifecycle,
    SD_CONTRACT_SHA256_HEX, SD_U2A_HOST_VERSION, SdHandle, SdHostApiV2, SdModuleDescriptorV2,
    SdResult, StandardHostBackend,
};

#[test]
fn u4_issue1_native_mod_abi_v2_enforces_single_owner_and_blocks_mcp_when_stopped_or_quiesced() {
    let lifecycle = Arc::new(NativeMcpLifecycle::new());

    // 1. QueryV2 validates host version 2 and populates exact canonical SD_CONTRACT_SHA256_HEX.
    let mut desc = SdModuleDescriptorV2::new_for_query();
    assert_eq!(lifecycle.query_v2(1, &mut desc), SdResult::Version);
    assert_eq!(
        lifecycle.query_v2(SD_U2A_HOST_VERSION, &mut desc),
        SdResult::Ok
    );
    assert_eq!(hex::encode(desc.contract_sha256), SD_CONTRACT_SHA256_HEX);

    let mut auth = McpAuthManager::new(1);
    auth.register_full_session("sess-1", "codex-client", "tok-1");
    let backend = Arc::new(StandardHostBackend::new(4242));
    let engine = McpServerEngine::new(Arc::clone(&lifecycle), auth, backend);

    // 2. Before PrepareV2 / AdmitV2 (or when game is not running), no MCP method is callable!
    let init_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {"protocolVersion": "2025-11-25"}
    });
    assert_eq!(
        engine.handle_jsonrpc(&init_req, "sess-1", "tok-1"),
        Err(McpError::ServiceUnavailable)
    );

    // 3. PrepareV2 stages generation (Prepared), still not callable until AdmitV2!
    let owner1 = SdHandle {
        slot: 1,
        generation: 1,
    };
    assert_eq!(
        lifecycle.prepare_v2(&SdHostApiV2::new(owner1)),
        SdResult::Ok
    );
    assert_eq!(lifecycle.state_of(owner1), Some(ModuleScopeState::Prepared));
    assert_eq!(
        engine.handle_jsonrpc(&init_req, "sess-1", "tok-1"),
        Err(McpError::ServiceUnavailable)
    );

    // Duplicate non-drained PrepareV2 is rejected with Conflict (single owner rule).
    let owner2 = SdHandle {
        slot: 2,
        generation: 2,
    };
    assert_eq!(
        lifecycle.prepare_v2(&SdHostApiV2::new(owner2)),
        SdResult::Conflict
    );

    // 4. AdmitV2 activates the MCP service.
    assert_eq!(lifecycle.admit_v2(owner1), SdResult::Ok);
    assert_eq!(lifecycle.active_owner(), Some(owner1));
    let init_resp = engine
        .handle_jsonrpc(&init_req, "sess-1", "tok-1")
        .unwrap()
        .unwrap();
    assert_eq!(init_resp["result"]["serverInfo"]["name"], "simoder-mcp");

    // 5. QuiesceV2 immediately stops MCP admission; DrainV2 while in-flight returns Busy.
    lifecycle.set_in_flight_for_test(owner1, 1);
    assert_eq!(lifecycle.quiesce_v2(owner1), SdResult::Ok);
    assert_eq!(
        engine.handle_jsonrpc(&init_req, "sess-1", "tok-1"),
        Err(McpError::ServiceUnavailable)
    );
    assert_eq!(lifecycle.drain_v2(owner1), SdResult::Busy);

    lifecycle.set_in_flight_for_test(owner1, 0);
    assert_eq!(lifecycle.drain_v2(owner1), SdResult::Ok);
    assert_eq!(lifecycle.state_of(owner1), Some(ModuleScopeState::Drained));
}
