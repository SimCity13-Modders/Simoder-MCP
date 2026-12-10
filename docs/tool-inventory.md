# MCP tool inventory for Alpha 0.4.0

This inventory describes the live in-game backend, not the simulation backend.
The authoritative catalog, grants and dispatch are in
[`catalog/mod.rs`](../crates/simoder-mcp/src/catalog/mod.rs); schemas and
annotations are in [`catalog/definitions.rs`](../crates/simoder-mcp/src/catalog/definitions.rs).
All calls additionally require an authenticated session, consent and the grant
specified in the catalog. A source route or a unit test does not establish
that the corresponding game effect works on a particular installation.

| Tool | Live route and current qualification |
| --- | --- |
| `simcity_assign_zone` | Builder router and input dispatch; reports unverified effect. |
| `simcity_build_road` | Builder router and input dispatch; reports unverified effect. |
| `simcity_capture_window` | Win32 capture; GDI produced black in the tested game; foreground-screen fallback awaits runtime verification. |
| `simcity_claim_city` | Native-session router, matching Sandbox region and unclaimed city required; effect not qualified in this run. |
| `simcity_click` | Win32 input; with `captureId` the point must match a recent capture, without it the point is posted to the window directly; effect not qualified in this run. |
| `simcity_close_game` | Normal window close request; observed successful process exit, not a save confirmation. |
| `simcity_confirm_stage` | Stage confirmation from a recent capture; not qualified in this run. |
| `simcity_create_sandbox_region` | Native-session router; effect not qualified in this run. |
| `simcity_drag` | Win32 input after recent matching capture; effect not qualified in this run. |
| `simcity_enter_game` | Native-session router; menu transition observed, with one earlier transport timeout. |
| `simcity_get_build_tools` | Builder router; palette read observed in a loaded test city. |
| `simcity_get_diagnostics` | Win32 observations and log tails; optional screenshot inherits capture limitations. |
| `simcity_get_native_session` | Native-session router; updater, menu and test-city observations returned. |
| `simcity_get_region_details` | Native-session router; requires matching game-side region data. |
| `simcity_get_region_templates` | Native-session router; game-side template data required. |
| `simcity_get_regions` | Native-session router; region list observed. Sandbox alone does not establish SinglePlayer. |
| `simcity_get_startup_state` | Win32 process/window observations with optional native session phase; absent bridge falls back to process observation. |
| `simcity_get_world_unit` | Native-session router, exact active Sandbox city and canonical reference; one unit read observed. |
| `simcity_get_world_units` | Native-session router, exact active Sandbox city; listing observed after handling the null invalid-reference sentinel. |
| `simcity_inspect_ui_tree` | EAWebKit router and game UI manager; live behavior depends on the active view. |
| `simcity_load_city` | Native-session router; matching finalized test city observed. |
| `simcity_move_camera` | Builder router command; game effect not qualified in this run. |
| `simcity_place_building` | Builder router and input dispatch; reports unverified effect. |
| `simcity_query_ui_dom` | EAWebKit DOM router; live behavior depends on the active view. |
| `simcity_select_tool` | Builder router; selected road tool and restoration observed. |
| `simcity_send_key` | Allowlisted Win32 input; effect not qualified in this run. |
| `simcity_skip_intro` | Native-session router; effect not qualified in this run. |
| `simcity_start_session` | Resolves Continue/Play to a unique claimed Sandbox city; already-loaded and cross-city load (gated on `offlineMode==true` in SinglePlayer) verified in-game. |
| `simcity_wait_for_stage` | Polls startup state; tests exist, but real-stage coverage is incomplete. |
| `simoder_eval_ui_bridge` | EAWebKit router, validated method and verb; read-only `units` query observed. |
| `simoder_export_game_code` | Win32 process/PE reader writes code and provenance to fixed logs directory; isolated x86 process tested, actual game export not yet qualified. |
| `simoder_get_bridge_telemetry` | Base JavaScript capture through EAWebKit; commands and events observed, native and `Client` query coverage and clock unverified. |
| `simoder_get_capabilities` | Host capability snapshot; reports configured bridges, not proof of game effect. |
| `simoder_get_game_modules` | Win32 process module enumeration; game modules observed. |
| `simoder_get_logs` | Native host logging callback and game log path; availability depends on host. |
| `simoder_get_runtime_state` | Optional loader snapshot with filesystem observations; result explicitly identifies non-atomic or unavailable runtime data. |
| `simoder_get_service_info` | Native host process and transport information; observed in game. |
| `simoder_get_ui_state` | EAWebKit router and Base host; active UI state observed. |
| `simoder_inspect_sldelta` | Local OpenSCP parser, no game state required; fixture coverage is not game integration. |
| `simoder_read_game_memory` | Bounded Win32 process read; game executable memory observed. |
| `simoder_set_mod_enabled` | Optional host mod-control callback; result reports global configuration, not final effective runtime state. |
| `simoder_unlock_debug_tools` | ABI v5 host overlay install: the loader builds and mounts the three property patches in RAM; verified in-game (3 patches + `resourceBridgeReady: true`), `selectableVerified: false` because the retail build has no tool factory for the three menu entries. |

Game-session operations use [`live_session.rs`](../crates/simoder-mcp/src/host/live_session.rs)
and [`session_router.js`](../crates/simoder-mcp/src/host/session_router.js).
Builder operations use [`live_builder.rs`](../crates/simoder-mcp/src/host/live_builder.rs),
and process/window operations use [`win32_live.rs`](../crates/simoder-mcp/src/host/win32_live.rs).
The loader's semantic callbacks and their negotiated versions are in
[`abi_bridges.rs`](../crates/simoder-mcp/src/abi_bridges.rs). External mod tools
are dynamically registered and authorized separately; the built-in inventory
does not imply that any particular external tool is available.

Runtime observations above are limited to the local game and versions recorded
in [issue #25](http://192.168.101.42:3000/MiamiCenter/Simoder/issues/25).
They are not a complete acceptance matrix; each mutation still needs its own
verified postcondition in an authorized SinglePlayer test environment.
