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
  for (const seg of String(raw).split("/")) {
    if (!seg || seg === ".") continue;
    if (seg === "..") parts.pop();
    else parts.push(seg);
  }
  return "/" + parts.join("/");
}

function collectPathValues(obj, out = []) {
  if (!obj || typeof obj !== "object") return out;
  const pathKeys = new Set(["path", "paths", "file_path", "source", "destination", "directory", "root", "target"]);
  for (const [k, v] of Object.entries(obj)) {
    if (pathKeys.has(k)) {
      if (typeof v === "string") out.push(v);
      else if (Array.isArray(v)) out.push(...v.filter((x) => typeof x === "string"));
    } else if (typeof v === "object") {
      collectPathValues(v, out);
    }
  }
  return out;
}

export function evaluateRequest(rpc, env, nowMs = Date.now()) {
  if (rpc?.method !== "tools/call") {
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
    .filter(Boolean);
  if (prefixes.length > 0) {
    for (const candidate of collectPathValues(rpc?.params?.arguments)) {
      const normalized = normalizeLexicalPath(candidate);
      if (!prefixes.some((pre) => normalized === pre || normalized.startsWith(pre.endsWith("/") ? pre : `${pre}/`))) {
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

    const rpc = await request.json();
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
    });
    recordUpstreamOutcome(upstreamResp.ok, env);

    const outHeaders = new Headers(upstreamResp.headers);
    outHeaders.set("X-Omega-Gatekeeper-Decision", verdict.allowed ? "allow" : "shadow_would_block");
    return new Response(upstreamResp.body, { status: upstreamResp.status, headers: outHeaders });
  },
};
