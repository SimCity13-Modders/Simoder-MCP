/** @summary Verify builder snapshots reject malformed unit listings and carry city identity. */
import assert from "node:assert/strict";
import fs from "node:fs";
import vm from "node:vm";

const source = fs.readFileSync(new URL("../crates/simoder-mcp/src/host/session_router.js", import.meta.url), "utf8");
let units = { "1,2": {}, "3,4": {} };
const values = { isLoadingFinalized: true, activeBoxId: 12, ActiveCityUID: 34, RegionID: 56 };
const window = { Client: { RequestGameData(query) {
    if (query === "units") return units;
    if (Object.hasOwn(values, query)) return values[query];
    if (query.startsWith("tools/")) return [];
    throw new Error("unknown query");
} }, simcity: {} };
const run = vm.runInNewContext(source, { window });
/** @summary Invoke one serialized session-router operation. */
function call(op) { return JSON.parse(run(JSON.stringify({ op }))); }
assert.equal(call("observe").result.offlineMode, null);
window.simcity.gGlobalUIHandler = { mOfflineMode: 1 };
assert.equal(call("observe").result.offlineMode, true);
window.simcity.cLauncher3D = { mOfflineMode: 0 };
assert.equal(call("observe").result.offlineMode, null);
window.simcity.cLauncher3D.mOfflineMode = 1;
assert.equal(call("observe").result.offlineMode, true);
window.simcity.gGlobalUIHandler.mOfflineMode = "1";
assert.equal(call("observe").result.offlineMode, null);
window.simcity.gGlobalUIHandler.mOfflineMode = 0;
window.simcity.cLauncher3D.mOfflineMode = 0;
assert.equal(call("observe").result.offlineMode, false);
const snapshot = call("unit-snapshot");
assert.equal(snapshot.ok, true);
assert.equal(snapshot.result.total, 2);
assert.equal(snapshot.result.regionId, "56");
assert.equal(snapshot.result.cityId, "12");
assert.equal(snapshot.result.cityUid, "34");
const zones = call("zone-lots");
assert.equal(zones.ok, true);
assert.equal(zones.result.cityUid, "34");
units = [];
assert.equal(call("unit-snapshot").ok, false);
units = "invalid";
assert.equal(call("unit-snapshot").ok, false);
units = { "1,2": {}, unexpected: {} };
assert.equal(call("unit-snapshot").ok, false);
units = { "-1,4294967295": null, "1,2": null };
assert.deepEqual(call("unit-snapshot").result.unitRefs, ["1,2"]);
units = { "-1,4294967295": {}, "1,2": null };
assert.equal(call("unit-snapshot").ok, false);
console.log("builder-snapshot-router: passed");
