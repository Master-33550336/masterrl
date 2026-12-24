"""The Doc 06 §2.4 rollout archive the RL engines stage for the agent to upload."""

import hashlib
import os
from pathlib import Path
from types import SimpleNamespace
from typing import Any

import pyarrow.parquet as pq
import pytest

from mrl_runtime.redact import Redactor
from mrl_runtime.rewards_client import RewardOutcome, Sample
from mrl_runtime.rl import archive
from mrl_runtime.rl.archive import RolloutArchive, sampled

SECRET = "canary-" + os.urandom(8).hex()  # built at runtime: no secret-like literal


def _outcome(value: float, status: str = "OK") -> RewardOutcome:
    return RewardOutcome("", value, "SCORED", {"c": value}, {"c": status}, {}, ())


def _stage(staging: Path, batch_no: int, completions: list[str]) -> Any:
    samples = [Sample(f"p{i}", c, group_id=f"g{i // 2}") for i, c in enumerate(completions)]
    outcomes = [_outcome(float(i)) for i in range(len(samples))]
    store = RolloutArchive(staging, "run_1", Redactor([SECRET], from_env=False))
    return store.stage(samples, outcomes, policy_version=5, batch_no=batch_no)


def test_early_batches_archive_every_sample_with_secrets_masked(tmp_path: Path) -> None:
    staged = _stage(tmp_path, 3, ["c0", f"key {SECRET}", "c2", "c3"])
    path = tmp_path / "rollouts" / "5" / "3.parquet"
    assert staged.policy_version == 5
    assert staged.size == path.stat().st_size
    assert staged.sha256 == hashlib.sha256(path.read_bytes()).hexdigest()
    rows = pq.read_table(path).to_pylist()
    assert [r["sample_id"] for r in rows] == ["3:0", "3:1", "3:2", "3:3"]
    assert SECRET not in rows[1]["completion"]
    assert rows[1]["completion"].startswith("key ")
    assert rows[1]["components"] == [("c", 1.0)]
    assert rows[1]["status"] == "OK"
    assert [p.name for p in path.parent.iterdir()] == ["3.parquet"]  # no temp file left


def test_a_staged_archive_is_never_replaced(tmp_path: Path) -> None:
    assert _stage(tmp_path, 3, ["a"]) == _stage(tmp_path, 3, ["a"])
    with pytest.raises(ValueError, match="different archive"):
        _stage(tmp_path, 3, ["b"])


def test_an_archive_over_64_mib_is_refused(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(archive, "MAX_BYTES", 10)
    with pytest.raises(ValueError, match="64 MiB"):
        _stage(tmp_path, 3, ["a"])
    assert not (tmp_path / "rollouts" / "5" / "3.parquet").exists()


def test_a_drive_without_hard_links_still_stages(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    def refuse(self: Path, target: Path) -> None:
        raise OSError(1, "Operation not permitted")

    monkeypatch.setattr(Path, "hardlink_to", refuse)
    staged = _stage(tmp_path, 3, ["a"])
    path = tmp_path / "rollouts" / "5" / "3.parquet"
    assert staged.size == path.stat().st_size
    assert [p.name for p in path.parent.iterdir()] == ["3.parquet"]
    assert _stage(tmp_path, 3, ["a"]) == staged
    with pytest.raises(ValueError, match="different archive"):
        _stage(tmp_path, 3, ["b"])


def test_a_write_error_becomes_a_warning_not_a_crash(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    def full(*_: object, **__: object) -> None:
        raise OSError(28, "No space left on device")

    monkeypatch.setattr("pyarrow.parquet.write_table", full)
    with pytest.raises(ValueError, match="could not be written"):
        _stage(tmp_path, 3, ["a"])


def test_later_batches_keep_tails_failures_and_a_stable_two_percent() -> None:
    rows = [
        {"sample_id": f"51:{i}", "reward_total": float(i), "status": "ERROR" if i == 500 else "OK"}
        for i in range(1000)
    ]
    chosen = {r["sample_id"] for r in sampled(rows, batch_no=51, run_id="run_1")}
    assert {f"51:{i}" for i in (*range(10), *range(990, 1000), 500)} <= chosen
    assert 10 < len(chosen) - 21 < 45  # about 2% uniform on top
    other = {r["sample_id"] for r in sampled(rows, batch_no=51, run_id="run_2")}
    assert other != chosen  # the uniform part depends on the run
    assert len(sampled(rows, batch_no=50, run_id="run_1")) == 1000


@pytest.mark.parametrize("allowed", [True, False, None, "true"])
def test_only_an_allowed_job_archives(tmp_path: Path, allowed: object) -> None:
    raw = {} if allowed is None else {"rollout_archive_allowed": allowed}
    ctx = SimpleNamespace(config=SimpleNamespace(raw=raw), staging_dir=tmp_path, run_id="run_1")
    store = RolloutArchive.from_job(ctx)  # type: ignore[arg-type]
    assert (store is not None) == (allowed is True)
