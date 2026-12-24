# Cold start (DevTools-side)

Cold start is a developer program outside the game install:
`crates/simoder-autonomy` builds `simoder-cold-start.exe`. It is invoked on demand
by a developer or operator. It is not the in-game MCP DLL, and the Codex bridge never calls it:
the bridge only forwards JSON-RPC to a running endpoint
([regression test](../crates/simoder-autonomy/tests/bridge_launch_guard.rs)).

## What it does

1. Samples the foreground window, cursor position and last session input tick.
2. Probes the **authenticated** loopback MCP endpoint
   (`http://127.0.0.1:47391/mcp/background-v1`) with the bearer token from
   `<game root>/simoder/mcp_token.txt`. A `tools/list` answer proves that the native
   MCP module was admitted and authenticated, not merely that a process exists.
3. If the game is not running, asks the shell to open the official EA superlink
   (`origin2://game/launch/?offerIds=...`). No watcher, no injected DLL, no
   elevation, no desktop capture.
4. Repeats the authenticated probe until the timeout, sampling the foreground
   window after every attempt.
5. Samples the foreground window and cursor again and writes a machine-readable
   report.

## Invocation

```powershell
cargo run -p simoder-autonomy --bin simoder-cold-start -- --json `
  --game-root <SimCity Install> --report target/qa/cold-start-report.json
```

| Argument | Default | Meaning |
| --- | --- | --- |
| `--timeout-seconds N` | `180` | Wait budget after the launch request. |
| `--game-root PATH` | `SIMODER_GAME_ROOT`, else the running `SimCity.exe` install directory | Install root; the token file, mod DLL and `simoder/` state live below it. Required when the game is not running and the environment variable is unset; there is no compiled-in machine path. |
| `--token-file PATH` | `<game root>/simoder/mcp_token.txt` | Bearer token issued by the in-game module. |
| `--url URL` | `SIMODER_MCP_URL` or `http://127.0.0.1:47391/mcp/background-v1` | Loopback endpoint; a non-loopback URL is refused. |
| `--launch-uri URI` | the EA superlink | Superlink requested when the game is not running. |
| `--observe-only` | off | Never request a launch; only measure the running installation. |
| `--json` | off | Print the complete report to stdout. |
| `--report PATH` | none | Persist the complete report atomically. |

Exit codes: `0` ready and activation qualified, `2` blocked, `3` endpoint ready but
activation unqualified, `4` QA flow failure, `1` usage or report failure.

## One-command QA flow

After the endpoint is ready, `simoder-cold-start` can run the repetitive live QA loop in the
same invocation: enter the game, create a fresh Sandbox region (or load an existing one), claim
a city, wait for `inCity`, wait for `simoder_get_ui_state` to report an `ingame*` UI phase (the loading
screen and title menu can remain visible after `inCity`), settle and capture a PNG through
`simcity_capture_window`. A capture is refused with exit code `4` when the UI never reaches the
in-game HUD, so a loading/menu frame is never reported as a city capture.
Every step uses the same authenticated MCP `tools/call` transport; no desktop capture or input is
involved. `--capture` without `--fresh-region`/`--load-region` captures the active city directly
without returning to the menu. Region flows enter/return to the main menu first, so starting from a
closed game (one launch) is the clean path. The result is appended as `qaFlow` when `--json` is
combined with a flow flag, or can be written with `--flow-report PATH`; a capture records the
renderer `captureId` beside the PNG path and byte count.

The transport retries only transient connect/read failures of read-only or idempotent calls, and
only while `--flow-timeout-seconds` has budget left. Region creation, claim and city load are sent
once; after a request may have reached the game they are never replayed automatically.

Reusing an existing region after a DLL/content rebuild is **not supported yet**. The saved city
state is authoritative: removing `state_file_*.egb` makes the game fail the load with result code
`102` (`unattributed`, no readable save state), and no host path re-synthesizes a missing state on
an existing region. Iterate by creating a fresh region until a host-side "reset and re-synthesize"
primitive exists; `--load-region` only works when the region's saved state is still present.

