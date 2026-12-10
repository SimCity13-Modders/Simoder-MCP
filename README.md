# Simoder-MCP

[![Download Latest (Nightly)](https://img.shields.io/github/actions/workflow/status/SimCity13-Modders/Simoder-MCP/ci.yml?branch=main&label=Download%20latest%20(nightly)&logo=githubactions&logoColor=white)](https://nightly.link/SimCity13-Modders/Simoder-MCP/workflows/ci/main/simoder-mcp-windows-x86.zip)
[![Download Latest Release](https://img.shields.io/github/v/release/SimCity13-Modders/Simoder-MCP?label=Download%20latest%20release&logo=github)](https://github.com/SimCity13-Modders/Simoder-MCP/releases/latest)
[![Star](https://img.shields.io/github/stars/SimCity13-Modders/Simoder-MCP?style=social)](https://github.com/SimCity13-Modders/Simoder-MCP/stargazers)

**Simoder-MCP** (`simoder.devtools` -> `simoder_mcp.dll`) is the optional, game-owned **Model Context Protocol (MCP)** DevTool native mod for **Simoder**. Built in Rust (`edition = "2024"`), it runs inside the game process over Simoder's `ABI v2` Native Module Host Boundary (`SimoderModule_QueryV2`, `PrepareV2`, `AdmitV2`, `QuiesceV2`, `DrainV2`) and lets MCP clients (such as Antigravity, Claude, or Codex) inspect supported game state, capture screenshots, drive UI, and invoke mod-registered tools.

## Dependencies & Requirements

- **Runtime**: [Simoder](https://github.com/SimCity13-Modders/Simoder) (`d3d9.dll`) + [Simoder-Base](https://github.com/SimCity13-Modders/Simoder-Base) (`mods/simoder.base`)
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

---

## Architecture & Security Model

- **Game-Bound Lifecycle**: `PrepareV2` stages the module; `AdmitV2` starts the MCP host only after native trust and `Simoder-Base` readiness; `QuiesceV2` and `DrainV2` cleanly close admission on disable or exit.
- **Consent & Grants (`McpAuthManager`)**: Every `initialize`, `tools/list`, and `tools/call` request validates client identity, SHA-256 token digest, runtime epoch, explicit user consent, and fine-grained `McpGrant` scopes (`session.read`, `session.mutate`, `world.inspect`, `mods.control`, `memory.analysis`, `ui.input`, `openscp.diagnostics`, plus mod namespace grants).

  The current native HTTP bootstrap automatically provisions one loopback session
  as consented with all built-in grants. It does not independently collect per-client
  consent or provide a live user-facing grant-revocation flow. Do not treat the
  existence of the authorization checks as evidence that those controls are wired up.
- **Decoupled Mod Tool Extensions**: Automatically exposes optional tools registered by other mods in `Simoder`'s `HostToolRegistry` (e.g. `simoder.ui_inspector.*`) without hard dependencies.

## Built-in MCP Tools

See the [tool inventory](docs/tool-inventory.md) for live backend dependencies,
known gaps and the limited game evidence; listing a tool does not imply it is
fully qualified.

| Category | Tools |
| --- | --- |
| **Session & Lifecycle** | `simcity_get_startup_state`, `simcity_start_session`, `simcity_enter_game`, `simcity_confirm_stage`, `simcity_get_native_session`, `simcity_close_game`, `simcity_skip_intro`, `simcity_wait_for_stage`, `simcity_get_diagnostics` |
| **Window & Input** | `simcity_capture_window`, `simcity_click`, `simcity_drag`, `simcity_send_key`, `simcity_inspect_ui_tree`, `simcity_query_ui_dom` |
| **Regions, Cities & World** | `simcity_get_region_templates`, `simcity_get_regions`, `simcity_create_sandbox_region`, `simcity_get_region_details`, `simcity_claim_city`, `simcity_load_city`, `simcity_get_build_tools`, `simcity_assign_zone`, `simcity_build_road`, `simcity_place_building`, `simcity_get_world_units`, `simcity_get_world_unit`, `simcity_move_camera`, `simcity_select_tool` |
| **Mods & Scripts** | `simoder_get_runtime_state`, `simoder_set_mod_enabled`, `simoder_get_logs`, `simoder_get_ui_state` |
| **Diagnostics & OpenSCP** | `simoder_get_capabilities`, `simoder_get_service_info`, `simoder_get_game_modules`, `simoder_read_game_memory`, `simoder_eval_ui_bridge`, `simoder_inspect_sldelta`, `simoder_export_game_code`, `simoder_unlock_debug_tools`, `simoder_get_bridge_telemetry` |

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

## Build & Verification

```powershell
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy --workspace --all-targets --target i686-pc-windows-msvc -- -D warnings
cargo test --workspace
cargo test --workspace --target i686-pc-windows-msvc
cargo build --release --target i686-pc-windows-msvc -p simoder-mcp
```

See [rust/DECISIONS.md](rust/DECISIONS.md), [rust/MAP.md](rust/MAP.md), [docs/native-session.md](docs/native-session.md), and [docs/ai/definition-of-done.md](docs/ai/definition-of-done.md).
