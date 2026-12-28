# Native game sessions

The optional in-game MCP mod submits named requests to Simoder's semantic host
table. Simoder owns the embedded EAWebKit router and executes requests on its
owning thread. The production Simoder `d3d9.dll` compiles the automation host
surface and semantic table v7 into every build; pair it with the matching MCP DLL
and arm the strict `automation` scope. No diagnostic Simoder build or special
feature flag is required. Native-module lifecycle ABI v2 is compatible with older
tables; hosts without the v6/v7 operation slots keep their observation tools and
report game operations as unavailable.

The `capabilities` reply negotiates the operation contract (`contractVersion`).
This client requires contract v1 and only publishes or dispatches owner-bound
tools to a host that advertises it; a host without a negotiated contract keeps
its observation tools and refuses owner-bound tools with the concrete reason.
Per-tool grant, route/op and live state are listed in
[capability status](capability-status.md); the background disposition matrix is
in [tool inventory](tool-inventory.md).
The reply also carries one `operations` entry per catalogued operation with
`ready` and a `reason` when it is not (`sandbox-unconfigured`,
`renderer-not-observed`, `missing-interaction-seam`, `missing-execution-scope`).
Requests carry only the members their named operation declares; no client sends
an unused `null` member, and the host rejects any non-null undeclared field.

Semantic table v7 adds the owner-bound `simcity_enter_game` and
`simcity_skip_intro` operations. Both require the client's `session.mutate`
grant. The local bootstrap grants it only when `simoder/config.toon` under the
game root declares an armed strict `automation` scope — the same single source
the host uses for in-process game mutations:

```toon
automation:
  sandbox: true
  regionId: 6
  cityId: 34
  cityUid: 1026
```

or the sandbox-class form (`automation: {sandbox: true, sandboxClass: true}` with
no identifiers). Explicit identifiers always narrow the scope to that exact city
even when `sandboxClass: true` is set, and `SIMODER_AUTOMATION_SANDBOX` is always
exact-city: use the `sandboxClass`-only form for QA that creates/claims regions or
moves the camera across claimed Sandbox cities. An exact scope refuses
`simcity_create_sandbox_region` and active-city actions on another city; those
refusals name the narrowing or the active and configured identities. The schema,
aliases and validation are identical to the host's
`AutomationConfig`; a missing table, `sandbox: false` (even with staged ids), a
partial/invalid scope, or an unreadable/malformed document denies the grant and
fails closed. The retired `mcp.allowGameActions` table and
`SIMODER_MCP_ALLOW_GAME_ACTIONS` override are ignored and never grant; the host
loader reports a leftover `mcp` table as an ignored unknown root key, so delete
it from existing installs. The startup log reports the effective source, for
example `simoder-mcp grants: game-actions=configured(automation)
other=always(...)` or `game-actions=disabled(default)`. The loader checks the exact native owner and the MCP
request revalidates the client registration, consent and grant revision at
dispatch on the game thread. Revoking and regranting a permission does not revive
an already queued request. The SimCity view checks the current updater or intro
phase immediately before invoking the corresponding game binding.

Use `simoder_get_game_operation` with the returned `operationId` to inspect
dispatch progress. The status belongs to the original client registration and
native owner. Simoder retains up to 64 records and only evicts terminal records.
A client sharing the bootstrap bearer token and registration shares that namespace.
A `returned` dispatch state means the engine call returned. Menu readiness
still requires the separately observed `main_menu` phase. If the operation
returns an intro observation, invoke `simcity_skip_intro` as a separate
authenticated request.

