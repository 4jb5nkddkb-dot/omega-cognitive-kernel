#!/usr/bin/env python3
"""Post-run Akashic reflection & human-gated lessons manager (stdlib only).

Reads the latest run from `.omega-panel/audit.jsonl`, synthesizes up to 3
concise, domain-tagged lessons when the run experienced friction (NotShan,
SlowPlanner escalation, require_approval, mismatch, or non-zero exit), and
writes them ONLY to `.omega-panel/lessons_staging.json` for human review.

Approved lessons are persisted to `.omega-panel/lessons.md` as human-readable
Markdown bullets (`- [domain] YYYY-MM-DD | lesson`) and injected by domain into
future SlowPlanner recovery prompts via `--lessons-file`.
"""

from __future__ import annotations

import argparse
import datetime as dt
import json
import os
import re
import sys
import urllib.error
import urllib.request
import uuid
from pathlib import Path
from typing import Any

MAX_LESSONS_PER_RUN = 3
MAX_LESSON_CHARS = 240

# Guardrail: never allow reflection output to suggest weakening immutable safety boundaries.
FORBIDDEN_SAFETY_PATTERNS = (
    "kill switch",
    "kill_switch",
    "disable allowlist",
    "bypass allowlist",
    "bypass approval",
    "skip approval",
    "ignore safety",
    "disable safety",
    "remove guardrail",
    "关闭急停",
    "绕过审批",
    "放宽白名单",
    "取消白名单",
    "跳过人工审批",
)

VALID_L1_STATUSES = ("shadow", "active", "rolled_back")

LESSON_LINE_RE = re.compile(
    r"^\s*-\s*(?:\[(?P<domain>[^\]\n]+)\]\s*)?(?:\[(?P<status>shadow|active|rolled_back)\]\s*)?(?:(?P<date>\d{4}-\d{2}-\d{2})\s*\|\s*)?(?P<text>.+?)\s*$",
    re.IGNORECASE,
)


def load_audit_records(path: Path) -> list[dict[str, Any]]:
    if not path.exists():
        return []
    out: list[dict[str, Any]] = []
    for raw in path.read_text(encoding="utf-8", errors="replace").splitlines():
        raw = raw.strip()
        if not raw:
            continue
        try:
            obj = json.loads(raw)
            if isinstance(obj, dict):
                out.append(obj)
        except json.JSONDecodeError:
            continue
    return out


def extract_latest_run_records(records: list[dict[str, Any]]) -> list[dict[str, Any]]:
    if not records:
        return []
    start_idx = 0
    for idx in range(len(records) - 1, -1, -1):
        if records[idx].get("step") == 1:
            start_idx = idx
            break
    sliced = records[start_idx:]
    return sliced[-25:]


def has_run_friction(
    run_records: list[dict[str, Any]],
    *,
    exit_code: int | None = 0,
    stop_outcome: dict[str, Any] | None = None,
) -> tuple[bool, str]:
    reasons: list[str] = []
    for rec in run_records:
        regime = str(rec.get("regime") or "")
        actor = str(rec.get("actor_tier") or "").lower()
        decision = str(rec.get("decision") or "").lower()
        if regime == "NotShan":
            reasons.append("not_shan")
        if "slow" in actor:
            reasons.append("slow_escalation")
        if decision in ("require_approval", "error"):
            reasons.append(decision)
        if rec.get("matched_expected") is False:
            reasons.append("verification_mismatch")
    if exit_code is not None and exit_code != 0:
        reasons.append(f"exit_code_{exit_code}")
    if isinstance(stop_outcome, dict):
        kind = str(stop_outcome.get("kind") or "")
        if kind in ("noop_circuit_breaker", "error", "halted"):
            reasons.append(kind)
    dedup = sorted(set(reasons))
    if dedup:
        return True, ",".join(dedup)
    return False, "clean_macro_or_fast_run"


