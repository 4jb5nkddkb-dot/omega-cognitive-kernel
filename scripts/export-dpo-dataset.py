#!/usr/bin/env python3
"""Export Akashic audit logs (.omega-panel/audit.jsonl) into DPO or SFT training JSONL.

Zero external dependencies (Python standard library only).

How DPO preference pairs are mined from Shan -> NotShan -> ShanAgain runs:
- Rejected: a FastActor step that failed verification (`matched_expected == False`),
  hit a safety gate (`decision == "require_approval"`), or left the anchor unchanged
  without a verified read.
- Chosen: a subsequent SlowPlanner (or verified recovery) step on the same goal and
  matching `before_hash` (or within a short recovery window) whose verification
  passed (`matched_expected == True`) and produced a verified action.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Any


def format_action(rec: dict[str, Any]) -> str:
    name = str(rec.get("action_name") or "").strip()
    target = str(rec.get("action_target") or "").strip()
    if not name:
        return ""
    return f"{name}({target})" if target else f"{name}()"


def is_rejected_step(rec: dict[str, Any]) -> str | None:
    """Return rejection reason if this record is a clear negative example, else None."""
    decision = str(rec.get("decision") or "")
    actor = str(rec.get("actor_tier") or "")
    if actor != "Fast":
        return None
    if decision == "require_approval":
        return "require_approval"
    if rec.get("matched_expected") is False:
        return "verification_mismatch"
    before_h = str(rec.get("before_hash") or "")
    after_h = str(rec.get("after_hash") or "")
    action_name = str(rec.get("action_name") or "")
    if before_h and before_h == after_h and action_name != "read_dom":
        return "unchanged_anchor"
    return None


def is_chosen_step(rec: dict[str, Any]) -> bool:
    """Return True if this record is a verified positive recovery/execution step."""
    decision = str(rec.get("decision") or "")
    if decision not in ("execute_slow", "execute_fast", "execute_alaya_macro"):
        return False
    if rec.get("matched_expected") is not True:
        return False
    action_str = format_action(rec)
    if not action_str:
        return False
    # Prefer actions that actually mutated state, or verified witness steps.
    if rec.get("state_changed") is True:
        return True
    if rec.get("witness_cycle_id") is not None:
        return True
    return False


def build_prompt(goal: str, before_hash: str) -> str:
    return (
        "You are the Omega FastActor operating under deterministic DOM anchor verification.\n"
        f"Goal: {goal}\n"
        f"StateAnchor: {before_hash}\n"
        "Output the next verified browser action."
    )


def load_audit_records(path: Path) -> list[dict[str, Any]]:
    records: list[dict[str, Any]] = []
    with path.open("r", encoding="utf-8") as fh:
        for raw in fh:
            line = raw.strip()
            if not line:
                continue
            try:
                obj = json.loads(line)
            except json.JSONDecodeError:
                continue
            if isinstance(obj, dict):
                records.append(obj)
    return records


def extract_dpo_pairs(
    records: list[dict[str, Any]],
    *,
    max_lookahead: int = 8,
    deduplicate: bool = True,
) -> list[dict[str, Any]]:
    """Pair rejected Fast steps with verified Slow/recovery Chosen steps on the same anchor."""
    pairs: list[dict[str, Any]] = []
    seen: set[tuple[str, str, str, str]] = set()

    for idx, rec in enumerate(records):
        reason = is_rejected_step(rec)
        if not reason:
            continue
        rejected_action = format_action(rec)
        if not rejected_action:
            continue
        goal = str(rec.get("goal") or "").strip()
        before_hash = str(rec.get("before_hash") or "").strip()
        if not goal or not before_hash:
            continue

        # Search forward within the same run/goal for a verified recovery step from the same anchor
        # (preferring SlowPlanner recoveries over Fast).
        best_chosen: dict[str, Any] | None = None
        end = min(len(records), idx + 1 + max_lookahead)
        for j in range(idx + 1, end):
            cand = records[j]
            if str(cand.get("goal") or "").strip() != goal:
                break
            if not is_chosen_step(cand):
                continue
            cand_action = format_action(cand)
            if cand_action == rejected_action:
                continue
            cand_before = str(cand.get("before_hash") or "").strip()
            if cand_before == before_hash:
                best_chosen = cand
                if str(cand.get("actor_tier") or "") == "Slow":
                    break

        if best_chosen is None:
            continue

        chosen_action = format_action(best_chosen)
        key = (goal, before_hash, chosen_action, rejected_action)
        if deduplicate and key in seen:
            continue
        seen.add(key)

        pairs.append(
            {
                "prompt": build_prompt(goal, before_hash),
                "chosen": chosen_action,
                "rejected": rejected_action,
                "metadata": {
                    "goal": goal,
                    "before_hash": before_hash,
                    "after_hash": str(best_chosen.get("after_hash") or ""),
                    "rejected_reason": reason,
                    "rejected_step": rec.get("step"),
                    "chosen_step": best_chosen.get("step"),
                    "chosen_actor": best_chosen.get("actor_tier"),
                    "chosen_regime": best_chosen.get("regime"),
                    "witness_cycle_id": best_chosen.get("witness_cycle_id"),
                },
            }
        )

    return pairs


def extract_sft_examples(
    records: list[dict[str, Any]],
    *,
    witness_only: bool = False,
    deduplicate: bool = True,
) -> list[dict[str, Any]]:
    """Extract verified positive action steps for SFT / LoRA instruction tuning."""
    examples: list[dict[str, Any]] = []
    seen: set[tuple[str, str, str]] = set()

    for rec in records:
        if not is_chosen_step(rec):
            continue
        if witness_only and rec.get("witness_cycle_id") is None:
            continue
        goal = str(rec.get("goal") or "").strip()
        before_hash = str(rec.get("before_hash") or "").strip()
        action = format_action(rec)
        if not goal or not before_hash or not action:
            continue
        key = (goal, before_hash, action)
        if deduplicate and key in seen:
            continue
        seen.add(key)
        examples.append(
            {
                "prompt": build_prompt(goal, before_hash),
                "completion": action,
                "metadata": {
                    "goal": goal,
                    "before_hash": before_hash,
                    "after_hash": str(rec.get("after_hash") or ""),
                    "actor_tier": rec.get("actor_tier"),
                    "regime": rec.get("regime"),
                    "witness_cycle_id": rec.get("witness_cycle_id"),
                },
            }
        )
    return examples


def write_jsonl(path: Path, rows: list[dict[str, Any]]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8") as fh:
        for row in rows:
            fh.write(json.dumps(row, ensure_ascii=False) + "\n")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Export Akashic audit.jsonl into DPO preference pairs or SFT JSONL."
    )
    parser.add_argument(
        "--input",
        type=Path,
        default=Path(".omega-panel/audit.jsonl"),
        help="Path to Akashic audit JSONL (default: .omega-panel/audit.jsonl)",
    )
    parser.add_argument(
        "--output",
        type=Path,
        required=True,
        help="Output JSONL path",
    )
    parser.add_argument(
        "--format",
        choices=("dpo", "sft"),
        default="dpo",
        help="Dataset format: dpo (preference pairs) or sft (verified steps)",
    )
    parser.add_argument(
        "--witness-only",
        action="store_true",
        help="For SFT format, export only steps with witness_cycle_id set",
    )
    parser.add_argument(
        "--max-lookahead",
        type=int,
        default=8,
        help="Max step lookahead when pairing rejected Fast steps with Slow recoveries",
    )
    args = parser.parse_args(argv)

    if not args.input.is_file():
        print(f"error: audit log not found: {args.input}", file=sys.stderr)
        return 1

    records = load_audit_records(args.input)
    if args.format == "dpo":
        rows = extract_dpo_pairs(records, max_lookahead=max(1, args.max_lookahead))
    else:
        rows = extract_sft_examples(records, witness_only=args.witness_only)

    write_jsonl(args.output, rows)
    print(
        f"Exported {len(rows)} {args.format.upper()} records from {len(records)} Akashic steps -> {args.output}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
