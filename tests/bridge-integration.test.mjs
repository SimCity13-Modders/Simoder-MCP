/** @summary Verify the actual generated Base hooks and MCP router together without a game session. */
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import vm from "node:vm";

const baseDir = process.env.SIMODER_BASE_DIR;
test("Base bridge observations reach MCP with consistent channels and privacy", { skip: !baseDir }, () => {
    const bundle = fs.readFileSync(path.join(baseDir, "ui/applicator.js"), "utf8");
    const router = fs.readFileSync(new URL("../crates/simoder-mcp/src/host/session_router.js", import.meta.url), "utf8");
    const host = { consoleLogs: [] };
    const window = {
        Client: { RequestGameData(query) { if (query === "fail") throw new Error("engine failed"); return '{"json":42}'; } },
        simcity: {},
        __simoderUiHost: host,
    };
    const context = vm.createContext({ window });
    const load = vm.runInContext(bundle.replace(
        'var __entry = __require("./__root__", "./index");\n  return __entry.default(packetText);',
        'return __require("./__root__", packetText);',
    ), context);
    load("./bridge-telemetry").installTelemetryHooks(host);
    assert.equal(window.Client.RequestGameData("RegionTemplates/private-name"), '{"json":42}');
    assert.throws(() => window.Client.RequestGameData("fail"), /engine failed/);
    const invoke = vm.runInContext(router, context);
    const response = JSON.parse(invoke(JSON.stringify({ op: "bridge-telemetry", channel: "template" })));
    assert.equal(response.ok, true);
    assert.equal(response.result.scope, "eawebkit-javascript-wrappers");
    assert.equal(response.result.records.length, 1);
    assert.equal(response.result.records[0].operation, "RegionTemplates");
    assert.equal(response.result.captureQuality.incompleteRequests, 0);
    assert.equal(response.result.captureQuality.channels.templateResult.observed, 1);
    assert.equal(JSON.stringify(response).includes("private-name"), false);
});
