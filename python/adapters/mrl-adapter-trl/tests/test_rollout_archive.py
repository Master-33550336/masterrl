"""The TRL trainer stages the Doc 06 §2.4 rollout archive for the agent to upload."""

# pyright: reportMissingImports=false

import hashlib
from pathlib import Path
from typing import Any

import pyarrow.parquet as pq

from mrl_adapter_trl.rl.rewards import Rewards, archive_selection
from mrl_runtime.rewards_client import RewardOutcome, Sample


def _outcome(value: float, status: str = "OK") -> RewardOutcome:
    return RewardOutcome("", value, "SCORED", {"c": value}, {"c": status}, {}, ())


def _rewards(staging: Path | None, batch: int) -> Rewards:
    rewards = Rewards(Any, Any, 2, 8, lambda _: None)  # type: ignore[arg-type]
    rewards.archive_dir, rewards.batch = staging, batch
    return rewards


def test_early_batches_archive_every_sample_and_the_file_matches(tmp_path: Path) -> None:
    samples = [Sample(f"p{i}", f"c{i}", group_id=f"3:{i // 2}") for i in range(4)]
    staged = _rewards(tmp_path, 3)._archive(samples, [_outcome(i) for i in range(4)], 5)
    path = tmp_path / "rollouts" / "5" / "3.parquet"
    assert staged is not None
    assert staged.policy_version == 5
    assert staged.size == path.stat().st_size
    assert staged.sha256 == hashlib.sha256(path.read_bytes()).hexdigest()
    rows = pq.read_table(path).to_pylist()
    assert [r["completion"] for r in rows] == ["c0", "c1", "c2", "c3"]
    assert rows[1]["components"] == [("c", 1.0)]
    assert rows[1]["status"] == "OK"


def test_later_batches_keep_tails_failures_and_a_stable_two_percent() -> None:
    ids = [f"51:{i}" for i in range(1000)]
    rewards: list[float | None] = [float(i) for i in range(1000)]
    not_ok = [i == 500 for i in range(1000)]
    chosen = archive_selection(51, ids, rewards, not_ok)
    assert {*range(10), *range(990, 1000), 500} <= set(chosen)
    assert 10 < len(chosen) - 21 < 45  # about 2% uniform on top
    assert chosen == archive_selection(51, ids, rewards, not_ok)


def test_no_archive_unless_allowed() -> None:
    samples = [Sample("p", "c")]
    assert _rewards(None, 1)._archive(samples, [_outcome(1.0)], 1) is None
