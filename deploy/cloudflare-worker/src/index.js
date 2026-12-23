// Zero-dependency Cloudflare Worker MCP Gatekeeper for Streamable HTTP upstream servers.

const state = {
  calls: [],
  effectiveLimit: null,
  consecutiveErrors: 0,
};

function matchesPattern(name, patterns) {
  for (const raw of patterns) {
    const p = raw.trim();
    if (!p) continue;
    if (p.endsWith("*")) {
      if (name.startsWith(p.slice(0, -1))) return true;
    } else if (name === p) {
      return true;
    }
  }
  return false;
}

export function normalizeLexicalPath(raw) {
  const parts = [];
  for (const seg of String(raw).replaceAll("\\", "/").split("/")) {
    if (!seg || seg === ".") continue;
    if (seg === "..") parts.pop();
    else parts.push(seg);
  }
  return "/" + parts.join("/");
}

const MAX_JSON_DEPTH = 16;

function collectPathValues(obj, out = [], depth = 0) {
  if (depth > MAX_JSON_DEPTH) {
    throw new Error("arguments exceeded maximum JSON nesting depth (fail-closed)");
  }
  if (!obj || typeof obj !== "object") return out;
  if (Array.isArray(obj)) {
    for (const item of obj) {
      if (item && typeof item === "object") collectPathValues(item, out, depth + 1);
    }
    return out;
  }
  const pathKeys = new Set([
    "path",
    "paths",
    "file_path",
    "filepath",
    "source",
    "destination",
    "directory",
    "dir",
    "root",
    "target",
  ]);
  for (const [k, v] of Object.entries(obj)) {
    if (pathKeys.has(k)) {
      if (typeof v === "string") out.push(v);
      else if (Array.isArray(v)) {
        for (const item of v) {
          if (typeof item === "string") out.push(item);
          else if (item && typeof item === "object") collectPathValues(item, out, depth + 1);
        }
      } else if (v && typeof v === "object") {
        collectPathValues(v, out, depth + 1);
      }
    } else if (v && typeof v === "object") {
      collectPathValues(v, out, depth + 1);
    }
  }
  return out;
}

export function evaluateRequest(rpc, env, nowMs = Date.now()) {
  if (!rpc || typeof rpc !== "object" || Array.isArray(rpc)) {
    return {
      allowed: false,
      decision: "blocked",
      reason: Array.isArray(rpc)
        ? "JSON-RPC batch requests are blocked by Omega Gatekeeper (fail-closed)"
        : "JSON-RPC request must be a JSON object",
    };
  }
  if (rpc.method !== "tools/call") {
    return { allowed: true, decision: "passthrough" };
  }
  const tool = rpc?.params?.name ?? "";
  const denyTools = (env.DENY_TOOLS ?? "").split(",").filter(Boolean);
  if (matchesPattern(tool, denyTools)) {
    return {
      allowed: false,
      decision: "blocked",
      reason: `tool '${tool}' is blocked by DENY_TOOLS policy`,
    };
  }

  const prefixes = (env.ALLOWED_PATH_PREFIXES ?? "")
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean)
    .map((p) => normalizeLexicalPath(p));
  if (prefixes.length > 0) {
    let candidates;
    try {
      candidates = collectPathValues(rpc?.params?.arguments);
    } catch (err) {
      return {
        allowed: false,
        decision: "blocked",
        reason: err.message,
      };
    }
    for (const candidate of candidates) {
      if (candidate.includes("\0")) {
        return {
          allowed: false,
          decision: "blocked",
          reason: "path argument contains forbidden NUL byte",
        };
      }
      const normalized = normalizeLexicalPath(candidate);
      if (!prefixes.some((pre) => normalized === pre || normalized.startsWith(pre === "/" ? "/" : `${pre}/`))) {
        return {
          allowed: false,
          decision: "blocked",
          reason: `path '${candidate}' (normalized '${normalized}') is outside ALLOWED_PATH_PREFIXES`,
        };
      }
    }
  }

  const baseLimit = Number(env.MAX_CALLS_PER_MINUTE || 60);
  if (state.effectiveLimit === null) state.effectiveLimit = baseLimit;
  state.calls = state.calls.filter((ts) => nowMs - ts < 60_000);
  if (state.calls.length >= state.effectiveLimit) {
    return {
      allowed: false,
      decision: "blocked",
      reason: `rate limit exceeded (${state.effectiveLimit} calls/min)`,
    };
  }
  state.calls.push(nowMs);
  return { allowed: true, decision: "allow" };
}

