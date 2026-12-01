"""Reference Python host integrating Adaptive Kernel Protocol v1 (`AdaptiveSession`).

Demonstrates explicit opt-in active mode, idempotent application keyed by
`proposal_id`, exact full-snapshot acknowledgement, outcome feedback, and
monotonic recovery advice.
"""

from __future__ import annotations

import json
import omega_cognitive_kernel_python as ok


def main() -> None:
    baseline = {"temperature": 0.25, "max_concurrency": 4.0}
    applied_proposals: set[str] = set()
    host_params = dict(baseline)

    with ok.AdaptiveSession.open_active(baseline) as session:
        resp = json.loads(
            session.propose(
                request_id="req-py-host-1",
                proposal_id="prop-py-host-1",
                request_digest="digest-py-host-1",
                requested_mode="active",
                candidate_params={"temperature": 0.20, "max_concurrency": 3.0},
            )
        )

        if resp["decision"] == "active_proposal":
            proposal_id = resp["proposal_id"]
            snapshot = resp["candidate_snapshot"]

            if proposal_id not in applied_proposals:
                host_params = dict(snapshot["params"])
                applied_proposals.add(proposal_id)

            confirmed = json.loads(
                session.acknowledge_applied(
                    proposal_id=proposal_id,
                    execution_id="exec-py-host-1",
                    applied_params=host_params,
                )
            )
            print(f"Confirmed v{confirmed['version']}: {confirmed['params']}")

            fb = json.loads(
                session.feedback_completed(
                    feedback_id="fb-py-host-1",
                    proposal_id=proposal_id,
                    execution_id="exec-py-host-1",
                    reward=0.40,
                    error_delta=0.10,
                    risk_delta=0.02,
                )
            )
            print(f"Feedback state: {fb['state']} (learning_applied={fb['learning_applied']})")

            rec = json.loads(session.recommend_recovery(baseline))
            print(
                f"Recovery advice -> v{rec['next_candidate_version']}: {rec['recovery_params']}"
            )


if __name__ == "__main__":
    main()
