# Native game sessions

The optional game-owned Developer Tools mod exposes semantic session tools.
Production installation remains one x86 `d3d9.dll` beside `SimCity.exe`; the fixed
native router is embedded in that DLL and uses the game's existing JavaScript
engine. Node.js is not needed to run these session operations.

| Tool | Result |
| --- | --- |
| `simcity_get_native_session` | Updater/menu/loading/city state and current save identities |
| `simcity_enter_game` | Native updater completion command followed by menu readiness |
| `simcity_get_region_templates` | Actual template keys and active status |
| `simcity_get_regions` | Existing region identities and Sandbox metadata |
| `simcity_get_region_details` | Region boxes, claim state and city UIDs |
| `simcity_create_sandbox_region` | New region with verified native identity and Sandbox flag |
| `simcity_claim_city` | Exact unclaimed Sandbox box and verified resulting ownership |
| `simcity_load_city` | Finalized loading with matching box ID, city UID and region ID |

The current MCP server runs inside the game and cannot be called while the game
is closed. Start the game normally first. `simcity_start_session` resolves a
unique requested Sandbox city and confirms it when it is already active. A
different city is loaded only from a confirmed offline main menu (`phase ==
main_menu` and `offlineMode == true`); otherwise the call fails without
dispatching a load. Use native session observation to check the actual state. The
embedded router's ABI and game-thread availability are
negotiated through the loader; missing capabilities return an error.

The session observation includes `offlineMode` when the retail UI exposes a
consistent numeric `mOfflineMode` on its global handler or launcher. Missing,
invalid or conflicting flags yield `null`. This is a candidate mode signal used as
a precondition before a cross-city load is dispatched, not an authorization gate:
live SinglePlayer and Multiplayer behavior and transitions still need verification
on the installed build.

Read template keys rather than guessing them from names. Create a dedicated test
region, select an unclaimed box from its returned metadata, claim it with an
explicit name, then load the returned identities. Already claimed cities and
non-Sandbox regions cannot be overwritten by the claim tool.

Creation/claim/loading are mutations. A failure may retain a partial created
identity or an accepted load command; inspect regions and current session before
retrying. The tools do not retry mutations automatically. A client timeout
does not prove that the game rejected a command.

The offline game's native region creation carries its Sandbox/cheats flag.
Disaster state is a separate game option; online request parameters do not prove
its offline behavior. Save identities and loading readiness are authoritative
native observations, while earlier PROP resource snapshots remain historical.

Historical acceptance recorded on 2026-10-13 for an earlier implementation: the native updater transitioned
to the main menu, a new TwinCities Sandbox region was created, city 34 was claimed,
and loading completed with city ID 34, UID 1026 and region ID 6. The final menu and
load calls returned `completed: true` while the captured game window was not in
the foreground. An already-claimed city was explicitly rejected before mutation.
This historical result does not qualify the current native-mod implementation.
Native errors and partial save identities are exposed as MCP tool errors.

Build and isolated protocol tests alone do not establish installed-game acceptance.
Read `simoder_get_capabilities` for current owner-bound admission/thread readiness
and check each tool's actual completion result. Developer services still stop
with their owning game process.
