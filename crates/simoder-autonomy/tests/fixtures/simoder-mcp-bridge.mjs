import fs from "node:fs";
import http from "node:http";
import readline from "node:readline";

const TARGET_URL = new URL(process.env.SIMODER_MCP_URL || "http://127.0.0.1:47391/mcp");
// Older native builds refuse this path before processing the request body.
const configuredPath = TARGET_URL.pathname.replace(/\/+$/, "");
if (!configuredPath.endsWith("/background-v1")) {
  TARGET_URL.pathname = `${configuredPath}/background-v1`;
}
const TOKEN_FILE = process.env.SIMODER_MCP_TOKEN_FILE || "<game-root>/simoder/mcp_token.txt";
const READ_ONLY_METHODS = new Set([
  "initialize",
  "ping",
  "tools/list",
  "resources/list",
  "resources/templates/list",
  "prompts/list",
]);
/** Native tools whose invocation has no side effects. */
const READ_ONLY_TOOLS = new Set(["simcity_get_startup_state"]);
let advertisedTools = null;

function catalogIdentity(tools) {
  return JSON.stringify(tools);
}

function observeCatalog(tools) {
  const identity = catalogIdentity(tools);
  if (advertisedTools !== null && advertisedTools !== identity) {
    process.stdout.write(JSON.stringify({
      jsonrpc: "2.0",
      method: "notifications/tools/list_changed",
    }) + "\n");
  }
  advertisedTools = identity;
}

function readBearerToken() {
  try {
    const raw = fs.readFileSync(TOKEN_FILE, "utf8");
    const trimmed = raw.trim();
    return trimmed.length > 0 ? trimmed : null;
  } catch {
    return null;
  }
}

function sendJsonRpcResult(id, result) {
  if (id === undefined || id === null) {
    return;
  }
  process.stdout.write(
    `${JSON.stringify({ jsonrpc: "2.0", id, result })}\n`
  );
}

function sendJsonRpcError(id, code, message) {
  if (id === undefined || id === null) {
    return;
  }
  const payload = JSON.stringify({
    jsonrpc: "2.0",
    id,
    error: { code, message },
  });
  process.stdout.write(`${payload}\n`);
}

/**
 * The native MCP endpoint resets connections when two requests overlap, so every POST runs through
 * one serialized chain. A catalog probe never queues behind a long tool call: it is skipped while a
 * request is already in flight, and the next tick retries.
 */
let requestChain = Promise.resolve();
let pendingRequests = 0;

function withRequestSlot(task) {
  pendingRequests += 1;
  const run = requestChain.then(task, task);
  requestChain = run.then(
    () => undefined,
    () => undefined
  );
  return run.finally(() => {
    pendingRequests -= 1;
  });
}

/** POST one JSON-RPC frame (callers serialize through [`withRequestSlot`]). */
function postJsonRpcHttp(bodyText, timeoutMs = 60000) {
  return new Promise((resolve, reject) => {
    const bodyBuf = Buffer.from(bodyText, "utf8");
    const token = readBearerToken();
    const headers = {
      Host: TARGET_URL.host,
      "Content-Type": "application/json",
      "Content-Length": String(bodyBuf.length),
      Connection: "close",
    };
    if (token) {
      headers.Authorization = `Bearer ${token}`;
    }

    const req = http.request(
      {
        hostname: TARGET_URL.hostname,
        port: Number(TARGET_URL.port || 80),
        path: `${TARGET_URL.pathname}${TARGET_URL.search}`,
        method: "POST",
        headers,
      },
      (res) => {
        const chunks = [];
        res.on("data", (c) => chunks.push(c));
        res.on("error", reject);
        res.on("aborted", () => {
          const error = new Error("HTTP response was aborted");
          error.code = "ECONNRESET";
          reject(error);
        });
        res.on("end", () => {
          resolve({
            statusCode: res.statusCode || 500,
            raw: Buffer.concat(chunks).toString("utf8").trim(),
          });
        });
      }
    );

    req.setTimeout(timeoutMs, () => {
      const error = new Error("HTTP request timed out");
      error.code = "ETIMEDOUT";
      req.destroy(error);
    });
    req.on("error", (err) => reject(err));
    req.write(bodyBuf);
    req.end();
  });
}

function isReadOnlyFrame(text) {
  try {
    const msg = JSON.parse(text);
    if (READ_ONLY_METHODS.has(msg?.method)) {
      return true;
    }
    if (msg?.method === "tools/call") {
      return READ_ONLY_TOOLS.has(msg?.params?.name);
    }
    return false;
  } catch {
    return false;
  }
}

/**
 * Send one frame with a single serialized attempt. Read-only frames are retried on a reset or
 * timeout; mutating frames surface the error so the client can inspect the resulting state.
 * The native tools wait up to 300 s (city load, stage waits), so the transport must allow it.
 */
