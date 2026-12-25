"""GB-10: several GPUs on one machine. CPU checks of the launch plumbing; the real
multi-process run needs a machine with several NVIDIA GPUs."""

# pyright: reportMissingImports=false

import logging
import pickle
import signal
import time
from pathlib import Path

import pytest

from mrl_adapter_trl import launch
from mrl_adapter_trl.launch import GROUP_STATE, DistributedSft, local_environment, rank_context
from mrl_adapter_trl.sft import dataset_roles
from mrl_runtime.adapter import Allocation, JobContext, ResolvedConfig
from mrl_runtime.data.adapter import ShardWriter, write_manifest
from mrl_runtime.data.readers import read_records


def _ctx(tmp_path: Path, gpus: tuple[int, ...], parallelism: str = "ddp") -> JobContext:
    return JobContext(
        attempt_id="att",
        run_id="run",
        role_id="trainer",
        primary=True,
        config=ResolvedConfig(
            "sft",
            {"parallelism": parallelism, "precision": "fp32", "update": {"strategy": "full"}},
            {"max_steps": 4, "per_device_train_batch_size": 2},
            {},
            {},
        ),
        staged_paths={},
        resume_from=None,
        allocation=Allocation(gpus, 1, 0, {}),
        staging_dir=tmp_path,
        work_dir=tmp_path,
        scratch_dir=tmp_path,
        dry_run=False,
        smoke_steps=0,
        reward_socket="",
        logger=logging.getLogger(__name__),
    )


def test_local_environment_is_loopback_with_one_rank_per_gpu() -> None:
    env = local_environment(4, "fsdp", 29511)
    assert env["MASTER_ADDR"] == "127.0.0.1"
    assert (env["MASTER_PORT"], env["WORLD_SIZE"], env["LOCAL_WORLD_SIZE"]) == ("29511", "4", "4")
    assert (env["RANK"], env["LOCAL_RANK"], env["ACCELERATE_USE_FSDP"]) == ("0", "0", "true")
    assert "NCCL_SOCKET_IFNAME" not in env
    assert local_environment(2, "ddp", 1)["ACCELERATE_USE_FSDP"] == "false"
    for gpus, strategy in [(1, "ddp"), (17, "ddp"), (2, "single")]:
        with pytest.raises(ValueError, match="DDP or FSDP"):
            local_environment(gpus, strategy, 1)


def test_prepare_on_several_gpus_of_one_machine_needs_no_peers(tmp_path: Path) -> None:
    engine = DistributedSft()
    prepared = engine.prepare(_ctx(tmp_path, (0, 1, 2)))
    assert engine.env["WORLD_SIZE"] == "3"
    assert engine.env["MASTER_ADDR"] == "127.0.0.1"
    assert engine.group == "att/local"
    assert prepared.effective_config["world_size"] == 3
    assert prepared.effective_config["global_batch"] == 2 * 3 * int(
        prepared.effective_config.get("gradient_accumulation_steps", 1)
    )
    # One GPU on one machine is not a group (and a machine group still needs its route).
    with pytest.raises(ValueError, match="one rank"):
        DistributedSft().prepare(_ctx(tmp_path, (0,)))


def test_a_follower_gets_rank_zeros_state_and_ignores_the_cancel_signal(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    engine = DistributedSft()
    ctx = _ctx(tmp_path, (0, 1))
    engine.prepare(ctx)
    state = {k: getattr(engine, k) for k in GROUP_STATE} | {
        "env": engine.env | {"RANK": "1", "LOCAL_RANK": "1"}
    }
    # Spawned processes get their arguments pickled.
    state, ctx = pickle.loads(pickle.dumps((state, ctx)))
    seen: dict[str, object] = {}
    ignored: list[int] = []

    def run(self: DistributedSft, c: JobContext):
        seen.update(env=self.env, group=self.group, attempt=c.attempt_id)
        yield from ()

    monkeypatch.setattr(DistributedSft, "run", run)
    monkeypatch.setattr(signal, "signal", lambda sig, how: ignored.append(sig))
    launch._follow(state, ctx)
    env = seen["env"]
    assert isinstance(env, dict)
    assert (env["RANK"], env["WORLD_SIZE"]) == ("1", "2")
    assert (seen["group"], seen["attempt"]) == ("att/local", "att")
    assert signal.SIGTERM in ignored


def test_each_rank_prepares_its_own_dataset_files(tmp_path: Path, train_file: Path) -> None:
    """Every rank's prepare rewrites the dataset files of a staged `dataset_0` folder in its
    scratch folder; ranks sharing one would read each other's half-written files."""
    folder = tmp_path / "dataset_0"
    writer = ShardWriter(folder)
    records = [r.value for r in read_records(train_file)]
    for record in records:
        writer.add(record, "train")
    write_manifest(folder, "sft.messages.v1", writer.close())
    ctx = _ctx(tmp_path / "scratch", (0, 1, 2))
    ctx.scratch_dir.mkdir()
    ranks = [ctx, rank_context(ctx, 1), rank_context(ctx, 2)]
    paths = [dataset_roles({"dataset_0": folder}, c.scratch_dir)["train"] for c in ranks]
    assert len(set(paths)) == 3
    for path in paths:
        assert len(list(read_records(path))) == len(records)


def test_the_other_ranks_share_one_grace_period() -> None:
    """Stuck ranks are killed after one grace period in all, not one each."""

    class Stuck:
        killed = False

        def join(self, timeout: float) -> None:
            if not self.killed:
                time.sleep(timeout)

        def is_alive(self) -> bool:
            return not self.killed

        def kill(self) -> None:
            self.killed = True

    ranks = [Stuck() for _ in range(7)]
    start = time.monotonic()
    launch._end(ranks, grace=0.2)
    assert all(r.killed for r in ranks)
    assert time.monotonic() - start < 0.6
