"""GB-10: several GPUs on one machine. CPU checks of the launch plumbing; the real
multi-process run needs a machine with several NVIDIA GPUs."""

# pyright: reportMissingImports=false

import logging
import pickle
import signal
from pathlib import Path

import pytest

from mrl_adapter_trl import launch
from mrl_adapter_trl.launch import GROUP_STATE, DistributedSft, local_environment
from mrl_runtime.adapter import Allocation, JobContext, ResolvedConfig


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
