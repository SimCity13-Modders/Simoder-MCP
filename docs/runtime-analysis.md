# Game-owned memory analysis and REA

The native MCP module (`simoder_mcp.dll`) runs inside the SimCity process and is loaded through
Simoder's `ABI v2` native-module host boundary. Its analysis tools execute in that same process:
the module reads its own process memory and publishes PE analysis artifacts below the game's
`simoder/logs` directory. There is no separate service, broker, child executable or elevated
helper. An MCP client talks only to the in-process loopback Streamable HTTP endpoint
(`http://127.0.0.1:47391/mcp`, or the Codex bridge's `/mcp/background-v1` route) using the bearer
token issued in `<game root>/simoder/mcp_token.txt`.

SimCity can run elevated after EA's UAC prompt. Because the module is loaded by the game it
inherits the game's token, so an external MCP client never needs to open or read the elevated
process itself and does not need administrator rights. The loopback listener binds `127.0.0.1` by
default and refuses a non-loopback address; every request requires the bearer token and an
admitted, consented session, and the analysis tools are read-only.

## Available tools

| Tool | Result |
| --- | --- |
| `simoder_get_game_modules` | Loaded module names, paths, virtual base addresses and image sizes. |
| `simoder_read_game_memory` | A complete bounded read, hex bytes, SHA256, owning PID and observation time. The default ceiling is 1 MiB (`1,048,576` bytes); `SIMODER_MCP_MAX_MEMORY_READ_BYTES` may raise it to at most 16 MiB. |
| `simoder_export_game_code` | PE analysis artifact, separate provenance file, disk/artifact digests and executable-section mappings. |

The export verifies that its executable is the game executable under the detected game root and
that the enumerated module matches that executable. It checks mapped headers against disk and
reads executable sections twice. It does not accept another PID, arbitrary output paths or memory
writes. `gameCodeExportConfigured` in `simoder_get_capabilities` only reports that the Windows
backend has an owning PID and a game root; it does not assert that the identity, directories, or
capture will pass the checks performed on invocation. The tools do not require a foreground game
window. Unreadable or partial ranges and process exit are errors, not successful reads padded with
zeroes.

Use `simoder_get_capabilities` and module discovery first. Addresses supplied to the memory reader
are hexadecimal virtual addresses, such as `0x400000`, not file offsets. For a static location,
derive its RVA from the source image base and add the observed loaded module base. Do not assume
ASLR preserves absolute addresses. Runtime data may change between reads; a byte observation is
not an atomic simulation snapshot or gameplay acceptance.

## Import code into REA

1. Call `simoder_export_game_code`.
2. Verify `artifactSha256` against the returned `artifactPath`; retain the `provenancePath`,
   source digest, PID, loaded base and section mappings.
3. Open that artifact as a separate native PE target with REA `open_binary`, or use
   `rea analyze <artifactPath> --provider ghidra --format json`.
4. Preserve REA Evidence IDs and its target digest. Compare them to the exported artifact, not to
   the original disk EXE's digest.
5. Convert REA locations through the exported module base and section mapping before querying live
   bytes. Revalidate the owning game after a restart.

The artifact retains the original on-disk PE layout and replaces executable sections with two
matching observations of live code. Its image base is the observed loaded base. Non-code sections
retain disk bytes; writable runtime data and heap are not exported. Existing game/mod hooks are
included. Imports, calling conventions and object lifetimes remain unverified. This is an analysis
artifact, not a repaired runnable EXE or a complete process dump.

Artifact publication uses the fixed Simoder log directory, rejects linked paths, preserves existing
evidence and gives each provenance record its own name. Code reads and artifact creation do not
mutate the game. Scope interoperability to the tested REA/Ghidra import and explicit
address/provenance workflow; do not claim equivalence to every REA runtime provider.

Each successful capture creates a new `.exe` and `.json` pair in `simoder/logs`. The JSON is
written after the artifact and identifies the original disk SHA-256, artifact SHA-256, PID, module
base, image size and file/RVA section mappings. An incomplete or changing read fails without
reporting success. This is a pair of complete observations rather than an atomic snapshot of all
process memory.

## Verification

`cargo test` covers PE layout construction, two-pass executable-section capture, invalid section
ranges, header identity checks, path containment with reparse rejection, and publication rollback
with fixtures. On the 32-bit test target, an integration test exercises actual process capture and
provenance publication in a disposable installation. Choose resource controls for the analysis host
separately (for example `REA_GHIDRA_STARTUP_TIMEOUT_MS` and `GHIDRA_HEADLESS_MAXMEM`); those
settings configure the analysis host, not the game's services. Environment-specific acceptance
details such as exact PIDs, digests and REA Evidence identifiers are retained as non-committed
investigation evidence rather than in maintained guides.
