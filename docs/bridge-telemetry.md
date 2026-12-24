# EAWebKit bridge telemetry

`simoder_get_bridge_telemetry` reads the version 1 capture maintained by the
active Simoder-Base UI through the named operation in Simoder semantic table v6.
It requires a compatible Base UI in the current view. An older Base or a missing
UI evaluator returns an error; no synthetic values are substituted. The
`bridgeTelemetryTransportConfigured` capability reports the connection to the named host callback,
not whether the active view has installed the capture hooks.

The returned `scope` is `eawebkit-javascript-wrappers`. Hook flags report which
JavaScript bindings could be wrapped in the current view. Calls made through
other bindings or directly in native code are outside this scope. The capture
uses the native observer's 14 channel names for requests, their synchronous
returns, commands, reverse events, and console occurrences. A channel can have
no observations even when its counter exists. Calls made by the Base UI's own
phase probe are excluded. Nested calls through two wrapped bindings are counted
once at the outer boundary.

The buffer keeps at most 512 records for the current page. `captureQuality`
reports observations, retained records, evictions, incomplete synchronous
requests and per-channel counters. A new page starts a new capture. Records
are evicted from the most represented channel so frequent events do not
immediately displace less frequent observations. Records contain a sanitized
operation head, correlation sequence, timestamp and return
status; arguments, console text and response payloads are not included. A
`returned` result means the call returned without throwing, not that the game
accepted the operation. Querying the snapshot does not clear it.

The optional clock is populated only from observed `periodTimes/0` and
`gamespeed` responses. Stale or contradictory values are returned as `null`.
The snapshot contains no inferred simulation state when those responses have
not been observed.

Tests exercise the generated Base bundle, filtering and stale clock handling in
the router, and the MCP host's forwarding contract. Runtime behavior and hook
coverage still need verification against the installed versions in SimCity.
On 2026-12-04 a retail x86 session returned actual `scrui` commands and reverse
events in the launcher and a loaded Sandbox city. In that session the `Client`
query and command hook flags remained false, and clock values were unavailable.
This establishes partial wrapper coverage only; query capture and native bridge
coverage have not been demonstrated.
