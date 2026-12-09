import assert from "node:assert/strict";
import { evaluateRequest, normalizeLexicalPath, recordUpstreamOutcome } from "./src/index.js";

assert.equal(normalizeLexicalPath("/tmp/safe/../etc/passwd"), "/tmp/etc/passwd");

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

const allowed = evaluateRequest(
  { jsonrpc: "2.0", id: 3, method: "tools/call", params: { name: "read_file", arguments: { path: "/tmp/safe/ok.txt" } } },
  env
);
assert.equal(allowed.allowed, true);

assert.equal(recordUpstreamOutcome(false, env), null);
assert.equal(recordUpstreamOutcome(false, env), "valve_tightened");

console.log("Cloudflare Worker gatekeeper tests passed.");
