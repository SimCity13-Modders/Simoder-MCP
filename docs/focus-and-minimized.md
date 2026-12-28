# Focus, input and minimized-window behavior

Per-tool audit of Simoder and the MCP DevTool for the Product Owner requirement that game autonomy
must work without game-window focus, preferably minimized, and never disturb the workstation (no
OS input or window activation). `tests/catalog_matrix.rs` machine-checks that every
`BuiltinToolId` has one row in the table below.

## Static audit result (2026-12-25)

- **No input injection, activation or desktop capture anywhere in the automation paths.** Both
  repositories scan their shipped source for `SetForegroundWindow`, `SetActiveWindow`, `SendInput`,
  `mouse_event`, `keybd_event`, `SetCursorPos`, `BlockInput`, `ClipCursor`, `AttachThreadInput`,
  `SwitchToThisWindow`, `BringWindowToTop`, `FlashWindow`, `SetFocus`, `SetWindowsHookEx`, `BitBlt`,
  `PrintWindow`, `GetDC`/`GetWindowDC`/`CreateDC*` and keyboard message families. Simoder's guard is
  `crates/simoder-d3d9/tests/no_os_input_paths.rs` in the Simoder repository; MCP's is
  [`tests/no_os_input_paths.rs`](../crates/simoder-mcp/tests/no_os_input_paths.rs).
- **`ShowWindow` / `SendMessageW` exceptions are crash-handler UI only.** In Simoder they occur
  solely in `crates/simoder-d3d9/src/win32_crash.rs` (hide game/console while writing a crash
  report) and `win32_crash_ui.rs` (show the crash dialog and set its own control fonts). They are
  not referenced by any game-operation or MCP tool path; the Simoder guard asserts that the
  operation files never name the crash modules.
- **`PostMessageW` is only the private `WM_APP_SIMODER_SYNC` wake-up.** It posts to the verified
  game window to make its own owning thread drain queued jobs; it never carries input or commands
  through window messages. All game work is invoked in-process (EAWebKit bindings or the interaction
  seam) on that owning thread.
- **`WM_MOUSEMOVE` / `WM_LBUTTONDOWN` / `WM_LBUTTONUP` / `SetCapture` / `ReleaseCapture` exist
  only for the developer overlay drag handle** in `win32_window_dispatch.rs`; only the
  feature-gated developer overlay (`dev-ui-overlays`, off in release builds) arms that drag state.
  That path consumes real player mouse messages for Simoder's own overlay and never synthesizes
  input; without an armed dev overlay no drag state exists.
- **`SetWindowPos` uses `SWP_NOZORDER | SWP_NOACTIVATE`** and only repositions Simoder's own
  app-window overlay (`app_windows/host.rs`), never the game window. `GetCursorPos` and
  `GetAsyncKeyState` are read-only queries. MCP's `host/win32_live.rs` uses
  `GetForegroundWindow`/`EnumWindows` read-only to report window focus state; it never changes it.
- **The background-acceptance observer is read-only.** `crates/simoder-autonomy/src/win32.rs`
  installs `WH_MOUSE_LL`/`WH_KEYBOARD_LL` hooks in its separate observer process to record input
  events (`injected` flag included); it is a measurement harness, not an MCP tool or dispatch path.
- **Live minimized acceptance is still pending.** The table records the code-level behavior; the
  installed-game check with the game minimized and another window focused belongs to the
  Product Owner/lead live run (see [background acceptance](background-acceptance.md)).

## Per-tool behavior