export function recordUpstreamOutcome(ok, env) {
  const minLimit = Number(env.MIN_CALLS_PER_MINUTE || 10);
  const stepDown = Number(env.ADAPTIVE_STEP_DOWN || 10);
  const baseLimit = Number(env.MAX_CALLS_PER_MINUTE || 60);
  if (state.effectiveLimit === null) state.effectiveLimit = baseLimit;

  if (!ok) {
    state.consecutiveErrors += 1;
    if (state.consecutiveErrors >= 2) {
      state.consecutiveErrors = 0;
      state.effectiveLimit = Math.max(minLimit, state.effectiveLimit - stepDown);
      return "valve_tightened";
    }
  } else {
    state.consecutiveErrors = 0;
  }
  return null;
}

export default {
  async fetch(request, env) {
    const url = new URL(request.url);
    if (request.method === "GET" && url.pathname === "/healthz") {
      return Response.json({ ok: true, mode: env.GATEKEEPER_MODE ?? "active", effectiveLimit: state.effectiveLimit });
    }
    if (request.method !== "POST") {
      return new Response("Method Not Allowed", { status: 405 });
    }

    let rpc;
    try {
      rpc = await request.json();
    } catch {
      return Response.json(
        { jsonrpc: "2.0", id: null, error: { code: -32700, message: "Parse error: invalid JSON" } },
        { status: 400 }
      );
    }

    if (!rpc || typeof rpc !== "object" || Array.isArray(rpc)) {
      return Response.json(
        {
          jsonrpc: "2.0",
          id: null,
          error: {
            code: -32600,
            message: Array.isArray(rpc)
              ? "Omega Gatekeeper rejects JSON-RPC batch requests (fail-closed)"
              : "Invalid Request: JSON-RPC payload must be an object",
          },
        },
        { status: 400, headers: { "X-Omega-Gatekeeper-Decision": "blocked" } }
      );
    }

    const verdict = evaluateRequest(rpc, env);
    const mode = (env.GATEKEEPER_MODE ?? "active").toLowerCase();

    if (!verdict.allowed && mode === "active") {
      return Response.json(
        {
          jsonrpc: "2.0",
          id: rpc?.id ?? null,
          result: {
            content: [{ type: "text", text: `Omega Gatekeeper blocked '${rpc?.params?.name}': ${verdict.reason}` }],
            isError: true,
          },
        },
        { headers: { "X-Omega-Gatekeeper-Decision": verdict.decision } }
      );
    }

    const fwdHeaders = { "Content-Type": "application/json", Accept: "application/json, text/event-stream" };
    const auth = request.headers.get("Authorization") || env.UPSTREAM_AUTH;
    if (auth) fwdHeaders["Authorization"] = auth;
    const sess = request.headers.get("Mcp-Session-Id");
    if (sess) fwdHeaders["Mcp-Session-Id"] = sess;

    const upstreamResp = await fetch(env.UPSTREAM_MCP_URL, {
      method: "POST",
      headers: fwdHeaders,
      body: JSON.stringify(rpc),
      redirect: "manual",
    });
    recordUpstreamOutcome(upstreamResp.ok, env);

    const outHeaders = new Headers(upstreamResp.headers);
    outHeaders.set("X-Omega-Gatekeeper-Decision", verdict.allowed ? "allow" : "shadow_would_block");
    return new Response(upstreamResp.body, { status: upstreamResp.status, headers: outHeaders });
  },
};
