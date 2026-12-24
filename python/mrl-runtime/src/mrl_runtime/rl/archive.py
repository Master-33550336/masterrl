"""The Doc 06 §2.4 rollout archive: pick the evidence, then stage one immutable Parquet file.

    archive = RolloutArchive.from_job(ctx)   # None unless the core allowed archiving
    staged = archive.stage(samples, outcomes, policy_version=v, batch_no=n)
    summary.staged_archive = staged          # the agent uploads rollouts/<v>/<n>.parquet

`stage` raises ValueError when a batch cannot be archived (over 64 MiB, or a different file
already staged for it); engines report that as a warning and train on.
"""

from __future__ import annotations

import filecmp
import hashlib
import importlib
import tempfile
from collections.abc import Sequence
from dataclasses import dataclass, field
from math import ceil, isfinite
from pathlib import Path
from typing import TYPE_CHECKING, Any

from mrl_runtime._generated.mrl.worker.v1 import worker_control_pb2 as pb
from mrl_runtime.redact import Redactor
from mrl_runtime.rewards_client import RewardOutcome, Sample

if TYPE_CHECKING:
    from mrl_runtime.adapter import JobContext

ALL_BATCHES = 50  # every sample of the first 50 batches
MAX_BYTES = 64 << 20  # the agent uploads no larger archive


def _schema(pa: Any) -> Any:
    return pa.schema(
        [
            ("sample_id", pa.string()),
            ("group_id", pa.string()),
            ("batch_no", pa.int64()),
            ("prompt", pa.string()),
            ("completion", pa.string()),
            ("token_count", pa.int64()),
            ("finish_reason", pa.string()),
            ("policy_version", pa.int64()),
            ("reward_total", pa.float64()),
            ("components", pa.map_(pa.string(), pa.float64())),
            ("status", pa.string()),
            ("resolution", pa.string()),
            ("flags", pa.list_(pa.string())),
        ]
    )


def sampled(rows: Sequence[dict[str, Any]], *, batch_no: int, run_id: str) -> list[dict[str, Any]]:
    """All rows of the first 50 batches (numbered from 1); then a 2% uniform sample, the top
    and bottom 1% by reward and every row whose reward status is not OK."""
    if batch_no <= ALL_BATCHES:
        return list(rows)
    ranked = sorted(
        (r for r in rows if r["reward_total"] is not None and isfinite(r["reward_total"])),
        key=lambda r: (r["reward_total"], r["sample_id"]),
    )
    count = ceil(len(ranked) / 100)
    tails: set[str] = {r["sample_id"] for r in ranked[:count] + ranked[-count:]} if count else set()

    def uniform(sample_id: str) -> bool:  # stable, so a resumed attempt picks the same rows
        digest = hashlib.sha256(f"{run_id}\0{batch_no}\0{sample_id}".encode()).digest()
        return int.from_bytes(digest[:8]) < 2**64 // 50

    return [
        r for r in rows if r["status"] != "OK" or r["sample_id"] in tails or uniform(r["sample_id"])
    ]


@dataclass(frozen=True)
class RolloutArchive:
    """One attempt's staging folder and run, once the core allowed archiving its text."""

    staging: Path
    run_id: str
    redactor: Redactor = field(default_factory=Redactor)

    @classmethod
    def from_job(cls, ctx: JobContext) -> RolloutArchive | None:
        if ctx.config.raw.get("rollout_archive_allowed") is not True:
            return None
        return cls(ctx.staging_dir, ctx.run_id)

    def stage(
        self,
        samples: Sequence[Sample],
        outcomes: Sequence[RewardOutcome],
        *,
        policy_version: int,
        batch_no: int,
    ) -> pb.RolloutArchiveStaged | None:
        rows = [
            {
                "sample_id": f"{batch_no}:{i}",
                "group_id": s.group_id,
                "batch_no": batch_no,
                "prompt": self.redactor.text(s.prompt),
                "completion": self.redactor.text(s.completion),
                "token_count": s.completion_token_count,
                "finish_reason": s.finish_reason,
                "policy_version": policy_version,
                "reward_total": o.value,
                "components": dict(o.components),
                "status": o.worst_status,
                "resolution": o.resolution,
                "flags": list(o.flags),
            }
            for i, (s, o) in enumerate(zip(samples, outcomes, strict=True))
        ]
        chosen = sampled(rows, batch_no=batch_no, run_id=self.run_id)
        if not chosen:
            return None
        dest = self.staging / "rollouts" / str(policy_version) / f"{batch_no}.parquet"
        try:
            size = _write(chosen, dest)
            with dest.open("rb") as f:
                sha256 = hashlib.file_digest(f, "sha256").hexdigest()
        except OSError as e:  # evidence only: a full or odd drive must not stop training
            raise ValueError(f"the file could not be written ({e})") from e
        return pb.RolloutArchiveStaged(policy_version=policy_version, size=size, sha256=sha256)


def _write(rows: list[dict[str, Any]], dest: Path) -> int:
    """Stage `rows` at `dest` without ever replacing a file the agent may be uploading."""
    dest.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=dest.parent, suffix=".tmp", delete=False) as tmp:
        path = Path(tmp.name)
    try:
        # pyarrow: imported on first use (heavy native library; it ships no type stubs).
        pa: Any = importlib.import_module("pyarrow")
        pq: Any = importlib.import_module("pyarrow.parquet")
        pq.write_table(pa.Table.from_pylist(rows, schema=_schema(pa)), path)
        size = path.stat().st_size
        if size > MAX_BYTES:
            raise ValueError(f"its archive is {size >> 20} MiB, over the 64 MiB limit")
        try:
            dest.hardlink_to(path)
        except FileExistsError:
            _same(path, dest)
        except OSError:  # no hard links on this drive (FAT, exFAT, some network shares)
            if dest.exists():
                _same(path, dest)
            else:
                Path(path).replace(dest)
    finally:
        path.unlink(missing_ok=True)
    return size


def _same(new: Path, staged: Path) -> None:
    if not filecmp.cmp(new, staged, shallow=False):
        raise ValueError("a different archive is already staged for it")