| Tool | Focus / input behavior | Minimized-window behavior |
| --- | --- | --- |
| `simcity_assign_zone` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Currently unavailable (`missing-interaction-seam`). With a qualified seam: owning-thread native dispatch and router postcondition read; no OS input. Minimized depends on the seam and game message pump (live minimized acceptance pending). |
| `simcity_build_road` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Currently unavailable (`missing-interaction-seam`). With a qualified seam: owning-thread native dispatch and router postcondition read; no OS input. Minimized depends on the seam and game message pump (live minimized acceptance pending). |
| `simcity_capture_window` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Minimized: no new presentation; returns the last fresh frame in the same window binding as `fresh:false`/`stale:true` with the original `capturedAtUnixMs`, `ageMs` and a new non-receipt `captureId` while at most 5 minutes old; otherwise `no_frame`. Never activates the window or captures the desktop. |
| `simcity_claim_city` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Owning-thread EAWebKit router through the private `WM_APP_SIMODER_SYNC` wake-up; no activation or desktop capture. Minimized behavior depends on the game message pump (live minimized acceptance pending). |
| `simcity_click` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Currently unavailable (`missing-interaction-seam`). With a qualified seam: owning-thread dispatch, and a gesture requires a fresh capture receipt so a minimized stale fallback cannot authorize it; never OS input. Minimized live acceptance pending. |
| `simcity_close_game` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Owning-thread EAWebKit router through the private `WM_APP_SIMODER_SYNC` wake-up; no activation or desktop capture. Minimized behavior depends on the game message pump (live minimized acceptance pending). |
| `simcity_create_sandbox_region` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Owning-thread EAWebKit router through the private `WM_APP_SIMODER_SYNC` wake-up; no activation or desktop capture. Minimized behavior depends on the game message pump (live minimized acceptance pending). |
| `simcity_drag` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Currently unavailable (`missing-interaction-seam`). With a qualified seam: owning-thread dispatch, and a gesture requires a fresh capture receipt so a minimized stale fallback cannot authorize it; never OS input. Minimized live acceptance pending. |
| `simcity_enter_game` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Owning-thread EAWebKit router through the private `WM_APP_SIMODER_SYNC` wake-up; no activation or desktop capture. Minimized behavior depends on the game message pump (live minimized acceptance pending). |
| `simcity_get_build_tools` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Owning-thread EAWebKit router through the private `WM_APP_SIMODER_SYNC` wake-up; no activation or desktop capture. Minimized behavior depends on the game message pump (live minimized acceptance pending). |
| `simcity_get_diagnostics` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Host-local ring and files; capture fields follow the capture rule (stale frame or `no_frame` when minimized). Works minimized. |
| `simcity_get_native_session` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Owning-thread EAWebKit router through the private `WM_APP_SIMODER_SYNC` wake-up; no activation or desktop capture. Minimized behavior depends on the game message pump (live minimized acceptance pending). |
| `simcity_get_region_details` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Owning-thread EAWebKit router through the private `WM_APP_SIMODER_SYNC` wake-up; no activation or desktop capture. Minimized behavior depends on the game message pump (live minimized acceptance pending). |
| `simcity_get_region_metadata` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Host/MCP-local read or write; independent of the game window; works while minimized. |
| `simcity_get_region_runtime` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Region runtime metadata is host-local; live height-buffer sampling requires the x86 render loop (live minimized acceptance pending). |
| `simcity_get_region_templates` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Owning-thread EAWebKit router through the private `WM_APP_SIMODER_SYNC` wake-up; no activation or desktop capture. Minimized behavior depends on the game message pump (live minimized acceptance pending). |
| `simcity_get_regions` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Owning-thread EAWebKit router through the private `WM_APP_SIMODER_SYNC` wake-up; no activation or desktop capture. Minimized behavior depends on the game message pump (live minimized acceptance pending). |
| `simcity_get_startup_state` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Process and native observation; no activation. UI-backed fields depend on the owning-thread sync (live minimized acceptance pending). |
| `simcity_get_world_unit` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Owning-thread EAWebKit router through the private `WM_APP_SIMODER_SYNC` wake-up; no activation or desktop capture. Minimized behavior depends on the game message pump (live minimized acceptance pending). |
| `simcity_get_world_units` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Owning-thread EAWebKit router through the private `WM_APP_SIMODER_SYNC` wake-up; no activation or desktop capture. Minimized behavior depends on the game message pump (live minimized acceptance pending). |
| `simcity_inspect_ui_tree` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Owning-thread EAWebKit router through the private `WM_APP_SIMODER_SYNC` wake-up; no activation or desktop capture. Minimized behavior depends on the game message pump (live minimized acceptance pending). |
| `simcity_load_city` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Owning-thread EAWebKit router through the private `WM_APP_SIMODER_SYNC` wake-up; no activation or desktop capture. Minimized behavior depends on the game message pump (live minimized acceptance pending). |
| `simcity_move_camera` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Owning-thread EAWebKit router through the private `WM_APP_SIMODER_SYNC` wake-up; no activation or desktop capture. Minimized behavior depends on the game message pump (live minimized acceptance pending). |
| `simcity_place_building` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Currently unavailable (`missing-interaction-seam`). With a qualified seam: owning-thread native dispatch and router postcondition read; no OS input. Minimized depends on the seam and game message pump (live minimized acceptance pending). |
| `simcity_query_ui_dom` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Owning-thread EAWebKit router through the private `WM_APP_SIMODER_SYNC` wake-up; no activation or desktop capture. Minimized behavior depends on the game message pump (live minimized acceptance pending). |
| `simcity_return_to_menu` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Owning-thread EAWebKit router through the private `WM_APP_SIMODER_SYNC` wake-up; no activation or desktop capture. Minimized behavior depends on the game message pump (live minimized acceptance pending). |
| `simcity_save_city` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Owning-thread EAWebKit router through the private `WM_APP_SIMODER_SYNC` wake-up; no activation or desktop capture. Minimized behavior depends on the game message pump (live minimized acceptance pending). |
| `simcity_select_tool` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Owning-thread EAWebKit router through the private `WM_APP_SIMODER_SYNC` wake-up; no activation or desktop capture. Minimized behavior depends on the game message pump (live minimized acceptance pending). |
| `simcity_skip_intro` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Owning-thread EAWebKit router through the private `WM_APP_SIMODER_SYNC` wake-up; no activation or desktop capture. Minimized behavior depends on the game message pump (live minimized acceptance pending). |
| `simcity_start_session` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Owning-thread EAWebKit router through the private `WM_APP_SIMODER_SYNC` wake-up; no activation or desktop capture. Minimized behavior depends on the game message pump (live minimized acceptance pending). |
| `simcity_wait_for_stage` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Polls startup state; no activation. Same minimized dependency as `simcity_get_startup_state` (live minimized acceptance pending). |
| `simoder_eval_ui_bridge` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Owning-thread EAWebKit router through the private `WM_APP_SIMODER_SYNC` wake-up; no activation or desktop capture. Minimized behavior depends on the game message pump (live minimized acceptance pending). |
| `simoder_export_game_code` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Host/MCP-local read or write; independent of the game window; works while minimized. |
| `simoder_get_bridge_telemetry` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Owning-thread EAWebKit router through the private `WM_APP_SIMODER_SYNC` wake-up; no activation or desktop capture. Minimized behavior depends on the game message pump (live minimized acceptance pending). |
| `simoder_get_capabilities` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Host/MCP-local read or write; independent of the game window; works while minimized. |
| `simoder_get_game_modules` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Host/MCP-local read or write; independent of the game window; works while minimized. |
| `simoder_get_game_operation` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Host-local operation/capture receipt; works minimized. |
| `simoder_get_logs` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Host/MCP-local read or write; independent of the game window; works while minimized. |
| `simoder_get_mod_settings` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Host/MCP-local read or write; independent of the game window; works while minimized. |
| `simoder_get_runtime_state` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Host/MCP-local read or write; independent of the game window; works while minimized. |
| `simoder_get_service_info` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Host/MCP-local read or write; independent of the game window; works while minimized. |
| `simoder_get_ui_state` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Owning-thread EAWebKit router through the private `WM_APP_SIMODER_SYNC` wake-up; no activation or desktop capture. Minimized behavior depends on the game message pump (live minimized acceptance pending). |
| `simoder_inspect_sldelta` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Host/MCP-local read or write; independent of the game window; works while minimized. |
| `simoder_read_game_memory` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Host/MCP-local read or write; independent of the game window; works while minimized. |
| `simoder_reset_mod_settings` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Host-local settings store; independent of the game window; works while minimized. |
| `simoder_set_mod_enabled` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Owning-thread dispatch through the private `WM_APP_SIMODER_SYNC` wake-up; no activation. Minimized behavior depends on the game message pump (live minimized acceptance pending). |
| `simoder_set_mod_settings` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Host-local settings store; independent of the game window; works while minimized. |
| `simoder_unlock_debug_tools` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Game-thread overlay install through the private `WM_APP_SIMODER_SYNC` wake-up; no activation. Minimized depends on the game message pump (live minimized acceptance pending). |
| `simoder_validate_region_mod` | Never activates or focuses the game window, moves the cursor or injects input; no OS-input API path. | Host-local validation against the installed game data; works minimized. |

## Capture receipts and minimized frames

A fresh capture issues a session-bound receipt and metadata `fresh: true`. When the game window is
minimized, no new presentation can be captured: if a fresh frame was captured in the same window
binding within the last 5 minutes, the host re-encodes it as an explicitly stale frame with
`fresh: false`, `stale: true`, `staleReason: "minimized"`, the original `capturedAtUnixMs`, the
current `ageMs`, and a new `captureId` that is never added to the receipt ledger. `capture-status`
therefore reports `bindingValid: false` for that identifier, and `simcity_click` / `simcity_drag`
admission rejects it as a stale capture. Without a qualifying last frame the capture returns
`no_frame`. A stale image is never presented as fresh and is never used to bind a gesture.

## Related

- [Tool inventory](tool-inventory.md) — dispositions and live catalog gating.
- [Capability status](capability-status.md) — per-tool grant, route/op and state.
- [Background acceptance](background-acceptance.md) — independent observer harness and live status.
- [Native game sessions](native-session.md) — operation contract and capture semantics.