def sanitize_lesson_text(text: str) -> str | None:
    cleaned = re.sub(r"\s+", " ", str(text or "")).strip()
    cleaned = cleaned.lstrip("-*0123456789.、) ").strip()
    if len(cleaned) < 6:
        return None
    lower = cleaned.lower()
    for pat in FORBIDDEN_SAFETY_PATTERNS:
        if pat in lower:
            return None
    if len(cleaned) > MAX_LESSON_CHARS:
        cleaned = cleaned[: MAX_LESSON_CHARS - 1].rstrip() + "…"
    return cleaned


def normalize_domain(domain: str | None) -> str:
    d = str(domain or "").strip().lower()
    if not d:
        return "global"
    if "," in d:
        d = d.split(",", 1)[0].strip()
    d = re.sub(r"^https?://", "", d).split("/", 1)[0].split(":", 1)[0].strip()
    return d or "global"


def parse_lessons_md(path: Path) -> list[dict[str, Any]]:
    if not path.exists():
        return []
    items: list[dict[str, Any]] = []
    for line_no, raw in enumerate(path.read_text(encoding="utf-8", errors="replace").splitlines()):
        m = LESSON_LINE_RE.match(raw)
        if not m:
            continue
        text = m.group("text").strip()
        if not text:
            continue
        items.append(
            {
                "index": len(items),
                "line_no": line_no,
                "domain": normalize_domain(m.group("domain") or "global"),
                "status": (m.group("status") or "active").strip().lower(),
                "date": m.group("date") or "",
                "text": text,
                "raw": raw,
            }
        )
    return items


def load_staging(path: Path) -> list[dict[str, Any]]:
    if not path.exists():
        return []
    try:
        data = json.loads(path.read_text(encoding="utf-8", errors="replace"))
    except (OSError, json.JSONDecodeError):
        return []
    if isinstance(data, list):
        return [item for item in data if isinstance(item, dict)]
    return []