`simcity_get_startup_state` reports a native observation when the host can read the
active view. Process observation alone only establishes that the process is running.
The observation separates `frontendLoading` (launcher/front-end preload) from
`cityLoading` (city simulation loading); `loadingFinalized` applies only to city
simulation and may be `false` in `mainMenu`. It also carries an additive `details`
object (`stageSinceMs`, `stalledSeconds`, `loadingFinalizedScope: "cityOnly"`, and
optional observed `launcherPreload`/`network` objects when the host provides them)
plus an `allowedTools` array (empty `[]` when the stage is unrecognized).
`simcity_start_session` resolves a unique claimed Sandbox city and confirms an
already active target using the region ID, box ID and city UID. Stage preconditions
are enforced with structured errors (`McpToolError::StatePrecondition` ->
`structuredContent.error` with `code`, `message`, `currentStage`, `requiredStage`,
`nextTool`, `nextToolArgs`, `thenRetry`, optional `stalledSeconds`, plus a `Next:`
line appended to `content[0].text`): `requires_stage` directs the caller to
`simcity_enter_game` (at `launcherPlay`), `simcity_skip_intro` (at `intro`), or
`simcity_wait_for_stage`; `requires_human_action` and `stalled` /
`suspectedInfiniteLoading` return early and never trigger force-kill. Plain
`PublicMcp` errors keep `structuredContent` omitted. Loading a city
requires an armed automation scope in the Simoder process: `SIMODER_AUTOMATION_SANDBOX`
(an exact JSON object with positive integer `regionId`, `cityId` and `cityUid`
fields, which takes precedence when set) or the `automation` table in
`simoder/config.toon` (exact target or sandbox-class). Missing, invalid and
mismatched scopes are refused. This scope is independent of the MCP arguments. The game must
report a SinglePlayer main menu through both `OnlineGameState` and the existing
UI observation. The target region must be Sandbox and contain exactly one
claimed box with the configured UID. The box ID must also identify that city
uniquely across the playing-region catalog. Simoder rechecks the mode at
dispatch. Completion requires the finalized exact city and a separate native
SinglePlayer observation. An inactive UI flag may be absent in a loaded city.

`simcity_load_city` also accepts `consentId` from a prior `pendingConsent` receipt.
When the requested city is outside the configured automation scope and the host's
`automation.allowPromptOutsideScope` is on, the host may return the 15-field
`pendingConsent` receipt under `result.pendingConsent` (state `pending`) without
dispatching the load. Retrying the same call with `consentId` polls the prompt:
while pending the receipt is returned again, and once the user allows, the host
consumes the one-shot consent and loads the city in that same call. Denied, timed
out, revoked and already-consumed consents return a readable failure (`MCP consent
was denied|timed out|revoked|already consumed`); the tool never auto-retries the
mutation. Sandbox-class and in-scope targets dispatch exactly as before without a
prompt.

`nativeMode` reports `singlePlayer`, `multiplayer`, or `null` when the game
does not provide a recognized `OnlineGameState`. The current guarded load
has fixture coverage. Live validation across both game modes is pending.

`simcity_save_city` uses that same scope and requires the exact finalized,
active SinglePlayer city. It reports whether the engine confirmed the save.
`simcity_return_to_menu` first confirms the game's save-and-quit request and
then checks the permit and deadline again before asking the game to return. The receipt can report a
confirmed save with a cancelled or indeterminate menu transition.

`simcity_close_game` uses that same save and reauthorization sequence with the
game's normal application exit. The receipt confirms dispatch when it arrives.
The host runs inside SimCity, so the connection can close before the receipt.
Observe the process before retrying an ambiguous exit.

`simcity_move_camera` requires the same active Sandbox and `session.mutate`.
The receipt reports a queued game command with a sampled camera pose when
available. Use `simoder_eval_ui_bridge` with `RequestGameData` and `camera` in
a finalized city to inspect the pose after the game updates it.

`simcity_select_tool` uses the same Sandbox scope and mutation grant. It queues
an available unlocked palette tool, optionally with a draw mode for a road tool,
or queues clearing the current selection. The receipt includes any tool selection
observed immediately afterward. A queued road mode still needs game validation.

`simcity_capture_window` requests a new presentation from the Simoder renderer
route with `target` set to `auto` or `game`. The current adapter covers the ordinary
windowed Direct3D 9 device and its primary back buffer. It returns a PNG and
metadata with a `captureId`, `capturedAtUnixMs`, image dimensions and native frame
dimensions. Image dimensions fit within 1280 × 720 while preserving aspect
ratio. A lost device, expired request or unsupported presentation returns
`no_frame`, and a minimized game window reports `no_frame` immediately because
it presents no new frame. The adapter requires an actual render callback and
uses no desktop capture. It was exercised live on the production host, where
Simoder scales the wire frame to fit 1280 × 720; the result is render evidence at
that fidelity rather than a full-resolution capture.

