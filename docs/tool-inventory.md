# Live MCP tool inventory

`simoder_get_capabilities` reports the semantic host connection and the game
operations routed by the current Simoder build. The built-in catalog and grants
are defined in [the Rust catalog](../crates/simoder-mcp/src/catalog/mod.rs).
Per-tool purpose, grant, route/op and live state are in
[capability status](capability-status.md), which is machine-checked against the
catalog alongside the disposition matrix below.
The live catalog lists game operations declared by the current host. Catalog entries and invocations require the corresponding grant. A declared route still requires a
ready game view and runtime validation on the installed build.

The host negotiates an operation contract through `capabilities`
(`contractVersion`); this client requires v1 and only publishes or dispatches
owner-bound tools to a host that advertises it. The same reply lists every
catalogued operation with `ready` and a concrete `reason` when it is not, so a
tool that is deliberately unpublished has a visible cause instead of an implicit
absence.

| Operation group | Current live behavior |
| --- | --- |
| Startup observation and stage waiting | Native phase when the game view responds; process metadata otherwise. `simcity_get_startup_state` separates `frontendLoading` (launcher/front-end preload) from `cityLoading` (city simulation loading); `loadingFinalized` applies only to city simulation and may be `false` in `mainMenu`. Responses carry an additive `details` object (`stageSinceMs`, `stalledSeconds`, `loadingFinalizedScope: "cityOnly"`, plus optional observed `launcherPreload`/`network` objects when the host provides them) and an `allowedTools` array (empty `[]` when the stage is unrecognized). `simcity_wait_for_stage` returns early with a structured precondition error (`McpToolError::StatePrecondition` -> `structuredContent.error` with `code`, `message`, `currentStage`, `requiredStage`, `nextTool`, `nextToolArgs`, `thenRetry`, optional `stalledSeconds`, plus a `Next:` line appended to `content[0].text`) for `requires_stage`, `requires_human_action`, or `stalled`/`suspectedInfiniteLoading` (never triggers force-kill). Plain `PublicMcp` errors keep `structuredContent` omitted. |
| Enter menu and skip intro | Requires semantic v7 and an active session mutation permit. The host checks authorization and the live front-end phase before dispatch. |
| Operation and capture status | `simoder_get_game_operation` accepts either `operationId` for dispatch state or `captureId` for session, freshness and window geometry binding. Game postconditions require separate observations. |
| Region lists, templates, details and world units | Named Simoder observations. World queries require the finalized active Sandbox city. |
| Region runtime introspection | `simcity_get_region_runtime` reads active Simoder region-engine runtime parameters (environment, PlayArea, ecoSide, physicsFace, controlMap4Cpu/physicsFace stride, external cZoningGrid dimensions, 0x0469A3F7 shader isolation) and live game-thread terrain height buffers (CPU physics height, F0 original height, per-city water level scalar) plus F0 coordinate indices at optional `(sampleX, sampleY)`; fails closed when terrain is unloaded or outside the live x86 render loop. |
| Region metadata and deposit ratings | `simcity_get_region_metadata` reads declared mod region metadata: registered environments, allocated claim-template entries, and per-city deposit ratings (coal/ore/oil/water) for Claim City. Reports ModSettings storage metadata (`simoder/mod-settings/<modId>/settings.toon`); per-mod settings are read/written/reset via `simoder_get_mod_settings`, `simoder_set_mod_settings`, and `simoder_reset_mod_settings` (Simoder's owner-bound mod-settings host contract; zero persistence/validation logic in MCP). |
| Schema 4 region mod validation | `simoder_validate_region_mod` delegates 100% to Simoder's `load_region_mod` single rule source and returns exact `RuleId` findings; MCP carries zero validation logic. |
| Start session | Confirms an exact already-loaded Sandbox city, or loads it through the scoped capability. A mod-declared region is not in the game's native catalog; the tools report that boundary concretely. Stage preconditions are enforced with structured errors (`McpToolError::StatePrecondition` -> `structuredContent.error` with `code`, `message`, `currentStage`, `requiredStage`, `nextTool`, `nextToolArgs`, `thenRetry`, optional `stalledSeconds`, plus a `Next:` line appended to `content[0].text`): at `launcherPlay` call `simcity_enter_game` first, at `intro` call `simcity_skip_intro`, and `stalled`/`suspectedInfiniteLoading` never triggers force-kill. Plain `PublicMcp` errors keep `structuredContent` omitted. |
| Load city | Requires semantic v7 and an armed locally configured Sandbox scope (exact city or sandbox-class); a sandbox-class load names the complete target, while an exact scope admits only its configured city. A fixture verifies gate refusal and the scoped dispatch. Consent-gated `load-city` was exercised live on the production host (2026-12-23). |
| Save, return to menu and close game | Requires semantic v7 and an armed SinglePlayer Sandbox scope: the active city must match the configured exact city or, in a sandbox-class scope, be a claimed SinglePlayer Sandbox city. Both exit requests require an engine-confirmed save and a second permit check. `return-to-menu` and `close-game` were exercised live on the production host (2026-12-23); `save-city` has fixture/in-process coverage only. |
| Move camera | Requires semantic v7 and an armed SinglePlayer Sandbox scope: the active city must match the configured exact city or, in a sandbox-class scope, be a claimed SinglePlayer Sandbox city. Returns a dispatch receipt and any pose observed immediately afterward. Live runtime acceptance is pending. |
| Select tool | Requires semantic v7 and an armed SinglePlayer Sandbox scope: the active city must match the configured exact city or, in a sandbox-class scope, be a claimed SinglePlayer Sandbox city. Accepts visible unlocked tools and allows an optional draw mode for road tools. Returns the dispatch receipt and any selection observed immediately afterward. Live runtime acceptance is pending. |
| Create region and claim city | Owner-bound semantic v7 operations requiring an armed Sandbox scope. `simcity_create_sandbox_region` requires `sandboxClass` and an ACTIVE template (including mod-declared templates) and confirms through `CreateRegion` plus a Sandbox check; `simcity_claim_city` requires `sandboxClass` or a matching exact city scope and an unclaimed Sandbox box, confirming through `CreateBox` plus `isClaimed`. Names are allowlisted and the tools never auto-retry a partial outcome. Both were exercised live through the one-command QA flow on the production DLL (2026-12-23). |
| Build road, assign zone and place building | Typed owner-bound requests with finite world points, positive tool identity, steps `1..=256` and rotation `-16..=16`. The host validates the request at admission and then dispatches through its installed native interaction seam. No build currently installs a qualified seam, so the readiness catalogue reports `missing-interaction-seam`, the MCP catalog leaves the tools unpublished, and the host refuses before any game-thread job. When the host reports an operation ready, the matching tool is published and resolves to `verified-background`. No OS-input fallback. |
| Frame capture | Simoder samples the windowed D3D9 primary back buffer for a new presentation and issues a session-bound receipt on supporting hosts. A minimized window cannot present: capture returns the last fresh frame from the same window binding as an explicitly stale image (`fresh:false`, `stale:true`, `staleReason:"minimized"`, original `capturedAtUnixMs`, `ageMs`, new non-receipt `captureId`) while it is at most 5 minutes old, and `no_frame` otherwise or when no frame was captured. A stale capture never issues a receipt and cannot bind a gesture. Frame capture was exercised live on the production host (2026-12-23); the wire frame is scaled by Simoder to fit 1280 × 720 (see [bounds and fidelity limits](#bounds-and-fidelity-limits)). |
| Click and drag | Require a canonical, fresh `captureId` receipt for the caller's session and current window geometry plus normalized `0..=1` coordinates and bounded steps, all on the owner-bound interaction path. A stale minimized fallback has a new non-receipt identifier, so it can never authorize a gesture. No build currently installs a qualified seam, so the host reports `missing-interaction-seam` and the tools remain unpublished until a host reports them ready. |
| UI tree, DOM, UI state, bridge telemetry | Named game observations. Telemetry requires the active Base hooks. |
| UI bridge diagnostic | Allows these `RequestGameData` queries: `LatestBox`, `RegionID`, `ActiveCityUID`, `activeBoxId`, `isLoadingFinalized` and, in a finalized city, `camera`. |
| Read-only diagnostics | `simcity_get_diagnostics` returns startup/overlay/log/capture fields plus the bounded `regionLoadDiagnostics` ring (`kind`/`reason`/`stage`/`regionId`/`cityUid`/`environment`/`code`/`resource`/`detail`/`line`, same log contract). Requires `session.read` only; the region ring comes from the host `region-diagnostics` route with `host-route-unavailable` fallback on older hosts. |
| Mod state and diagnostics | Logs, runtime snapshot, module enumeration, bounded process memory inspection, code export, and local SLDELTA inspection retain their existing entry points. Loader control and debug overlay require their negotiated host callbacks. |

`simcity_send_key` and `simcity_confirm_stage` were removed from the MCP catalog.
Use named game operations and observed stages. External mod tools are registered
and granted separately. Their behavior is owned by their providers.

## Background disposition matrix

Every built-in catalog tool carries exactly one disposition:

- `verified-background` — the MCP server handles the tool without Windows
  activation, cursor movement or injected input. The dispatch path is covered by
  the static no-OS-input guard and, for `simcity_enter_game`,
  `simcity_load_city` and `simcity_capture_window`, by the independent observer
  harness ([background acceptance](background-acceptance.md)).
- `host-gated:<reason>` — the tool is background-safe when the host reports its
  owner-bound operation ready (`capabilities.operations[].ready: true`) and is
  otherwise unavailable with `<reason>`. The five interaction tools are
  `host-gated:missing-interaction-seam`; on a host without a qualified native
  interaction seam they stay unpublished, and on a host that reports the
  operation ready they resolve to `verified-background`.
- `unavailable:<host reason>` — Simoder's operation-readiness catalogue refuses
  the operation on this build; the tool is not advertised and the reason is
  reported through `simoder_get_capabilities`.
- `replaced-by:<tool>` — a retired catalog name; use the named replacement.

This table is machine-checked by `tests/catalog_matrix.rs`: a catalog tool
without a row, a row with a different label, or a live-advertised tool outside
this table fails `cargo test -p simoder-mcp`. Live-host acceptance of each
operation remains tracked separately in [native sessions](native-session.md).

| Tool | Disposition | Evidence |
| --- | --- | --- |
| `simcity_assign_zone` | host-gated:missing-interaction-seam | verified-background when the host reports `assign-zone` ready; otherwise unavailable:missing-interaction-seam — Simoder has no qualified background interaction seam for world mutation |
| `simcity_build_road` | host-gated:missing-interaction-seam | verified-background when the host reports `build-road` ready; otherwise unavailable:missing-interaction-seam — Simoder has no qualified background interaction seam for world mutation |
| `simcity_capture_window` | verified-background | observer harness + no-OS-input guard; live capture on the production host (2026-12-23) |
| `simcity_claim_city` | verified-background | dispatcher only; scoped owner-bound operation; no OS input path; live QA flow on the production host (2026-12-23) |
| `simcity_click` | host-gated:missing-interaction-seam | verified-background when the host reports `click` ready; otherwise unavailable:missing-interaction-seam — Simoder has no qualified background interaction seam for world mutation |
| `simcity_close_game` | verified-background | dispatcher only; no OS input path |
| `simcity_create_sandbox_region` | verified-background | dispatcher only; scoped owner-bound operation; no OS input path; live QA flow on the production host (2026-12-23) |
| `simcity_drag` | host-gated:missing-interaction-seam | verified-background when the host reports `drag` ready; otherwise unavailable:missing-interaction-seam — Simoder has no qualified background interaction seam for world mutation |
| `simcity_enter_game` | verified-background | observer harness + no-OS-input guard; live host acceptance pending |
| `simcity_get_build_tools` | verified-background | dispatcher only; no OS input path |
| `simcity_get_diagnostics` | verified-background | dispatcher only; read-only (`session.read`, no `session.mutate`); includes `regionLoadDiagnostics` bounded ring (≤32 entries, same log contract; no OS input path) |
| `simcity_get_native_session` | verified-background | dispatcher only; no OS input path |
| `simcity_get_region_details` | verified-background | dispatcher only; no OS input path |
| `simcity_get_region_metadata` | verified-background | dispatcher only; read-only; no OS input path |
| `simcity_get_region_runtime` | verified-background | dispatcher only; read-only; no OS input path |
| `simcity_get_region_templates` | verified-background | dispatcher only; no OS input path |
| `simcity_get_regions` | verified-background | dispatcher only; no OS input path |
| `simcity_get_startup_state` | verified-background | dispatcher only; no OS input path |
| `simcity_get_world_unit` | verified-background | dispatcher only; no OS input path |
| `simcity_get_world_units` | verified-background | dispatcher only; no OS input path |
| `simcity_inspect_ui_tree` | verified-background | dispatcher only; no OS input path |
| `simcity_load_city` | verified-background | observer harness + no-OS-input guard; live host acceptance on the production host (2026-12-23) |
| `simcity_move_camera` | verified-background | dispatcher only; no OS input path; live host acceptance pending |
| `simcity_place_building` | host-gated:missing-interaction-seam | verified-background when the host reports `place-building` ready; otherwise unavailable:missing-interaction-seam — Simoder has no qualified background interaction seam for world mutation |
| `simcity_query_ui_dom` | verified-background | dispatcher only; no OS input path |
| `simcity_return_to_menu` | verified-background | dispatcher only; no OS input path |
| `simcity_save_city` | verified-background | dispatcher only; no OS input path; live host acceptance pending |
| `simcity_select_tool` | verified-background | dispatcher only; no OS input path; live host acceptance pending |
| `simcity_skip_intro` | verified-background | dispatcher only; no OS input path |
| `simcity_start_session` | verified-background | dispatcher only; no OS input path |
| `simcity_wait_for_stage` | verified-background | dispatcher only; no OS input path |
| `simoder_eval_ui_bridge` | verified-background | dispatcher only; no OS input path |
| `simoder_export_game_code` | verified-background | dispatcher only; no OS input path |
| `simoder_get_bridge_telemetry` | verified-background | dispatcher only; no OS input path |
| `simoder_get_capabilities` | verified-background | dispatcher only; no OS input path |
| `simoder_get_game_modules` | verified-background | dispatcher only; no OS input path |
| `simoder_get_game_operation` | verified-background | dispatcher only; no OS input path |
| `simoder_get_logs` | verified-background | dispatcher only; no OS input path |
| `simoder_get_mod_settings` | verified-background | dispatcher only; read-only; no OS input path |
| `simoder_get_runtime_state` | verified-background | dispatcher only; no OS input path |
| `simoder_get_service_info` | verified-background | dispatcher only; no OS input path |
| `simoder_get_ui_state` | verified-background | dispatcher only; no OS input path |
| `simoder_inspect_sldelta` | verified-background | dispatcher only; no OS input path |
| `simoder_read_game_memory` | verified-background | dispatcher only; no OS input path |
| `simoder_reset_mod_settings` | verified-background | dispatcher only; owner-bound mutation; no OS input path |
| `simoder_set_mod_enabled` | verified-background | dispatcher only; no OS input path |
| `simoder_set_mod_settings` | verified-background | dispatcher only; owner-bound mutation; no OS input path |
| `simoder_validate_region_mod` | verified-background | dispatcher only; read-only; no OS input path |
| `simoder_unlock_debug_tools` | verified-background | dispatcher only; no OS input path |
| `simcity_send_key` | replaced-by:simcity_skip_intro | retired: use named game operations |
| `simcity_confirm_stage` | replaced-by:simcity_get_startup_state | retired: observe the native stage |

Live counts: 44 `verified-background`, 5 `host-gated:missing-interaction-seam`,
0 `unavailable:missing-interaction-seam`, 0 `unavailable:missing-execution-scope`,
2 retired replacements. Against a host that advertises every availability-ready
route but no interaction seam, the live catalog publishes the 44
`verified-background` tools. Against a host whose `operations` catalogue reports
the five interaction operations ready, it publishes all 49 built-in tools and the
five resolve to `verified-background`.

## Focus and minimized-window behavior

Every built-in tool is audited for foreground/input behavior and minimized-window
behavior in [focus and minimized behavior](focus-and-minimized.md). That table is
machine-checked against `BuiltinToolId` by `tests/catalog_matrix.rs`; no tool
activates or focuses the game window, moves the cursor or injects input.

## Cold start

Cold start is a separate DevTools program outside the game install:
`simoder-cold-start` ([cold start](cold-start.md)). The Codex bridge never
launches a URI; it only forwards to a running endpoint. The cold-start
measurement records the foreground window and cursor before and after the EA
launch, and reports an unqualified activation as an explicit acceptance item.

## Loopback transport bounds

The Streamable HTTP endpoint (`127.0.0.1:47391/mcp`) answers every JSON-RPC request with one
`application/json` body and an exact `Content-Length`; there is no SSE or chunked response stream.
Request and response framing are bounded independently:

| Bound | Limit | On violation |
| --- | --- | --- |
| JSON-RPC request frame (`MAX_MCP_FRAME_BYTES`) | 32 MiB | HTTP `413 Payload Too Large` with JSON-RPC error `-32600` |
| JSON-RPC response body (`MAX_MCP_RESPONSE_BYTES`) | 64 MiB | HTTP `200 OK` with a complete JSON-RPC error, code `-32002` |

A frame capture carries the base64 `image/png` block **and** its `structuredContent`, so one
3840×2160 capture is a multi-megabyte response. Those responses are delivered completely: the
connection stays open until the client has read the declared body, so the socket teardown cannot cut
the tail of the response. A response that would exceed 64 MiB fails closed with one small, complete
frame instead of a truncated body or a dropped connection:

```json
{"jsonrpc":"2.0","id":1,"error":{"code":-32002,"message":"payload_too_large: the JSON-RPC response is 73400320 bytes, above the 67108864-byte MCP response limit","data":{"error":"payload_too_large","observedBytes":73400320,"limitBytes":67108864}}}
```

The `id` of the oversized request is preserved. Both bounds are defined in
[`config.rs`](../crates/simoder-mcp/src/config.rs); the framing lives in
[`http_server.rs`](../crates/simoder-mcp/src/http_server.rs).

**Request transport.** The loopback Streamable HTTP server parses the request line and
headers with the audited `httparse` crate (`1.10.1`, resolved from the local offline registry;
`Cargo.lock` pins the checksum) instead of hand-rolled header splitting. MCP limits are unchanged
and enforced around it: request line `8 KiB` (`MAX_HTTP_LINE_BYTES`), total head `32 KiB`
(`MAX_HTTP_HEADER_BYTES`), at most `64` header fields, request frame `32 MiB`
(`MAX_MCP_FRAME_BYTES`), and `Content-Length` must be digits with duplicate values agreeing
(non-numeric/conflicting values fail `400`, never parsed as zero). Chunked chunk sizes use
`httparse::parse_chunk_size`. Malformed/oversized heads keep the same bounded `400`/`431`
text responses; the 64 MiB response cap, `payload_too_large` (`-32002`) frame, exact
`Content-Length`, and `wait_for_peer_close` teardown above are unchanged.

`simcity_get_diagnostics` additionally returns `regionLoadDiagnostics`: the newest ≤32
`region-load` diagnostics from Simoder's in-memory ring (`kind`/`reason`/`stage`/`regionId`/
`cityUid`/`environment`/`code`/`resource`/`detail`/`line`, same codes and wording as the
`simoder.region` log contract). It is read-only, needs no `session.mutate` grant, is served by the
host's `region-diagnostics` route without a game call, and is far below the 64 MiB response limit;
an older host without the route yields `regionLoadDiagnostics: {"available":false,"reason":
"host-route-unavailable"}`.

## Bounds and fidelity limits

The bounds below are classified by why they exist. Framing and security bounds are fixed; host
contract bounds mirror Simoder and cannot be raised from this repository alone; product bounds are
configurable per installation where practical.

| Class | Bound | Value | Rationale / override |
| --- | --- | --- | --- |
| Security framing | HTTP request line / header block / header count | 8 KiB / 32 KiB / 64 fields | Bounds untrusted loopback request parsing before allocation. |
| Security framing | JSON-RPC request frame (`MAX_MCP_FRAME_BYTES`) | 32 MiB | Bounds one inbound frame; a larger request gets HTTP `413` and JSON-RPC `-32600`. |
| Security framing | JSON-RPC response body (`MAX_MCP_RESPONSE_BYTES`) | 64 MiB | One complete response must fit the bounded writer; a larger response returns one complete `-32002` error. |
| Security framing | Native/MCP error message (`MAX_MCP_ERROR_MESSAGE_BYTES`) | 4096 bytes | Truncates public error text on a UTF-8 boundary. |
| Security framing | Configuration document (`MAX_CONFIG_TOON_FILE_BYTES`) | 1 MiB | Rejects an oversized `simoder/config.toon` whole. |
| Security framing | Host callback and game-operation reply buffers | 4 KiB callbacks; 16 KiB non-capture operations; 8 MiB capture frame; 1 MiB runtime snapshot | Bounded ABI reply buffers. The 8 MiB capture buffer covers a worst-case base64 PNG at the host's 1280 × 720 wire size. |
| Host contract | World-unit page (`offset` / `limit`) | `0..=999999` / `1..=64` | Simoder's router enforces the same page; raising it requires a host change. |
| Host contract | Log tail (`simoder_get_logs`) | `1..=200` lines | Simoder's log route returns at most 200 lines (`MAX_RETURNED_LINES` in Simoder's `crates/simoder-d3d9/src/diagnostics_observation/logs.rs`). |
| Host contract | UI inspection | depth `0..=8`, nodes `1..=300`, DOM elements `1..=100` | Bounded response size for live UI walks. |
| Host contract | Capture receipt | fresh for 30 s, 32-entry history | Simoder invalidates receipts on resize/DPI change and eviction. |
| Host contract | Region-load diagnostics ring | newest 32 entries | Simoder's bounded in-memory ring. |
| Product (configurable) | `simoder_read_game_memory` length | default `1..=1048576` bytes; `SIMODER_MCP_MAX_MEMORY_READ_BYTES` raises to at most `16777216` | Analysis reads exceed one page; the 16 MiB ceiling keeps hexadecimal output inside the 64 MiB response bound. |
| Product (configurable) | Wait and session `timeoutSeconds` | default `1..=300` s; `SIMODER_MCP_MAX_WAIT_TIMEOUT_SECS` raises to at most `3600` s | Client wait bounds; the host clamps each game-operation call to 8 s and `simcity_wait_for_stage` polls. A client transport timeout must cover any raised value. |

Fidelity limitations:

- `simcity_capture_window` returns Simoder's wire frame scaled to fit 1280 × 720 while preserving
  aspect ratio. It is render evidence for the game window, not a full-resolution desktop or native
  back-buffer capture; a 4K frame is downscaled to 1280 × 720.
- `simoder_read_game_memory` reads complete byte ranges at call time from the owning game process
  and fails on unreadable or partial ranges; a read is not an atomic simulation snapshot and may
  race live updates.
- `simoder_export_game_code` captures executable sections twice from the live image and combines
  them with disk headers; non-code sections remain disk bytes and writable runtime data/heap are
  not exported. It is an analysis artifact, not a runnable EXE or complete process dump.
- `simoder_get_logs` and `simcity_get_diagnostics` return bounded tails and rings; older records
  are not available through MCP.
- `simoder_get_bridge_telemetry` observes only calls routed through wrapped EAWebKit JavaScript
  bindings; native bridge calls and unwrapped bindings are outside its scope.
- `simcity_get_region_runtime` reports per-city scalar water level and sampled CPU height buffers,
  not a spatially varying river elevation map.

See [native sessions](native-session.md) for host and client compatibility.
