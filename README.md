# Simoder-MCP

[![Download Latest (Nightly)](https://img.shields.io/github/actions/workflow/status/SimCity13-Modders/Simoder-MCP/ci.yml?branch=main&label=Download%20latest%20(nightly)&logo=githubactions&logoColor=white)](https://nightly.link/SimCity13-Modders/Simoder-MCP/workflows/ci/main/simoder-mcp-windows-x86.zip)
[![Download Latest Release](https://img.shields.io/github/v/release/SimCity13-Modders/Simoder-MCP?label=Download%20latest%20release&logo=github)](https://github.com/SimCity13-Modders/Simoder-MCP/releases/latest)
[![Star](https://img.shields.io/github/stars/SimCity13-Modders/Simoder-MCP?style=social)](https://github.com/SimCity13-Modders/Simoder-MCP/stargazers)

**Simoder-MCP** (`simoder.devtools` -> `simoder_mcp.dll`) is the optional, game-owned **Model Context Protocol (MCP)** DevTool native mod for **Simoder**. Built in Rust (`edition = "2024"`), it runs inside the game process over Simoder's `ABI v2` Native Module Host Boundary (`SimoderModule_QueryV2`, `PrepareV2`, `AdmitV2`, `QuiesceV2`, `DrainV2`) and lets MCP clients (such as Antigravity, Claude, or Codex) inspect supported game state and invoke Simoder and mod-registered operations.

## Dependencies & Requirements

- **Runtime**: [Simoder](https://github.com/SimCity13-Modders/Simoder) (`d3d9.dll`) + [Simoder-Base](https://github.com/SimCity13-Modders/Simoder-Base) (`mods/simoder.base`)
- **Production host**: the released Simoder `d3d9.dll` already compiles the automation host surface and semantic table v7; MCP game operations and owner-bound transitions work without a diagnostic Simoder build. Mutations still require an armed `automation` scope in `simoder/config.toon` (exact city or `sandboxClass`) and the one-time native trust approval.
- **Trust Approval**: Native `.dll` mods require explicit one-time SHA-256 approval in Simoder's in-game **Mods → Native DLLs** tab (`simoder/native_trust.toon`).
- **Building from source (optional)**: Rust toolchain with `x86_64-pc-windows-msvc` and `i686-pc-windows-msvc` targets.

## Installation

1. Install [Simoder](https://github.com/SimCity13-Modders/Simoder) and [Simoder-Base](https://github.com/SimCity13-Modders/Simoder-Base).
2. Download `simoder_mcp.dll` + `mod.toml` from the **Release** or **Nightly** badge above (or build `target/i686-pc-windows-msvc/release/simoder_mcp.dll`).
3. Place them in `<SimCity Install>\mods\simoder.devtools\`:

```text
<SimCity Install>/
  mods/
    simoder.devtools/
      mod.toml
      simoder_mcp.dll
```

4. Launch SimCity, open **Mods → Native DLLs**, and click **Approve** on **Simoder Developer Tools (Native MCP)**.
5. Point your MCP client at the local Simoder MCP endpoint using the generated bearer token in `<SimCity Install>\simoder\mcp_token.txt`.
6. For game mutations, arm the strict `automation` table (exact city or `sandboxClass: true`) and verify `simoder_get_capabilities` reports the expected `operations` readiness. Observation tools need no automation scope.

---

## Architecture & Security Model

- **Game-Bound Lifecycle**: `PrepareV2` stages the module; `AdmitV2` starts the MCP host only after native trust and `Simoder-Base` readiness; `QuiesceV2` and `DrainV2` cleanly close admission on disable or exit.
- **Consent & Grants (`McpAuthManager`)**: Every `initialize`, `tools/list`, and `tools/call` request validates client identity, SHA-256 token digest, runtime epoch, explicit user consent, and fine-grained `McpGrant` scopes (`session.read`, `session.mutate`, `world.inspect`, `mods.control`, `memory.analysis`, `ui.input`, `openscp.diagnostics`, plus mod namespace grants).

  The native HTTP bootstrap provisions one consented loopback session. It grants
  `session.mutate` only when `simoder/config.toon` declares an **armed** strict
  `automation` scope — the same single source the host uses for in-process game
  mutations:

  ```toon
  automation:
    sandbox: true
    regionId: 6
    cityId: 34
    cityUid: 1026
  ```

  or the sandbox-class form (`automation: {sandbox: true, sandboxClass: true}`
  with no identifiers). A missing table, `sandbox: false`, a partial/invalid
  scope, or an unreadable/malformed document denies the grant; failures fail
  closed (`WARN denied(config-invalid)`) instead of falling back. The retired
  `mcp.allowGameActions` table and `SIMODER_MCP_ALLOW_GAME_ACTIONS` override are
  ignored and never grant. Admitted sessions log the effective source once
  (`simoder-mcp grants: game-actions=configured(automation)
  other=always(...)` / `disabled(default)`). The MCP server supports live grant
  revocation in its auth manager. The bootstrap does not provide a user-facing
  revocation UI.

  The host's own armed scope may also come from the exact JSON target in
  `SIMODER_AUTOMATION_SANDBOX`, which takes precedence over the `automation` table
  in `simoder/config.toon` when set (see [native sessions](docs/native-session.md)).
- **Decoupled Mod Tool Extensions**: Automatically exposes optional tools registered by other mods in `Simoder`'s `HostToolRegistry` (e.g. `simoder.ui_inspector.*`) without hard dependencies.

## Built-in MCP Tools

See the [tool inventory](docs/tool-inventory.md) for availability and the
[capability status](docs/capability-status.md) for the per-tool purpose, grant,
route/op and live state of all 49 built-in tools; the
[native session guide](docs/native-session.md) covers the production host contract.
The production Simoder `d3d9.dll` compiles the automation host surface and semantic
table v7 into every build, so named game operations and owner-bound front-end
transitions work with this MCP mod after installing/trusting it and arming the
`automation` scope — no special Simoder rebuild is required. Older Simoder hosts
without v6/v7 keep their observation tools and report the concrete refusal. The
D3D9 renderer capture path was exercised live on the production x86 DLL on 2026-12-23
and its wire frame is scaled to fit 1280 × 720; see the
[capability status](docs/capability-status.md) for the per-tool live state.
Loading, returning to the menu and closing the game require the one-city Sandbox scope
and were exercised live on the production host; saving the city and moving the camera
require the same scope and have fixture coverage only.
The five world/gesture tools are host-gated: they stay unpublished and report
`missing-interaction-seam` until Simoder qualifies a background interaction seam, then become
available as `verified-background` when the host reports their operations ready. Every tool's
focus/input and minimized-window behavior is audited in
[focus and minimized behavior](docs/focus-and-minimized.md); no tool activates or focuses the game
window, moves the cursor or injects OS input. Cold start is no longer an MCP tool: the on-demand
`simoder-cold-start` DevTools program (see below) requests the EA superlink outside
the game install and reports installation/login/update/consent blocks.

| Category | Tools |
| --- | --- |
| **Session & Lifecycle** | `simcity_get_startup_state`, `simcity_start_session`, `simcity_enter_game`, `simcity_get_native_session`, `simcity_close_game`, `simcity_save_city`, `simcity_return_to_menu`, `simcity_skip_intro`, `simcity_wait_for_stage`, `simcity_get_diagnostics`, `simoder_get_game_operation` |
| **Game Frames & UI** | `simcity_capture_window`, `simcity_click`, `simcity_drag`, `simcity_inspect_ui_tree`, `simcity_query_ui_dom` |
| **Regions, Cities & World** | `simcity_get_region_templates`, `simcity_get_regions`, `simcity_get_region_details`, `simcity_get_region_metadata`, `simcity_get_region_runtime`, `simcity_create_sandbox_region`, `simcity_claim_city`, `simcity_load_city`, `simcity_get_build_tools`, `simcity_assign_zone`, `simcity_build_road`, `simcity_place_building`, `simcity_get_world_units`, `simcity_get_world_unit`, `simcity_move_camera`, `simcity_select_tool` |
| **Mods & Scripts** | `simoder_get_runtime_state`, `simoder_set_mod_enabled`, `simoder_get_logs`, `simoder_get_ui_state`, `simoder_get_mod_settings`, `simoder_set_mod_settings`, `simoder_reset_mod_settings`, `simoder_validate_region_mod` |
| **Diagnostics & OpenSCP** | `simoder_get_capabilities`, `simoder_get_service_info`, `simoder_get_game_modules`, `simoder_read_game_memory`, `simoder_eval_ui_bridge`, `simoder_inspect_sldelta`, `simoder_export_game_code`, `simoder_unlock_debug_tools`, `simoder_get_bridge_telemetry` |

Simoder's read-only `zone-lots` and `unit-snapshot` host routes have no dedicated
built-in MCP tool; see the [capability status](docs/capability-status.md) gaps section.

With a v4 loader host, mod control changes the global setting and the runtime
snapshot includes loader state and available script generations. Region overrides
and asynchronous initialization affect the effective result. Component snapshots
are collected separately, so a fresh observation is not an atomic transaction.
Older hosts retain filesystem observations. Debug-tool overlay installation requires
a host v5 overlay capability; without one the live backend returns an explicit
unavailable error. Bridge telemetry requires a compatible
Base UI and reports its JavaScript wrapper coverage and dropped records; it does
not observe calls that bypass those wrappers. Check
`simoder_get_capabilities` before relying on a live integration.

*(Plus dynamic `<mod_id>.<tool_name>` tools contributed by loaded mods such as [Simoder-UI-Inspector](https://github.com/SimCity13-Modders/Simoder-UI-Inspector).)*

## DevTools-side cold start and background observer

`crates/simoder-autonomy` builds two developer programs outside the game install.
Neither is part of `simoder_mcp.dll` and the Codex bridge never invokes them.

- `simoder-cold-start` requests the EA superlink when SimCity is not running, waits
  for the authenticated MCP endpoint, reports a concrete blocked state
  (installation, EA App login/update, consent/trust, token, authentication) and
  measures the foreground window and cursor before/after so an activation is
  reported as `unqualified`. See [cold start](docs/cold-start.md).
- `simoder-background-observer` is the independent observer process for the
  background-acceptance harness; it records foreground, cursor and hook-observed
  input in a machine-readable report. The harness writes its combined report to
  the repository-ignored `target/background-acceptance/` directory by default;
  override it with `SIMODER_BACKGROUND_ACCEPTANCE_DIR` (exact directory) or
  `SIMODER_EVIDENCE_DIR` (report under its `background-acceptance/` subdirectory).
  See [background acceptance](docs/background-acceptance.md), including why
  `.analysis/` is not the default.

```powershell
cargo run -p simoder-autonomy --bin simoder-cold-start -- --json
cargo test -p simoder-autonomy --offline
```

## Build & Verification

```powershell
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy --workspace --all-targets --target i686-pc-windows-msvc -- -D warnings
cargo test --workspace
cargo test --workspace --target i686-pc-windows-msvc
cargo build --release --target i686-pc-windows-msvc -p simoder-mcp
```

See [rust/DECISIONS.md](rust/DECISIONS.md), [rust/MAP.md](rust/MAP.md), [docs/native-session.md](docs/native-session.md), and [docs/ai/definition-of-done.md](docs/ai/definition-of-done.md).