A capture response carries the base64 `image/png` block plus `structuredContent`, so
the JSON-RPC body is several times the PNG size. The loopback HTTP transport
delivers large responses completely with an exact `Content-Length` and waits
boundedly for the client to close before dropping the socket, so a multi-megabyte
capture is not cut at one socket buffer (`ECONNRESET`). The JSON-RPC response limit
is **64 MiB** (`MAX_MCP_RESPONSE_BYTES`); a response that would exceed it returns
HTTP `200` with a complete JSON-RPC error `code:-32002`,
`data.error:"payload_too_large"`, `data.observedBytes`, `data.limitBytes` and no
partial result (never a truncated body). Separately, the host ABI `capture-frame`
reply buffer is **8 MiB** (`GAME_FRAME_RESPONSE_CAPACITY`); an ABI reply above that
capacity fails as a clean public tool error before the HTTP layer. The capture
image is scaled to fit 1280 × 720, and 8 MiB fits a worst-case base64 PNG at that
wire size. All transport, host-contract, and fidelity limits are classified in
[bounds and fidelity limits](tool-inventory.md#bounds-and-fidelity-limits).

On a host with session-bound captures, pass `captureId` to
`simoder_get_game_operation` to check `result.bindingValid`. Simoder validates
the issuing native owner and client registration, the current window binding and
its geometry. Receipts expire 30 seconds after presentation or when evicted from
the 32-entry history. Resize and DPI changes invalidate earlier receipts. This
check covers the frame binding. Camera and scene continuity need separate
validation before gesture dispatch. Earlier hosts can still return images for
observation.

When the game window is minimized, the renderer cannot present a new frame. If a fresh frame was
captured in the same window binding within the last 5 minutes, the host returns that last frame
as an explicitly stale image: metadata carries `fresh: false`, `stale: true`,
`staleReason: "minimized"`, the original `capturedAtUnixMs`, the current `ageMs`, and a new
`captureId` that is never added to the receipt ledger. Without such a frame the capture returns
`no_frame`. A stale frame is never presented as fresh and its identifier cannot pass
`capture-status` or authorize a gesture.

`simcity_build_road`, `simcity_assign_zone`, `simcity_place_building`,
`simcity_click` and `simcity_drag` use the same owner-bound permit as the other
city actions. The host validates the request at admission: the armed Sandbox scope, finite world
points, a canonical fresh `captureId` receipt for the caller's session and current window
geometry, normalized `0..=1` gesture coordinates, positive tool identity, steps `1..=256` and
rotation steps `-16..=16`. An admitted request is then applied by the host's installed native
interaction seam on the owning game thread (no OS input or window activation); a seam that queues
work reports `settled: false`, and the receipt then carries an `unobserved` postcondition instead
of claiming a change. The receipt includes the admitted Sandbox target, the operation name, the
typed postcondition (`unit-snapshot` before/after for road and building placement, `zone-lots`
before/after for zoning, `tool-selection` before/after for gestures) and the bounded seam receipt.
No build currently installs a qualified native seam, so the readiness catalogue reports
`missing-interaction-seam` for all five and the tools are not published. When a host reports an
operation ready in `capabilities.operations`, MCP publishes that tool; when it reports `ready:
false` or names no seam, the tool stays unpublished and `simoder_get_capabilities` reports the
host reason. They never fall back to OS input or desktop capture. Focus and minimized-window
behavior per tool is documented in [focus and minimized](focus-and-minimized.md).

`simcity_create_sandbox_region` and `simcity_claim_city` are owner-bound
semantic v7 operations that require an armed Sandbox scope. Region creation
requires `sandboxClass` and an ACTIVE template (including mod-declared
templates), and confirms through `CreateRegion` plus a Sandbox check. Claiming
requires `sandboxClass` or a matching exact city scope and an unclaimed Sandbox
box, and confirms through `CreateBox` plus `isClaimed`. Both allowlist names and
never auto-retry a partial outcome. Both were exercised live through the
one-command QA flow on the production host; see [capability status](capability-status.md).

A region declared by a mod (`region.toon`) lives in Simoder's region engine, not
in the game's native region catalog. `GetRegionDetails` is answered by the game,
so such a region is not addressable or loadable; `simcity_load_city` and
`simcity_start_session` report that boundary instead of a generic native
"no result" error. The configured automation Sandbox must name a game-created
Sandbox region and one claimed box in it.

The Codex bridge uses the versioned `/mcp/background-v1` path to prevent an
older native mod from receiving its requests. It advertises an empty catalog
while the endpoint is absent or incompatible, and it never launches a URI or a
process itself.

Cold start is a separate DevTools program invoked on demand, not by the in-game
module or the bridge: `simoder-cold-start` in
[`crates/simoder-autonomy`](../crates/simoder-autonomy) requests the EA superlink
when the game is not running, waits for the authenticated endpoint, and reports a
concrete blocked state for login, update, consent, installation and token
problems. It samples the foreground window and cursor before and after the attempt
and reports an unavoidable EA App/SimCity activation as `unqualified` instead of a
background success. See [cold start](cold-start.md) and
[background acceptance](background-acceptance.md) for the invocation, report
schema and acceptance status. Runtime qualification on this build remains an
operator-run item; the automated coverage is MCP-side.

Simoder's owning-thread queue cancels an expired request if it has not started.
A timeout after start leaves an unknown outcome. Observe the game session before
retrying. `simcity_wait_for_stage` and session-transition `timeoutSeconds` accept
1..=300 by default; `SIMODER_MCP_MAX_WAIT_TIMEOUT_SECS` raises the bound to at most
3600, and the client transport timeout must cover any raised value. The [tool
inventory](tool-inventory.md) describes the operation groups and their current
availability.

`simcity_get_region_runtime` reads the active Simoder region-engine runtime
parameters (environment, PlayArea, ecoSide, physicsFace, controlMap4Cpu/physicsFace
stride, external cZoningGrid dimensions, 0x0469A3F7 shader isolation) and live
game-thread terrain height buffers (CPU physics height, F0 original height,
per-city water level scalar) plus F0 coordinate indices at optional
`(sampleX, sampleY)`; it fails closed when terrain is unloaded or outside the
live x86 render loop. `simcity_get_region_metadata` reads declared mod region
metadata (registered environments, allocated claim-template entries, per-city
deposit ratings for Claim City) and reports `modSettings.available = true`
(`storageDir: "simoder/mod-settings"`, `format: "toon"`). Per-mod settings are
exposed via `simoder_get_mod_settings` (`session.read`, `mod-settings-get`),
`simoder_set_mod_settings` (`session.mutate`, `mod-settings-set`), and
`simoder_reset_mod_settings` (`session.mutate`, `mod-settings-reset`), consuming
Simoder's owner-bound mod-settings host contract with zero persistence/validation logic
in MCP. `simoder_validate_region_mod` delegates 100% of
validation to Simoder's `load_region_mod` single rule source and returns the
exact `RuleId` findings; MCP carries no validation logic.

`simcity_get_diagnostics` is a read-only observation tool (it requires only
`session.read`, never `session.mutate`). In addition to the startup/overlay/log/capture
fields it returns `regionLoadDiagnostics`: the newest ≤32 records from Simoder's
in-memory `region-load` ring (`kind`, `reason`, `stage`, `regionId`, `cityUid`,
`environment`, `code`, `resource`, `detail`, `line`) with the same codes and wording
as the shipped `simoder.region` log contract, covering the load result (`102`/`10014`),
unknown-save and state-header rejections, and D3D stage/resource failures. The host
serves it from the read-only `{"op":"region-diagnostics"}` route without a game call
or sandbox scope; a host that does not know the route reports
`regionLoadDiagnostics: {"available":false,"reason":"host-route-unavailable"}`.
