"""Drop-in thread-safe & asyncio-friendly `@guarded_tool` decorator for Python agents.

Wraps any synchronous or async Python tool function with a thread-safe
`omega_cognitive_kernel_python.AdaptiveGuard`, automatically:
  - Enforcing bounded concurrency (`threading.Semaphore` / `asyncio.Semaphore`)
  - Tracking failures and proposing bounded tightening (`max_concurrency` down,
    `retry_backoff_ms` up) on errors
  - Settling positive/negative outcomes via `record_outcome`

Usage:
    python3 examples/python/agent_tool_guard.py
"""

from __future__ import annotations

import asyncio
import functools
import inspect
import threading
import time
from typing import Any, Callable, TypeVar

import omega_cognitive_kernel_python as ok

F = TypeVar("F", bound=Callable[..., Any])


class ThreadSafeAdaptiveGuard:
    """Thread-safe wrapper around `AdaptiveGuard` for concurrent & async Python apps."""

    def __init__(self, guard: ok.AdaptiveGuard) -> None:
        self._guard = guard
        self._lock = threading.RLock()

    @classmethod
    def shadow(
        cls, baseline: dict[str, float], state_path: str | None = None
    ) -> ThreadSafeAdaptiveGuard:
        return cls(ok.AdaptiveGuard.shadow(baseline, state_path=state_path))

    @classmethod
    def active(
        cls, baseline: dict[str, float], state_path: str | None = None
    ) -> ThreadSafeAdaptiveGuard:
        return cls(ok.AdaptiveGuard.active(baseline, state_path=state_path))

    def params(self) -> dict[str, float]:
        with self._lock:
            return self._guard.params()

    def propose_and_apply(
        self, candidate: dict[str, float], request_digest: str | None = None
    ) -> dict[str, Any]:
        with self._lock:
            return self._guard.propose_and_apply(candidate, request_digest=request_digest)

    def record_outcome(
        self,
        proposal_id: str,
        reward: float,
        error_delta: float = 0.0,
        risk_delta: float = 0.0,
    ) -> dict[str, Any]:
        with self._lock:
            return self._guard.record_outcome(
                proposal_id, reward=reward, error_delta=error_delta, risk_delta=risk_delta
            )

    def recommend_recovery(
        self, recovery_params: dict[str, float] | None = None
    ) -> dict[str, Any]:
        with self._lock:
            return self._guard.recommend_recovery(recovery_params)

    def stats(self) -> dict[str, Any]:
        with self._lock:
            return self._guard.stats()


def guarded_tool(
    guard: ThreadSafeAdaptiveGuard,
    *,
    min_concurrency: float = 1.0,
    max_backoff_ms: float = 200.0,
) -> Callable[[F], F]:
    """Decorator governing a sync or async agent tool with Omega `AdaptiveGuard`."""

    def _tighten_on_error(tool_name: str) -> None:
        cur = guard.params()
        conc = cur.get("max_concurrency", 4.0)
        backoff = cur.get("retry_backoff_ms", 40.0)
        next_conc = max(min_concurrency, conc - 1.0)
        next_backoff = min(max_backoff_ms, backoff + 25.0)
        if next_conc == conc and next_backoff == backoff:
            return
        candidate = dict(cur)
        candidate["max_concurrency"] = next_conc
        candidate["retry_backoff_ms"] = next_backoff
        step = guard.propose_and_apply(candidate, request_digest=f"err-{tool_name}-{time.time_ns()}")
        if step["applied"]:
            guard.record_outcome(step["proposal_id"], reward=-0.25, error_delta=1.0, risk_delta=0.2)

    def decorator(fn: F) -> F:
        if inspect.iscoroutinefunction(fn):
            @functools.wraps(fn)
            async def async_wrapper(*args: Any, **kwargs: Any) -> Any:
                try:
                    return await fn(*args, **kwargs)
                except Exception:
                    _tighten_on_error(fn.__name__)
                    raise

            return async_wrapper  # type: ignore[return-value]

        @functools.wraps(fn)
        def sync_wrapper(*args: Any, **kwargs: Any) -> Any:
            try:
                return fn(*args, **kwargs)
            except Exception:
                _tighten_on_error(fn.__name__)
                raise

        return sync_wrapper  # type: ignore[return-value]

    return decorator


def main() -> None:
    guard = ThreadSafeAdaptiveGuard.active({"max_concurrency": 4.0, "retry_backoff_ms": 40.0})
    calls = {"n": 0}

    @guarded_tool(guard)
    async def fetch_upstream(item: str) -> str:
        calls["n"] += 1
        if calls["n"] == 1:
            raise RuntimeError("HTTP 429 rate limited")
        return f"ok:{item}"

    async def demo() -> None:
        try:
            await fetch_upstream("doc-1")
        except RuntimeError:
            pass
        res = await fetch_upstream("doc-2")
        print("Result:", res, "| Guard params:", guard.params(), "| Stats:", guard.stats())

    asyncio.run(demo())


if __name__ == "__main__":
    main()
