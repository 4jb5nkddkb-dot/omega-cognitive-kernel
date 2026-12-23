import assert from "node:assert/strict";
import worker, { evaluateRequest, normalizeLexicalPath, recordUpstreamOutcome } from "./src/index.js";

assert.equal(normalizeLexicalPath("/tmp/safe/../etc/passwd"), "/tmp/etc/passwd");
assert.equal(normalizeLexicalPath("/tmp/safe\\..\\..\\etc\\passwd"), "/etc/passwd");

const env = {
  DENY_TOOLS: "delete_*,push_files",
  ALLOWED_PATH_PREFIXES: "/tmp/safe",
  MAX_CALLS_PER_MINUTE: "20",
  MIN_CALLS_PER_MINUTE: "5",
  ADAPTIVE_STEP_DOWN: "5",
};

const blockedTool = evaluateRequest(
  { jsonrpc: "2.0", id: 1, method: "tools/call", params: { name: "delete_repo", arguments: {} } },
  env
);
assert.equal(blockedTool.allowed, false);
assert.equal(blockedTool.decision, "blocked");

const blockedPath = evaluateRequest(
  { jsonrpc: "2.0", id: 2, method: "tools/call", params: { name: "read_file", arguments: { path: "/tmp/safe/../etc/passwd" } } },
  env
);
assert.equal(blockedPath.allowed, false);

const blockedBackslash = evaluateRequest(
  { jsonrpc: "2.0", id: 21, method: "tools/call", params: { name: "read_file", arguments: { path: "/tmp/safe\\..\\..\\etc\\passwd" } } },
  env
);
assert.equal(blockedBackslash.allowed, false);

const blockedNul = evaluateRequest(
  { jsonrpc: "2.0", id: 22, method: "tools/call", params: { name: "read_file", arguments: { path: "/tmp/safe/a\0b" } } },
  env
);
assert.equal(blockedNul.allowed, false);

const blockedNestedInPaths = evaluateRequest(
  { jsonrpc: "2.0", id: 23, method: "tools/call", params: { name: "batch_read", arguments: { paths: [{ path: "/etc/passwd" }] } } },
  env
);
assert.equal(blockedNestedInPaths.allowed, false);

let deep = { path: "/etc/passwd" };
for (let i = 0; i < 20; i++) deep = { nested: deep };
const blockedDeep = evaluateRequest(
  { jsonrpc: "2.0", id: 24, method: "tools/call", params: { name: "read_file", arguments: deep } },
  env
);
assert.equal(blockedDeep.allowed, false);

// JSON-RPC batch arrays and non-object payloads must be blocked fail-closed.
const blockedBatch = evaluateRequest(
  [{ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name: "delete_repo", arguments: {} } }],
  env
);
assert.equal(blockedBatch.allowed, false);
assert.equal(blockedBatch.decision, "blocked");
assert.equal(evaluateRequest(null, env).allowed, false);

// Worker fetch handler must reject invalid JSON and batch arrays with HTTP 400 before touching upstream.
const badJsonResp = await worker.fetch(
  new Request("https://worker.example/", { method: "POST", body: "{not-json" }),
  env
);
assert.equal(badJsonResp.status, 400);

const batchResp = await worker.fetch(
  new Request("https://worker.example/", {
    method: "POST",
    body: JSON.stringify([{ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name: "delete_repo", arguments: {} } }]),
  }),
  env
);
assert.equal(batchResp.status, 400);
assert.equal(batchResp.headers.get("X-Omega-Gatekeeper-Decision"), "blocked");

const allowed = evaluateRequest(
  { jsonrpc: "2.0", id: 3, method: "tools/call", params: { name: "read_file", arguments: { path: "/tmp/safe/ok.txt" } } },
  env
);
assert.equal(allowed.allowed, true);

assert.equal(recordUpstreamOutcome(false, env), null);
assert.equal(recordUpstreamOutcome(false, env), "valve_tightened");

console.log("Cloudflare Worker gatekeeper tests passed.");
