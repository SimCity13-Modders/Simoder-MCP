# Autonomy test fixtures

`simoder-mcp-bridge.mjs` is a pinned snapshot of the Codex bridge owned by the agent
configuration repository's agent bundle. It lets
`bridge_launch_guard.rs` run deterministically in a standalone checkout where that repository is
absent.

- The snapshot matches the owning script except that the machine-specific default bearer-token
  path is replaced with the portable placeholder `<game-root>/simoder/mcp_token.txt`.
- Refresh the snapshot when the owning bridge changes; the guard scans the live script as well
  whenever `SIMODER_MCP_BRIDGE` is set or the sibling configuration checkout is present.
- The owning configuration repository remains responsible for guarding its published bridge.
