# Simoder-DevTools-MCP Rust Definition of Done (DoD)

Extends the workspace Simoder audit Definition of Done for the target **Rust** stack of `Simoder-DevTools-MCP`.

---

## Rust Target `MUST` Checklist (Blocking)

1. **Protocol, IPC & Authorization Safety**
   - Enforce Rust `edition = "2024"` and `#![forbid(unsafe_code)]` for MCP server and JSON-RPC transport code (if any Win32 named-pipe/process FFI wrapper is required, isolate it behind a minimal safe boundary with `// SAFETY:` invariants).
   - Validate all sibling paths, executable identities, session tokens/leases, and IPC payloads strictly; never weaken verification to accept patched/untrusted executables or leak secrets/tokens in diagnostics.
   - Zero `.unwrap()` / `.expect()` on IPC messages, JSON payloads, filesystem I/O, or CLI inputs in non-test code.

2. **Crate-First & Minimal Dependency Surface**
   - Use established crates (`serde`, `serde_json`, official/audited MCP/transport/IPC crates, `thiserror`, `parking_lot`, `relative-path`, `anstyle`) instead of hand-rolled JSON-RPC framers, HTTP/pipe parsers, or path canonicalizers.
   - Keep protocol adapters thin and DRY: shared error/response mapping, no duplicated handlers or per-command boilerplate.

3. **Ownership Boundary & YAGNI**
   - Preserve exact DevTools/MCP sibling contracts without embedding native DLL injection (`Simoder`), author SDK code (`Simoder-SDK`), or game mod hooks inside `Simoder-DevTools-MCP`.
   - The MCP server owns transport, authentication/grants, tool cataloging and error mapping. Named game operations and low-level host primitives belong in Simoder; do not duplicate those operations or general mod APIs here. Use the lower-layer contract and report a missing capability to the Orchestrator.
   - Implement only approved MCP tools/resources and session capabilities (no speculative transports, unused config switches, or premature multi-layer frameworks).
   - Keep module layout clean and cohesive: no master files/functions mixing unrelated responsibilities; avoid both > ~600-line monoliths and unnecessary micro-files < ~150 lines. Every function has idiomatic Rustdoc with purpose and relevant parameters/returns/errors.

4. **Rustdoc & Verification Gate**
   - Document Rust items with idiomatic Rustdoc (`//!`/`///`), zero `TODO`/`FIXME` placeholders.
   - Verify with offline builds/tests (`cargo test`, `cargo clippy --all-targets` if available, `cargo doc --no-deps`) plus contract/integration tests covering invalid IPC/auth rejection and measurable performance evidence for hot paths.

---

## `SHOULD`, Findings & Stop-Line

- Readability or micro-refactor notes are `SHOULD` findings. Each must be fixed, deferred with rationale/owner/re-evaluation trigger accepted by the auditor and Orchestrator, or rejected with evidence by the auditor; none is silently ignored.
- An independent nonauthor audit is required before acceptance. The implementer may rebut findings with evidence; the auditor decides validity/class and re-audits substantive fixes.
- Once all `MUST` findings are fixed or explicitly excepted by the Product Owner and every `SHOULD` has a disposition, stop rather than over-engineering working code.