async function sendFrame(text, { attempts, timeoutMs = 360000 }) {
  let lastError;
  for (let attempt = 1; attempt <= attempts; attempt++) {
    try {
      return await withRequestSlot(() => postJsonRpcHttp(text, timeoutMs));
    } catch (error) {
      lastError = error;
      if (error?.code === "ECONNREFUSED") {
        throw error;
      }
      if (attempt >= attempts) {
        break;
      }
      await sleep(150 * attempt);
    }
  }
  throw lastError;
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function pollToolCatalog() {
  if (advertisedTools === null || pendingRequests > 0) return;
  try {
    const frame = JSON.stringify({ jsonrpc: "2.0", id: "catalog-probe", method: "tools/list", params: {} });
    const response = await sendFrame(frame, { attempts: 1, timeoutMs: 20000 });
    if (response.statusCode < 200 || response.statusCode >= 300) {
      if (rejectsBackgroundPath(response)) observeCatalog([]);
      return;
    }
    const parsed = JSON.parse(response.raw);
    if (Array.isArray(parsed?.result?.tools)) observeCatalog(parsed.result.tools);
  } catch (error) {
    if (error?.code === "ECONNREFUSED") {
      observeCatalog([]);
    }
  }
}

setInterval(pollToolCatalog, 2000).unref();

/** @summary Identify a native endpoint that lacks the background transport route. */
function rejectsBackgroundPath(response) {
  return response.statusCode === 404 ||
    (response.statusCode === 400 && response.raw.trim() === "Unexpected HTTP body");
}

async function handleOfflineFallback(msg, reason = "The in-game Simoder MCP endpoint is offline.") {
  const id = Object.prototype.hasOwnProperty.call(msg, "id") ? msg.id : undefined;
  if (id === undefined) {
    return;
  }
  const method = msg.method || "";
  if (method === "initialize") {
    const requestedVersion = msg.params?.protocolVersion || "2025-11-25";
    sendJsonRpcResult(id, {
      protocolVersion: requestedVersion,
      capabilities: {
        logging: {},
        tools: { listChanged: true },
      },
      serverInfo: {
        name: "simoder-mcp-bridge",
        version: "0.4.0",
      },
      instructions: `${reason} Background launch is unavailable until a launch path is qualified.`,
    });
    return;
  }
  if (method === "ping") {
    sendJsonRpcResult(id, {});
    return;
  }
  if (method === "resources/list") {
    sendJsonRpcResult(id, { resources: [] });
    return;
  }
  if (method === "resources/templates/list") {
    sendJsonRpcResult(id, { resourceTemplates: [] });
    return;
  }
  if (method === "prompts/list") {
    sendJsonRpcResult(id, { prompts: [] });
    return;
  }
  if (method === "tools/list") {
    observeCatalog([]);
    sendJsonRpcResult(id, { tools: [] });
    return;
  }
  if (method === "tools/call") {
    sendJsonRpcError(id, -32000, `${reason} No game operation was dispatched.`);
    return;
  }
  sendJsonRpcError(id, -32000, `Simoder MCP HTTP unavailable while game is offline`);
}

async function forwardRequest(line) {
  let msg;
  try {
    msg = JSON.parse(line);
  } catch (err) {
    sendJsonRpcError(null, -32700, `Invalid JSON from stdio client: ${err.message}`);
    return;
  }

  const reqId = Object.prototype.hasOwnProperty.call(msg, "id") ? msg.id : undefined;
  const attempts = isReadOnlyFrame(line) ? 3 : 1;
  try {
    const res = await sendFrame(line, { attempts });
    if (reqId === undefined) {
      return;
    }
    if (rejectsBackgroundPath(res)) {
      await handleOfflineFallback(msg, "The native endpoint does not support the background transport route.");
      return;
    }
    if (res.statusCode >= 200 && res.statusCode < 300 && res.raw.length > 0) {
      if (msg.method === "tools/list") {
        const parsed = JSON.parse(res.raw);
        if (Array.isArray(parsed?.result?.tools)) observeCatalog(parsed.result.tools);
      }
      process.stdout.write(`${res.raw}\n`);
    } else if (res.raw.startsWith("{")) {
      process.stdout.write(`${res.raw}\n`);
    } else {
      sendJsonRpcError(
        reqId,
        -32000,
        `Simoder HTTP ${res.statusCode || 500}: ${res.raw || "unavailable (check game & native approval)"}`
      );
    }
  } catch (err) {
    if (err?.code === "ECONNREFUSED") {
      await handleOfflineFallback(msg);
    } else if (err?.code === "ECONNRESET" || err?.code === "ETIMEDOUT") {
      sendJsonRpcError(reqId, -32000, `Simoder MCP connection failed (${err.message}). The request may have been processed; inspect the resulting state before retrying.`);
    } else {
      sendJsonRpcError(reqId, -32000, `Simoder MCP HTTP unavailable (${err.message})`);
    }
  }
}

const rl = readline.createInterface({
  input: process.stdin,
  crlfDelay: Infinity,
});

rl.on("line", (line) => {
  const trimmed = line.trim();
  if (trimmed.length > 0) {
    void forwardRequest(trimmed);
  }
});