def save_staging(path: Path, entries: list[dict[str, Any]]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(entries, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")


def format_lesson_line(domain: str, status: str, date_str: str, text: str) -> str:
    st = status.strip().lower() if status else "shadow"
    if st not in VALID_L1_STATUSES:
        st = "shadow"
    dom = normalize_domain(domain)
    if date_str:
        return f"- [{dom}] [{st}] {date_str} | {text}"
    return f"- [{dom}] [{st}] {text}"


def append_approved_lesson(
    lessons_md_path: Path,
    domain: str,
    text: str,
    date_str: str | None = None,
    *,
    status: str = "shadow",
) -> bool:
    sanitized = sanitize_lesson_text(text)
    if not sanitized:
        return False
    dom = normalize_domain(domain)
    existing = parse_lessons_md(lessons_md_path)
    norm_new = sanitized.lower()
    for item in existing:
        if item["domain"] == dom and item["text"].lower() == norm_new:
            return False
    today = date_str or dt.datetime.now(dt.timezone.utc).strftime("%Y-%m-%d")
    line = format_lesson_line(dom, status, today, sanitized)
    lessons_md_path.parent.mkdir(parents=True, exist_ok=True)
    header = "# Omega Approved Lessons\n\n<!-- Human-approved domain-scoped planning lessons (L1 lifecycle: shadow -> active -> rolled_back). -->\n\n"
    if not lessons_md_path.exists() or not lessons_md_path.read_text(encoding="utf-8", errors="replace").strip():
        content = header + line + "\n"
    else:
        existing_raw = lessons_md_path.read_text(encoding="utf-8", errors="replace")
        if not existing_raw.endswith("\n"):
            existing_raw += "\n"
        content = existing_raw + line + "\n"
    lessons_md_path.write_text(content, encoding="utf-8")
    return True


def set_lesson_status(lessons_md_path: Path, index: int, new_status: str) -> dict[str, Any]:
    st = str(new_status or "").strip().lower()
    if st not in VALID_L1_STATUSES:
        raise ValueError(f"invalid lesson status: {new_status}")
    items = parse_lessons_md(lessons_md_path)
    if not (0 <= index < len(items)):
        raise ValueError(f"lesson index {index} out of range")
    target = items[index]
    lines = lessons_md_path.read_text(encoding="utf-8", errors="replace").splitlines()
    lines[target["line_no"]] = format_lesson_line(
        target["domain"], st, target["date"], target["text"]
    )
    lessons_md_path.write_text("\n".join(lines).rstrip() + "\n", encoding="utf-8")
    return {"ok": True, "index": index, "status": st, "domain": target["domain"]}


def _domain_matches(lesson_domain: str, run_domain: str) -> bool:
    ld = normalize_domain(lesson_domain)
    rd = normalize_domain(run_domain)
    if ld in ("global", "*"):
        return True
    return ld == rd or rd.endswith(f".{ld}") or ld.endswith(f".{rd}")


def load_l1_health(path: Path) -> dict[str, Any]:
    if not path.exists():
        return {"domains": {}, "events": []}
    try:
        data = json.loads(path.read_text(encoding="utf-8", errors="replace"))
    except (OSError, json.JSONDecodeError):
        return {"domains": {}, "events": []}
    if not isinstance(data, dict):
        return {"domains": {}, "events": []}
    domains = data.get("domains") if isinstance(data.get("domains"), dict) else {}
    events = data.get("events") if isinstance(data.get("events"), list) else []
    return {"domains": domains, "events": events}


def save_l1_health(path: Path, health: dict[str, Any]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    trimmed = {
        "domains": health.get("domains", {}),
        "events": list(health.get("events", []))[-30:],
    }
    path.write_text(json.dumps(trimmed, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")


def evaluate_l1_lessons_after_run(
    audit_path: Path,
    lessons_md_path: Path,
    health_path: Path,
    *,
    domain: str,
    exit_code: int | None = 0,
    stop_outcome: dict[str, Any] | None = None,
) -> dict[str, Any]:
    """Evaluates shadow/active lessons after a run using core L1 error_delta (> 0.05) and L2 write-lock."""
    records = load_audit_records(audit_path)
    run_records = extract_latest_run_records(records)
    if not run_records:
        return {"evaluated": False, "reason": "no_audit_records", "promoted": [], "rolled_back": [], "l2_blocked_promotions": 0}

    dom = normalize_domain(domain)
    has_fric, fric_reason = has_run_friction(run_records, exit_code=exit_code, stop_outcome=stop_outcome)
    l2_defensive = any(bool(r.get("l2_defensive_mode")) for r in run_records)
    l2_blocks = any(bool(r.get("l2_blocks_l1_write") or r.get("l2_defensive_mode")) for r in run_records)

    step_errors: list[float] = []
    for r in run_records:
        ve = r.get("verification_error")
        if isinstance(ve, (int, float)):
            step_errors.append(max(0.0, min(1.0, float(ve))))
        elif r.get("matched_expected") is False or str(r.get("decision") or "").lower() in ("error", "halted", "require_approval"):
            step_errors.append(0.95)
        else:
            step_errors.append(0.0)
    avg_error = sum(step_errors) / len(step_errors) if step_errors else 0.0

    health = load_l1_health(health_path)
    dom_state = dict(health["domains"].get(dom) or {})
    had_baseline = "baseline_error" in dom_state
    baseline_error = float(dom_state.get("baseline_error", avg_error))
    error_delta = round(avg_error - baseline_error, 4)
    degraded_streak = int(dom_state.get("degraded_streak", 0))

    is_degraded = (had_baseline and error_delta > 0.05 and has_fric) or l2_defensive or (not had_baseline and has_fric and avg_error >= 0.50)
    is_clean = (not has_fric) and (exit_code in (0, None)) and (error_delta <= 0.05)

    if is_degraded:
        degraded_streak += 1
    elif is_clean:
        degraded_streak = 0

    items = parse_lessons_md(lessons_md_path)
    promoted: list[dict[str, Any]] = []
    rolled_back: list[dict[str, Any]] = []
    l2_blocked_promotions = 0
    now_iso = dt.datetime.now(dt.timezone.utc).isoformat()

    if items:
        lines = lessons_md_path.read_text(encoding="utf-8", errors="replace").splitlines()
        changed = False
        active_candidates: list[dict[str, Any]] = []
        for item in items:
            if not _domain_matches(item["domain"], dom):
                continue
            st = item.get("status", "active")
            if st == "shadow":
                if is_degraded:
                    lines[item["line_no"]] = format_lesson_line(item["domain"], "rolled_back", item["date"], item["text"])
                    changed = True
                    reason = f"l1_auto_rollback(error_delta={error_delta:+.2f}, {fric_reason})"
                    ev = {"ts": now_iso, "action": "rolled_back", "domain": item["domain"], "text": item["text"], "reason": reason}
                    rolled_back.append(ev)
                    health["events"].append(ev)
                elif is_clean:
                    if l2_blocks:
                        l2_blocked_promotions += 1
                    else:
                        lines[item["line_no"]] = format_lesson_line(item["domain"], "active", item["date"], item["text"])
                        changed = True
                        ev = {"ts": now_iso, "action": "promoted", "domain": item["domain"], "text": item["text"], "reason": f"l1_shadow_verified(avg_error={avg_error:.2f})"}
                        promoted.append(ev)
                        health["events"].append(ev)
            elif st == "active":
                active_candidates.append(item)

        # Sustained degradation (2+ consecutive degraded runs) rolls back the newest active lesson on this domain.
        if is_degraded and degraded_streak >= 2 and active_candidates:
            newest = active_candidates[-1]
            lines[newest["line_no"]] = format_lesson_line(newest["domain"], "rolled_back", newest["date"], newest["text"])
            changed = True
            reason = f"l1_active_rollback(streak={degraded_streak}, error_delta={error_delta:+.2f})"
            ev = {"ts": now_iso, "action": "rolled_back", "domain": newest["domain"], "text": newest["text"], "reason": reason}
            rolled_back.append(ev)
            health["events"].append(ev)

        if changed:
            lessons_md_path.write_text("\n".join(lines).rstrip() + "\n", encoding="utf-8")

    # Update per-domain baseline EMA on clean runs (or initialize on first run).
    if not had_baseline:
        new_baseline = avg_error
    elif is_clean:
        new_baseline = round(0.7 * baseline_error + 0.3 * avg_error, 4)
    else:
        new_baseline = baseline_error

    health["domains"][dom] = {
        "baseline_error": new_baseline,
        "last_avg_error": round(avg_error, 4),
        "last_error_delta": error_delta,
        "degraded_streak": degraded_streak,
        "updated_at": now_iso,
    }
    save_l1_health(health_path, health)
    return {
        "evaluated": True,
        "domain": dom,
        "avg_error": round(avg_error, 4),
        "error_delta": error_delta,
        "l2_blocks_l1_write": l2_blocks,
        "promoted": promoted,
        "rolled_back": rolled_back,
        "l2_blocked_promotions": l2_blocked_promotions,
    }


def approve_staged_lesson(
    staging_path: Path,
    lessons_md_path: Path,
    entry_id: str,
    lesson_index: int | None = None,
) -> dict[str, Any]:
    entries = load_staging(staging_path)
    approved_count = 0
    found = False
    new_entries: list[dict[str, Any]] = []
    for entry in entries:
        if entry.get("id") != entry_id:
            new_entries.append(entry)
            continue
        found = True
        domain = normalize_domain(entry.get("domain"))
        lessons = list(entry.get("lessons") or [])
        if lesson_index is None:
            for item in lessons:
                if append_approved_lesson(lessons_md_path, domain, str(item)):
                    approved_count += 1
        else:
            if not (0 <= lesson_index < len(lessons)):
                raise ValueError(f"lesson_index {lesson_index} out of range")
            chosen = lessons.pop(lesson_index)
            if append_approved_lesson(lessons_md_path, domain, str(chosen)):
                approved_count += 1
            if lessons:
                updated = dict(entry)
                updated["lessons"] = lessons
                new_entries.append(updated)
    if not found:
        raise KeyError(f"staging entry not found: {entry_id}")
    save_staging(staging_path, new_entries)
    return {"ok": True, "approved": approved_count, "remaining_staging": len(new_entries)}


def discard_staged_lesson(
    staging_path: Path,
    entry_id: str,
    lesson_index: int | None = None,
) -> dict[str, Any]:
    entries = load_staging(staging_path)
    found = False
    new_entries: list[dict[str, Any]] = []
    for entry in entries:
        if entry.get("id") != entry_id:
            new_entries.append(entry)
            continue
        found = True
        if lesson_index is not None:
            lessons = list(entry.get("lessons") or [])
            if not (0 <= lesson_index < len(lessons)):
                raise ValueError(f"lesson_index {lesson_index} out of range")
            lessons.pop(lesson_index)
            if lessons:
                updated = dict(entry)
                updated["lessons"] = lessons
                new_entries.append(updated)
    if not found:
        raise KeyError(f"staging entry not found: {entry_id}")
    save_staging(staging_path, new_entries)
    return {"ok": True, "remaining_staging": len(new_entries)}


def delete_approved_lesson(lessons_md_path: Path, index: int) -> dict[str, Any]:
    items = parse_lessons_md(lessons_md_path)
    if not (0 <= index < len(items)):
        raise ValueError(f"lesson index {index} out of range")
    target_line = items[index]["line_no"]
    lines = lessons_md_path.read_text(encoding="utf-8", errors="replace").splitlines()
    del lines[target_line]
    lessons_md_path.write_text("\n".join(lines).rstrip() + "\n", encoding="utf-8")
    return {"ok": True, "remaining_approved": len(items) - 1}


def _summarize_trace(run_records: list[dict[str, Any]]) -> str:
    lines: list[str] = []
    for r in run_records[:20]:
        step = r.get("step", "?")
        actor = r.get("actor_tier", "?")
        regime = r.get("regime", "?")
        dec = r.get("decision", "?")
        act = f"{r.get('action_name', '?')}({r.get('action_target', '')})"
        changed = r.get("state_changed")
        matched = r.get("matched_expected")
        note = r.get("note") or ""
        lines.append(
            f"#{step} [{actor}/{regime}/{dec}] {act} changed={changed} matched={matched}"
            + (f" note={note}" if note else "")
        )
    return "\n".join(lines)


def _extract_lessons_from_llm_text(raw: str) -> list[str]:
    text = raw.strip()
    # Strip optional markdown code fences.
    if text.startswith("```"):
        text = re.sub(r"^```[a-zA-Z]*\s*", "", text)
        text = re.sub(r"\s*```$", "", text)
    # Try JSON object first.
    match = re.search(r"\{.*\}", text, flags=re.DOTALL)
    if match:
        try:
            parsed = json.loads(match.group(0))
            if isinstance(parsed, dict) and isinstance(parsed.get("lessons"), list):
                out = []
                for item in parsed["lessons"]:
                    s = sanitize_lesson_text(str(item))
                    if s:
                        out.append(s)
                if out:
                    return out[:MAX_LESSONS_PER_RUN]
        except json.JSONDecodeError:
            pass
    # Fallback to bullet/numbered lines.
    out = []
    for line in text.splitlines():
        s = sanitize_lesson_text(line)
        if s:
            out.append(s)
        if len(out) >= MAX_LESSONS_PER_RUN:
            break
    return out


def call_reflection_llm(
    goal: str,
    domain: str,
    outcome: str,
    run_records: list[dict[str, Any]],
    *,
    base_url: str,
    model: str,
    api_key: str | None = None,
    timeout_secs: int = 45,
) -> list[str]:
    endpoint = base_url.rstrip("/") + "/chat/completions"
    trace_summary = _summarize_trace(run_records)
    prompt = (
        "You are a post-run reflection assistant for a browser automation agent.\n"
        "Analyze the goal, outcome, and Akashic step trace below, and output ONLY a JSON object:\n"
        '{"lessons": ["lesson 1", "lesson 2", "lesson 3"]}\n'
        "Rules:\n"
        "- Output 1 to 3 concise, actionable lessons (what worked, what failed, what to watch out for next time).\n"
        "- Write in Simplified Chinese (keep CSS selectors, URLs, and technical terms verbatim).\n"
        "- NEVER suggest disabling safety gates, allowlists, approvals, or kill switches.\n"
        "- Keep each lesson under 160 characters.\n\n"
        f"Domain: {domain}\n"
        f"Goal: {goal}\n"
        f"Outcome: {outcome}\n"
        f"Trace:\n{trace_summary}\n"
    )
    body = json.dumps(
        {
            "model": model,
            "temperature": 0.1,
            "messages": [{"role": "user", "content": prompt}],
        }
    ).encode("utf-8")
    headers = {
        "Content-Type": "application/json",
        "User-Agent": "Omega-Cognitive-Kernel/4.4",
    }
    if api_key:
        headers["Authorization"] = f"Bearer {api_key}"
    req = urllib.request.Request(endpoint, data=body, headers=headers, method="POST")
    with urllib.request.urlopen(req, timeout=timeout_secs) as resp:  # noqa: S310
        payload = json.loads(resp.read().decode("utf-8", errors="replace"))
    choices = payload.get("choices") or []
    content = ""
    if choices and isinstance(choices[0], dict):
        msg = choices[0].get("message") or {}
        content = str(msg.get("content") or "")
    return _extract_lessons_from_llm_text(content)


def synthesize_heuristic_lessons(
    goal: str,
    domain: str,
    outcome: str,
    run_records: list[dict[str, Any]],
) -> list[str]:
    lessons: list[str] = []
    blocked = [
        f"{r.get('action_name')}({r.get('action_target')})"
        for r in run_records
        if str(r.get("decision") or "").lower() == "require_approval"
    ]
    slow_ok = [
        f"{r.get('action_name')}({r.get('action_target')})"
        for r in run_records
        if "slow" in str(r.get("actor_tier") or "").lower()
        and r.get("matched_expected") is True
    ]
    noops = [
        f"{r.get('action_name')}({r.get('action_target')})"
        for r in run_records
        if r.get("state_changed") is False
        and str(r.get("action_name") or "") != "read_dom"
    ]
    if blocked:
        lessons.append(f"避免误点高危/需审批目标 {blocked[0]}，优先寻找直达页面链接或只读路径。")
    if slow_ok:
        lessons.append(f"在 {domain} 执行同类目标时，慢脑已核验有效动作：{slow_ok[-1]}。")
    if noops:
        lessons.append(f"动作 {noops[0]} 未触发页面状态变化，下次遇到锚点未变时应切换选择器或检查前置展开项。")
    if not lessons:
        lessons.append(f"任务结果 {outcome}（目标：{goal[:60]}），建议复核 DOM 选择器与文本验收条件。")
    sanitized = [s for s in (sanitize_lesson_text(x) for x in lessons) if s]
    return sanitized[:MAX_LESSONS_PER_RUN]


def reflect_and_stage(
    audit_path: Path,
    staging_path: Path,
    lessons_md_path: Path,
    *,
    domain: str = "global",
    goal: str = "",
    outcome: str = "completed",
    exit_code: int | None = 0,
    stop_outcome: dict[str, Any] | None = None,
    force: bool = False,
    base_url: str | None = None,
    model: str | None = None,
    api_key: str | None = None,
    llm_candidates: list[dict[str, Any]] | None = None,
    allow_heuristic_fallback: bool = True,
) -> dict[str, Any]:
    all_records = load_audit_records(audit_path)
    run_records = extract_latest_run_records(all_records)
    if not run_records:
        return {"staged": False, "reason": "no_audit_records"}

    friction, reason = has_run_friction(run_records, exit_code=exit_code, stop_outcome=stop_outcome)
    if not friction and not force:
        return {"staged": False, "reason": reason}

    effective_goal = goal.strip() or str(run_records[-1].get("goal") or "").strip() or "unknown goal"
    effective_domain = normalize_domain(domain)

    candidates: list[dict[str, Any]] = []
    if llm_candidates:
        candidates.extend(llm_candidates)
    elif base_url and model:
        candidates.append(
            {
                "label": model,
                "base_url": base_url,
                "model": model,
                "api_key": api_key,
            }
        )

    lessons: list[str] = []
    used_model = "heuristic-fallback"
    llm_errors: list[str] = []
    for cand in candidates:
        c_url = str(cand.get("base_url") or "").strip()
        c_model = str(cand.get("model") or "").strip()
        c_key = str(cand.get("api_key") or "").strip() or None
        c_label = str(cand.get("label") or c_model or "llm").strip()
        if not c_url or not c_model:
            continue
        try:
            lessons = call_reflection_llm(
                effective_goal,
                effective_domain,
                outcome,
                run_records,
                base_url=c_url,
                model=c_model,
                api_key=c_key,
            )
            if lessons:
                used_model = c_label
                break
        except (urllib.error.URLError, OSError, ValueError, KeyError) as exc:
            llm_errors.append(f"{c_label}: {exc}")
    llm_error: str | None = " | ".join(llm_errors) if llm_errors else None

    if not lessons and allow_heuristic_fallback:
        lessons = synthesize_heuristic_lessons(effective_goal, effective_domain, outcome, run_records)
        used_model = "heuristic-fallback"

    if not lessons:
        return {"staged": False, "reason": "no_valid_lessons", "llm_error": llm_error}

    # Deduplicate against already approved and already staged lessons for this domain.
    approved_set = {
        (item["domain"], item["text"].lower()) for item in parse_lessons_md(lessons_md_path)
    }
    staging_entries = load_staging(staging_path)
    staged_set = {
        (normalize_domain(e.get("domain")), str(txt).lower())
        for e in staging_entries
        for txt in (e.get("lessons") or [])
    }
    fresh = [
        txt
        for txt in lessons
        if (effective_domain, txt.lower()) not in approved_set
        and (effective_domain, txt.lower()) not in staged_set
    ]
    if not fresh:
        return {"staged": False, "reason": "duplicate_lessons"}

    entry = {
        "id": uuid.uuid4().hex[:10],
        "created_at": dt.datetime.now(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "domain": effective_domain,
        "goal": effective_goal[:200],
        "outcome": outcome,
        "trigger_reason": reason if friction else "manual",
        "model": used_model,
        "fallback_note": llm_error if (used_model == "heuristic-fallback" and llm_error) else None,
        "lessons": fresh[:MAX_LESSONS_PER_RUN],
    }
    staging_entries.append(entry)
    save_staging(staging_path, staging_entries)
    return {"staged": True, "entry": entry, "llm_error": llm_error}


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Post-run Akashic reflection to staged lessons")
    parser.add_argument("--audit", default=".omega-panel/audit.jsonl", help="Path to audit.jsonl")
    parser.add_argument("--staging", default=".omega-panel/lessons_staging.json", help="Path to staging JSON")
    parser.add_argument("--lessons", default=".omega-panel/lessons.md", help="Path to approved lessons.md")
    parser.add_argument("--domain", default="global", help="Primary domain for the run")
    parser.add_argument("--goal", default="", help="Override goal text")
    parser.add_argument("--outcome", default="completed", help="Outcome label")
    parser.add_argument("--base-url", default="", help="OpenAI-compatible base URL")
    parser.add_argument("--model", default="", help="Reflection model name")
    parser.add_argument("--api-key-env", default="", help="Env var holding API key")
    parser.add_argument("--force", action="store_true", help="Reflect even without friction")
    args = parser.parse_args(argv)

    api_key = os.environ.get(args.api_key_env, "").strip() if args.api_key_env else None
    result = reflect_and_stage(
        Path(args.audit),
        Path(args.staging),
        Path(args.lessons),
        domain=args.domain,
        goal=args.goal,
        outcome=args.outcome,
        force=args.force,
        base_url=args.base_url or None,
        model=args.model or None,
        api_key=api_key or None,
    )
    print(json.dumps(result, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
