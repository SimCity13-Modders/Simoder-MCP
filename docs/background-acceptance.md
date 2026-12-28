# Background acceptance

The background-acceptance harness proves, for the MCP side, that automation does
not change the foreground window, the cursor or the input stream. It uses a
**separate observer process** so in-process success reporting cannot hide an
activation, a cursor move or injected input.

## Pieces

| Piece | Role |
| --- | --- |
| `simoder-background-observer` (`crates/simoder-autonomy`) | Independent process. Installs process-wide low-level mouse/keyboard hooks, samples the foreground window, cursor and last input tick on a bounded interval, and writes a JSON report. |
| `tests/background_harness.rs` | Starts the observer, waits for its ready handshake, drives `simcity_enter_game`, `simcity_load_city` and `simcity_capture_window` against the synthetic host bridge, stops the observer and checks the independent report. |
| `tests/capture_window_acceptance.rs` (MCP crate) | Obscured window returns a fresh frame; minimized window forwards an explicitly stale last frame (`fresh:false`, `stale:true`) or returns the structured `no_frame` error when none is available. |
| `tests/no_os_input_paths.rs` | Static guard: neither crate declares an input-injection, activation or desktop-capture API. |
| `tests/bridge_launch_guard.rs` | Deterministic regression: the Codex bridge never launches a URI or a process. It always scans the checked-in snapshot and also scans the live script when `SIMODER_MCP_BRIDGE` or the workspace configuration checkout provides it. |

## Run

```powershell
cargo test -p simoder-autonomy --offline --test background_harness -- --nocapture
```

The harness writes a combined machine-readable report to the repository-ignored
`target/background-acceptance/` directory by default (never committed) and prints
its path. It is bounded: five attempts maximum, each with a bounded observer
window, and a run fails closed when the desktop is too busy to yield an
uncontaminated window.

## Evidence location

The report directory resolves in this order (relative values resolve against the
repository root; empty or whitespace-only values are treated as unset):

1. `SIMODER_BACKGROUND_ACCEPTANCE_DIR` — exact directory for
   `mcp-background-report.json`.
2. `SIMODER_EVIDENCE_DIR` — evidence root; the report goes in its
   `background-acceptance/` subdirectory.
3. Default: `<repository>/target/background-acceptance/` (git-ignored through
   the existing `/target/` rule).

```powershell
$env:SIMODER_BACKGROUND_ACCEPTANCE_DIR = 'C:\evidence\background-acceptance'
cargo test -p simoder-autonomy --offline --test background_harness -- --nocapture
```

The default is not the workspace ignored evidence directory because the workspace root carries an
inherited `Everyone: DENY DeleteSubdirectoriesAndFiles` ACE (plus per-user repairs) that the
repository-local ignored evidence directory inherits. Under a restricted/sandbox token or when an
existing report must be replaced or removed, writes and directory cleanup there can fail with an
access-denied error even though the report itself may be creatable once. The harness therefore
targets the ignored, Cargo-owned `target/` area and accepts an explicit override for evidence
collections that already live elsewhere.

**User action needed only to keep reports in the workspace ignored evidence directory:** grant the
current user direct Full control on that local evidence directory (or remove the inherited deny ACE
at the workspace root from an owner/elevated PowerShell, for example with the workspace ACL
repair). Do not run ACL changes from an agent; otherwise leave the default and pass
`SIMODER_BACKGROUND_ACCEPTANCE_DIR` when an external evidence root is required. Existing reports
written under the local evidence directory are ignored evidence and were not moved.

## Report fields

The combined report contains:

- `observer`: the independent observer report — `baseline` and `finalSnapshot`
  (foreground window, cursor, last input tick), periodic `samples`, every recorded
  `inputEvents` entry with its `injected` flag, `foregroundChanged`, `cursorMoved`,
  `injectedInputEvents`, `userInputEvents`, `contaminated`, `qualified`, and the
  observer `observerProcessId`.
- `mcpOperations`: the `simcity_enter_game`, `simcity_load_city` and
  `simcity_capture_window` results observed by the harness.
- `captureState`: `obscured: frame`, `minimized: no_frame` (or the explicit stale-frame state
  when a qualifying last frame exists), `obscuredAfterMinimized: frame`.
- `qualified`: the measured window was uncontaminated and unchanged.

The observer session itself is also persisted by the binary
(`--report PATH`, with `--ready PATH` and `--stop PATH` for the handshake) when run
standalone:

```powershell
cargo run -p simoder-autonomy --bin simoder-background-observer -- `
  --report target/qa/observer-report.json --duration-ms 2000
```

## What it proves and what it does not

Proven on the MCP side: the MCP server's `enter_game`, `load_city` and
`capture_window` dispatch paths take no activation, cursor movement or injected
input path, and the capture contract returns a fresh frame for an obscured window and
either an explicitly stale last frame or `no_frame` for a minimized window. The broader per-tool
focus/minimized audit is in [focus and minimized](focus-and-minimized.md).

Not proven here: the installed game. The synthetic host owns the window state and
the synthetic capture, so the *real* obscured/minimized acceptance, the real
renderer frame and the real EA launch activation remain operator-run acceptance
items on the installed x86 build. The observer reports what it measured; it does not
claim more.
