/** @summary Verify EAWebKit router telemetry filtering, freshness, and unavailable-host behavior. */
import assert from "node:assert/strict";
import fs from "node:fs";
import vm from "node:vm";

const source = fs.readFileSync(new URL("../crates/simoder-mcp/src/host/session_router.js", import.meta.url), "utf8");
const now = Date.now();
const capture = {
    version: 1,
    hooks: { query: true, command: false },
    counts: { query: { observed: 1, retained: 1, dropped: 0 }, result: { observed: 1, retained: 1, dropped: 0 } },
    pendingQueries: 0,
    records: [{ channel: "query", operation: "RegionID" }, { channel: "result", operation: "RegionID" }],
    clock: { gameClockSeconds: 30, clockObservedAt: now, previousClockSeconds: 20,
        previousClockObservedAt: now - 1000, paused: true, speedObservedAt: now },
};
const window = { Client: {}, simcity: {}, __simoderUiHost: { bridgeCapture: capture } };
const invoke = vm.runInNewContext(source, { window });
/** @summary Invoke one serialized session-router operation. */
function call(channel) { return JSON.parse(invoke(JSON.stringify({ op: "bridge-telemetry", channel }))); }
const filtered = call("query");
assert.equal(filtered.ok, true);
assert.equal(filtered.result.records.length, 1);
assert.equal(filtered.result.records[0].channel, "query");
assert.equal(filtered.result.captureQuality.observed, 2);
assert.equal(filtered.result.bridgeTime.advancing, true);
assert.equal(filtered.result.bridgeTime.paused, null);
assert.equal(call("not-a-channel").ok, false);
capture.clock.clockObservedAt = now - 10000;
assert.equal(call(null).result.bridgeTime.gameClockSeconds, null);
window.__simoderUiHost = {};
assert.equal(call(null).ok, false);
console.log("bridge-telemetry-router: passed");
