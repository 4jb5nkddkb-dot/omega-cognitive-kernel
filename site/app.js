// Deterministic browser implementation matching Omega Gatekeeper rules.
// Can be paired with wasm32-unknown-unknown build via scripts/build-wasm-playground.sh.

const state = {
  concurrency: 4.0,
  version: 1,
  valveRate: 60,
  valveBaseline: 60,
  valveFloor: 10,
  consecutiveErrors: 0,
  consecutiveOk: 0,
};

function logAudit(channel, action, decision, detail) {
  const tbody = document.getElementById("audit-body");
  const tr = document.createElement("tr");
  const badgeClass =
    decision === "allow" || decision === "valve_recovered" || decision === "rollback"
      ? "b-ok"
      : decision === "clamped" || decision === "valve_tightened"
      ? "b-warn"
      : "b-bad";
  tr.innerHTML = `
    <td>${new Date().toLocaleTimeString()}</td>
    <td><code>${channel}</code></td>
    <td><code>${action}</code></td>
    <td><span class="badge ${badgeClass}">${decision}</span></td>
    <td>${detail}</td>
  `;
  tbody.prepend(tr);
  while (tbody.children.length > 20) {
    tbody.removeChild(tbody.lastChild);
  }
}

function renderParam() {
  document.getElementById("param-val").innerHTML =
    `${state.concurrency.toFixed(1)} <span class="badge b-ok" id="param-ver">v${state.version}</span>`;
}

function proposeConcurrency(target, clamp) {
  const maxStep = 2.0;
  const minVal = 1.0;
  const maxVal = 16.0;
  const delta = target - state.concurrency;

  if (!clamp && (target < minVal || target > maxVal || Math.abs(delta) > maxStep)) {
    logAudit(
      "mcp-serve",
      `propose(${target})`,
      "blocked",
      `Out of bounds/step [${minVal}..${maxVal}, ±${maxStep}]; kept ${state.concurrency.toFixed(1)}`
    );
    return;
  }

  const clamped = Math.max(
    minVal,
    Math.min(maxVal, state.concurrency + Math.max(-maxStep, Math.min(maxStep, delta)))
  );
  const prev = state.concurrency;
  state.concurrency = clamped;
  state.version += 1;
  renderParam();
  logAudit(
    "mcp-serve",
    `propose(${target}, clamp=${clamp})`,
    "clamped",
    `Bounded ${prev.toFixed(1)} -> ${clamped.toFixed(1)} (respects max_step_delta ±${maxStep})`
  );
}

function rollbackConcurrency() {
  const prev = state.concurrency;
  state.concurrency = 4.0;
  state.version += 1;
  renderParam();
  logAudit("mcp-serve", "recommend_recovery(4.0)", "rollback", `Reverted ${prev.toFixed(1)} -> 4.0`);
}

function normalizeLexicalPath(raw) {
  const parts = [];
  for (const seg of raw.split("/")) {
    if (!seg || seg === ".") continue;
    if (seg === "..") parts.pop();
    else parts.push(seg);
  }
  return "/" + parts.join("/");
}

function callMcpTool(tool, rawPath) {
  const el = document.getElementById("mcp-status");
  if (tool.startsWith("delete_")) {
    el.innerHTML = `<span class="badge b-bad">BLOCKED: deny_tools</span>`;
    logAudit("mcp-proxy", tool, "blocked", `Tool '${tool}' denied by deny_tools policy`);
    return;
  }
  const normalized = normalizeLexicalPath(rawPath);
  if (!normalized.startsWith("/tmp/omega-sandbox/")) {
    el.innerHTML = `<span class="badge b-bad">BLOCKED: path traversal</span>`;
    logAudit(
      "mcp-proxy",
      `${tool}(${rawPath})`,
      "blocked",
      `Normalized '${normalized}' is outside /tmp/omega-sandbox`
    );
    return;
  }
  el.innerHTML = `<span class="badge b-ok">ALLOWED (0ms)</span>`;
  logAudit("mcp-proxy", `${tool}(${rawPath})`, "allow", `Normalized '${normalized}' inside sandbox`);
}

function renderValve() {
  document.getElementById("valve-val").textContent = `${state.valveRate} req/min`;
}

function simulateUpstream(ok) {
  if (!ok) {
    state.consecutiveOk = 0;
    state.consecutiveErrors += 1;
    if (state.consecutiveErrors >= 2) {
      state.consecutiveErrors = 0;
      const prev = state.valveRate;
      state.valveRate = Math.max(state.valveFloor, prev - 10);
      renderValve();
      logAudit(
        "adaptive-valve",
        "upstream_429",
        "valve_tightened",
        `Tightened rate limit ${prev} -> ${state.valveRate} req/min`
      );
    } else {
      logAudit("adaptive-valve", "upstream_429", "blocked", "Error 1/2 recorded before tightening");
    }
  } else {
    state.consecutiveErrors = 0;
    state.consecutiveOk += 1;
    if (state.consecutiveOk >= 3 && state.valveRate < state.valveBaseline) {
      state.consecutiveOk = 0;
      const prev = state.valveRate;
      state.valveRate = Math.min(state.valveBaseline, prev + 5);
      renderValve();
      logAudit(
        "adaptive-valve",
        "upstream_ok",
        "valve_recovered",
        `Recovered rate limit ${prev} -> ${state.valveRate} req/min`
      );
    } else {
      logAudit("adaptive-valve", "upstream_ok", "allow", `Clean call (rate ${state.valveRate} req/min)`);
    }
  }
}

function resetValve() {
  const prev = state.valveRate;
  state.valveRate = state.valveBaseline;
  state.consecutiveErrors = 0;
  state.consecutiveOk = 0;
  renderValve();
  logAudit("adaptive-valve", "reset_baseline", "rollback", `Reset ${prev} -> ${state.valveBaseline} req/min`);
}

renderParam();
renderValve();