| Argument | Meaning |
| --- | --- |
| `--fresh-region TEMPLATE` | Create a new Sandbox region from a template key (e.g. `3087715378`, `2683505207`, `2773093150`) or a template name/key substring (`confluence-s4`, `superflat`). |
| `--region-name NAME` | Explicit new-region name; generated as `QA <template> <suffix>` when omitted. |
| `--load-region ID` | Skip region creation and load a city from existing region `ID`. |
| `--claim-uid UID` | City uid to claim/load; the first box is used when omitted. |
| `--capture PATH` | Capture the active city to this PNG path; the report records `captureId`. With no region flags, captures the current in-city UI directly. |
| `--settle-seconds N` | Render settle after the in-game UI phase before a capture (default `20`, max `120`; the loading screen can outlast both `loadingFinalized` and `inCity`). Only used when `--capture` is set. |
| `--flow-timeout-seconds N` | Overall flow budget (default `180`). |
| `--flow-report PATH` | Persist the `qaFlow` JSON report atomically. |

Examples (reports and captures are written to any writable path outside version control; `target/`
is ignored build output):

```powershell
# Fresh Confluence region, claim city 1030, load it and capture one PNG:
simoder-cold-start --game-root <SimCity Install> --fresh-region confluence-s4 --claim-uid 1030 `
  --capture target/qa/fresh-city1030.png --json --report target/qa/cold-start.json

# Reload an existing region whose saved state is still present:
simoder-cold-start --game-root <SimCity Install> --load-region 103 --claim-uid 1030 `
  --capture target/qa/r103-city1030.png --flow-report target/qa/flow.json

# Capture the already-active city (no menu transition, no region changes):
simoder-cold-start --game-root <SimCity Install> --capture target/qa/active.png --flow-report target/qa/flow.json
```

## Activation measurement

`activation.foregroundBefore` and `activation.foregroundAfter` record the window
handle, owning process and title. `activation.focusEvents` records every foreground
transition observed while waiting, and `activation.cursorBefore/After` records the
cursor. `activation.qualified` is true only when no foreground window changed
during the attempt.

When the launch request is what brings EA App or SimCity to the foreground,
`outcome` is `unqualified` with `activation.unqualifiedReason` naming the
activation. That is captured as an explicit acceptance item; it is never reported
as a background success. A launch that leaves the foreground window untouched stays
`ready`.

## Blocked reasons

| Reason | Observable evidence |
| --- | --- |
| `launch-failed` | `ShellExecuteW` rejected the superlink (code and Win32 error in the detail). |
| `ea-app-sign-in-or-update-required` | An EA launcher process is running but `SimCity.exe` did not start. |
| `game-not-running` | No game process and no launcher process after the timeout. |
| `mcp-mod-not-installed` | The game runs but `mods/simoder.devtools/simoder_mcp.dll` is absent. |
| `login-required` | A game/launcher/foreground window title names a sign-in gate. |
| `update-required` | A title names an update/download gate. |
| `consent-required` | A title names a consent/terms/trust gate. |
| `mcp-token-not-issued` | The game runs but `<game root>/simoder/mcp_token.txt` was never issued; native trust approval or admission is still pending. |
| `authentication-refused` | The endpoint answered `401`/`403` for the bearer token. |
| `mcp-endpoint-rejected` | The endpoint answered without a usable catalog. |
| `mcp-endpoint-not-ready` | No authenticated answer before the timeout. |
| `invalid-endpoint` | The endpoint URL is remote, non-HTTP or malformed; the game was not touched. |

## Acceptance status

The launch path, readiness probe, blocked classification and activation
measurement have automated coverage
([tests](../crates/simoder-autonomy/tests/cold_start_tests.rs)). The *installed*
run is an operator-run item: whether EA App/SimCity activation is unavoidable is
decided from the report's `activation` block and `outcome: unqualified`, not
assumed here.
