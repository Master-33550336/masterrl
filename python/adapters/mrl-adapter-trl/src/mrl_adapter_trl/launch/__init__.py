"""TRL/Accelerate training groups: one agent-supervised worker per machine with one GPU each,
or one worker on one machine whose rank 0 starts one process per extra GPU."""

# pyright: reportMissingImports=false

import multiprocessing
import os
import shutil
import signal
import socket
import time
from collections.abc import Iterator
from dataclasses import replace
from datetime import timedelta
from ipaddress import ip_address
from pathlib import Path
from typing import Any

from mrl_adapter_trl.common import detect_device
from mrl_adapter_trl.failures import ConfigError
from mrl_adapter_trl.rl import installed_manifest
from mrl_adapter_trl.sft import TrlSftEngine, _precision
from mrl_runtime.adapter import (
    Allocation,
    CheckpointReady,
    EngineEvent,
    EngineManifest,
    EngineWarning,
    Issue,
    JobContext,
    PreparedJob,
    Progress,
    ValidationReport,
    ValidationRequest,
)
from mrl_runtime.checkpoint.sharded import MAX_RANKS, materialize, seal

INVALID = "MRL-VAL-003"
RNG_LIMIT = 1 << 20


def manifest() -> EngineManifest:
    """Installed worker entry point. Preserve TRL's metrics and checkpoint identity."""
    return replace(
        installed_manifest(),
        entrypoint="mrl_adapter_trl.launch:DistributedSft",
    )


def environment(allocation: Allocation, strategy: str) -> dict[str, str]:
    """Translate only the scheduler's measured route and rank into Accelerate settings."""
    endpoints = allocation.role_endpoints
    rank, world = allocation.node_rank, allocation.world_size
    if not 2 <= world <= MAX_RANKS or not 0 <= rank < world:
        raise ValueError("Each machine must have one rank in the training group.")
    host = ip_address(endpoints.get("master_addr", ""))
    port = int(endpoints.get("master_port", "0"))
    if host.is_unspecified or host.is_multicast or not 1024 <= port <= 65535:
        raise ValueError("Use the address and port tested by Link Doctor.")
    cpu = not allocation.gpu_indices
    if len(allocation.gpu_indices) > 1 or strategy not in (("ddp",) if cpu else ("ddp", "fsdp")):
        raise ValueError("Choose DDP on CPU or DDP or FSDP on one NVIDIA GPU per machine.")
    env = {
        "MASTER_ADDR": str(host),
        "MASTER_PORT": str(port),
        "RANK": str(rank),
        "WORLD_SIZE": str(world),
        "LOCAL_RANK": "0",
        "LOCAL_WORLD_SIZE": "1",
        "ACCELERATE_USE_CPU": str(cpu).lower(),
        "ACCELERATE_USE_FSDP": str(strategy == "fsdp").lower(),
        "ACCELERATE_USE_DEEPSPEED": "false",
    }
    if not cpu:
        interface = endpoints.get("interface") or os.environ.get("MRL_SOCKET_IFNAME", "")
        if interface not in {name for _, name in socket.if_nameindex()}:
            raise ValueError("Choose the local network interface tested by Link Doctor.")
        env.update(
            NCCL_SOCKET_IFNAME=f"={interface}",
            NCCL_IB_DISABLE="1",
            NCCL_NET="Socket",
            TORCH_NCCL_ASYNC_ERROR_HANDLING="1",
        )
    return env | _fsdp(strategy)


def _fsdp(strategy: str) -> dict[str, str]:
    if strategy != "fsdp":
        return {}
    return {
        "FSDP_VERSION": "1",
        "FSDP_SHARDING_STRATEGY": "FULL_SHARD",
        "FSDP_AUTO_WRAP_POLICY": "TRANSFORMER_BASED_WRAP",
        "FSDP_STATE_DICT_TYPE": "FULL_STATE_DICT",
        "FSDP_USE_ORIG_PARAMS": "true",
    }


def local_environment(gpus: int, strategy: str, port: int) -> dict[str, str]:
    """Several GPUs of one machine: rank 0 here, one process per other GPU, on loopback."""
    if not 2 <= gpus <= MAX_RANKS or strategy not in ("ddp", "fsdp"):
        raise ValueError("Choose DDP or FSDP for several GPUs on one machine.")
    env = {
        "MASTER_ADDR": "127.0.0.1",
        "MASTER_PORT": str(port),
        "RANK": "0",
        "WORLD_SIZE": str(gpus),
        "LOCAL_RANK": "0",
        "LOCAL_WORLD_SIZE": str(gpus),
        "ACCELERATE_USE_CPU": "false",
        "ACCELERATE_USE_FSDP": str(strategy == "fsdp").lower(),
        "ACCELERATE_USE_DEEPSPEED": "false",
        "TORCH_NCCL_ASYNC_ERROR_HANDLING": "1",
    }
    return env | _fsdp(strategy)


def _free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


# What a spawned rank needs from rank 0's prepare (all picklable).
GROUP_STATE = ("strategy", "env", "group", "timeout", "resume")


def _follow(state: dict[str, Any], ctx: JobContext) -> None:
    """A spawned rank > 0 on the same machine: train in step with rank 0, report nothing.

    The agent signals the whole process tree on cancel. Rank 0 handles it (pause, checkpoint)
    and the shared step-end vote stops every rank, so this one ignores the signal; a kill
    still ends it, and a lost rank 0 ends it through the group timeout."""
    for sig in (signal.SIGTERM, signal.SIGINT):
        signal.signal(sig, signal.SIG_IGN)
    engine = DistributedSft()
    engine.__dict__.update(state)
    for _ in engine.run(ctx):
        pass


def _collect_rng(folder: Path, rank: int, world: int, device: Any, *, shared: bool) -> None:
    """Transfer bounded opaque bytes. Object collectives would unpickle peer input.
    `shared`: one machine, one folder; every rank saved its own file there already."""
    import torch  # noqa: PLC0415
    import torch.distributed as dist  # noqa: PLC0415

    if shared:
        dist.barrier()
        return

    path = folder / f"rng_state_{rank}.pth"
    if path.is_symlink() or not path.is_file() or not 0 < path.stat().st_size <= RNG_LIMIT:
        raise ValueError("A machine did not save a valid random state.")
    raw = bytearray(path.read_bytes())
    size = torch.tensor([len(raw)], dtype=torch.int64, device=device)
    sizes = [torch.empty_like(size) for _ in range(world)]
    dist.all_gather(sizes, size)
    lengths = [int(s.item()) for s in sizes]
    if not 1 <= min(lengths) <= max(lengths) <= RNG_LIMIT:
        raise ValueError("A machine reported an invalid random state size.")
    data = torch.zeros(max(lengths), dtype=torch.uint8, device=device)
    data[: len(raw)] = torch.frombuffer(raw, dtype=torch.uint8)
    gathered = [torch.empty_like(data) for _ in range(world)] if rank == 0 else None
    dist.gather(data, gathered, dst=0)
    if gathered is not None:
        for peer in range(1, world):
            with (folder / f"rng_state_{peer}.pth").open("xb") as out:
                out.write(gathered[peer][: lengths[peer]].cpu().numpy().tobytes())


def _check(followers: list[Any]) -> None:
    if any(p.exitcode != 0 for p in followers):
        raise RuntimeError("A training process for one of the GPUs failed.")


def _end(followers: list[Any], grace: float = 30.0) -> None:
    """Wait up to `grace` in all for the other ranks; stop any still running (rank 0 failed
    or ended). They ignore SIGTERM (see _follow), so they are killed."""
    end = time.monotonic() + grace
    for p in followers:
        p.join(max(0.0, end - time.monotonic()))
    for p in followers:
        if p.is_alive():
            p.kill()
    for p in followers:
        p.join(5)


def rank_context(ctx: JobContext, rank: int) -> JobContext:
    """A spawned rank's context: its own scratch folder, since each rank's prepare rewrites
    the dataset files there (`dataset_roles`)."""
    scratch = ctx.scratch_dir / f"rank-{rank}"
    scratch.mkdir(exist_ok=True)
    return replace(ctx, scratch_dir=scratch)


class DistributedSft(TrlSftEngine):
    """Defer process-group creation until every agent receives StartAttempt."""

    def validate(self, req: ValidationRequest) -> ValidationReport:
        # The single-node validator expects unsharded files. Verify the entire bundle
        # when preparing a private resume directory, before joining the barrier.
        staged = dict(req.staged_paths)
        staged.pop("resume_from", None)
        report = super().validate(replace(req, staged_paths=staged))
        settings, _ = self._settings(req.config)
        if req.config.algorithm != "sft" or (settings and settings.strategy != "full"):
            return ValidationReport((*report.issues, Issue(INVALID, "Choose full SFT.")))
        return report

    def prepare(self, ctx: JobContext) -> PreparedJob:
        self.strategy = str(ctx.config.common.get("parallelism", "ddp"))
        gpus = ctx.allocation.gpu_indices
        if ctx.allocation.world_size == 1 and len(gpus) > 1:
            # One machine: the group lives and dies with this attempt's processes.
            if not ctx.attempt_id:
                raise ValueError("The training group needs an attempt.")
            self.env = local_environment(len(gpus), self.strategy, _free_port())
            self.group = f"{ctx.attempt_id}/local"
            self.timeout = 180
        else:
            self.env = environment(ctx.allocation, self.strategy)
            epoch = int(ctx.allocation.role_endpoints.get("fencing_epoch", "0"))
            if epoch < 1 or not ctx.attempt_id:
                raise ValueError("The training group needs an attempt and a fencing epoch.")
            self.group = f"{ctx.attempt_id}/{epoch}"
            self.timeout = 600 if ctx.allocation.role_endpoints.get("wifi") == "true" else 180
        world = int(self.env["WORLD_SIZE"])
        settings, issues = self._settings(ctx.config)
        if settings is None:
            raise ConfigError(INVALID, issues[0].message)
        self.resume = None
        if ctx.resume_from:
            self.resume = ctx.scratch_dir / "trainer-resume"
            materialize(
                ctx.resume_from,
                self.resume,
                resume=(world, self.strategy),
                fp16=_precision(settings, detect_device()) == "fp16",
            )
        e = settings.engine
        return PreparedJob(
            effective_config={
                **settings.effective(),
                "parallelism": self.strategy,
                "world_size": world,
                "global_batch": e.per_device_train_batch_size
                * e.gradient_accumulation_steps
                * world,
            },
            total_steps=e.max_steps or 0,
        )

    def _join(
        self, ctx: JobContext, rank: int, world: int, *, cuda: bool, spawn: bool
    ) -> list[Any]:
        """Join the process group. With `spawn`, rank 0 of one machine first starts the other
        ranks (spawned: CUDA can't fork); they see the same GPUs (CUDA_VISIBLE_DEVICES from
        the agent) and each uses its own index. Returns the started ranks."""
        import torch.distributed as dist  # noqa: PLC0415

        followers: list[Any] = []
        timeout = timedelta(seconds=self.timeout if cuda else 20)
        try:
            if spawn:
                start = multiprocessing.get_context("spawn")
                for peer in range(1, world):
                    env = self.env | {"RANK": str(peer), "LOCAL_RANK": str(peer)}
                    state = {k: getattr(self, k) for k in GROUP_STATE} | {"env": env}
                    p = start.Process(
                        target=_follow,
                        args=(state, rank_context(ctx, peer)),
                        name=f"mrl-rank-{peer}",
                    )
                    p.start()
                    followers.append(p)
            # A late peer may reach a new listener after the old reservation ends.
            # Namespace every collective bootstrap key before exchanging any tensors.
            store = dist.TCPStore(
                self.env["MASTER_ADDR"],
                int(self.env["MASTER_PORT"]),
                world,
                rank == 0,
                timeout=timeout,
                wait_for_workers=False,
            )
            dist.init_process_group(
                "nccl" if cuda else "gloo",
                store=dist.PrefixStore(self.group, store),
                rank=rank,
                world_size=world,
                timeout=timeout,
            )
        except BaseException:
            _end(followers, 0)
            raise
        return followers

    def run(self, ctx: JobContext) -> Iterator[EngineEvent]:
        import torch  # noqa: PLC0415
        import torch.distributed as dist  # noqa: PLC0415
        from accelerate import PartialState  # noqa: PLC0415
        from transformers import TrainerCallback  # noqa: PLC0415

        os.environ.update(self.env)
        rank, world = int(self.env["RANK"]), int(self.env["WORLD_SIZE"])
        one_machine = self.env["LOCAL_WORLD_SIZE"] != "1"
        if rank == 0 and self.timeout == 600:
            yield EngineWarning(
                "Wi-Fi can slow training. Ethernet is recommended. Network timeouts were extended."
            )
        cuda = bool(ctx.allocation.gpu_indices)
        device = torch.device("cuda", int(self.env["LOCAL_RANK"])) if cuda else torch.device("cpu")
        if cuda:
            torch.cuda.set_device(device)
        followers = self._join(ctx, rank, world, cuda=cuda, spawn=one_machine and rank == 0)

        class SyncControl(TrainerCallback):
            def on_step_end(self, args: Any, state: Any, control: Any, **kw: Any) -> None:
                del args, state, kw
                fields = ("should_training_stop", "should_save", "should_log")
                bits = torch.tensor([int(getattr(control, f)) for f in fields], device=device)
                dist.all_reduce(bits, op=dist.ReduceOp.MAX)
                for name, value in zip(fields, bits.tolist(), strict=True):
                    setattr(control, name, bool(value))

        # Accelerate 1.15 passes device_ids even for MULTI_CPU. Torch 2.14
        # then dispatches the Gloo barrier to Metal on Apple hosts.
        wait = PartialState.wait_for_everyone
        if not cuda and torch.backends.mps.is_available():
            PartialState.wait_for_everyone = lambda _self: dist.barrier()
        try:
            local = replace(ctx, resume_from=self.resume)
            super().prepare(local)
            trainer: Any = self._trainer
            if (
                trainer.accelerator.num_processes != world
                or trainer.accelerator.process_index != rank
            ):
                raise RuntimeError("Accelerate did not join the assigned training group.")
            if trainer.is_fsdp_enabled != (self.strategy == "fsdp"):
                raise RuntimeError("Accelerate did not activate the requested strategy.")
            trainer.add_callback(SyncControl())
            for event in super().run(local):
                if isinstance(event, CheckpointReady):
                    _collect_rng(event.path, rank, world, device, shared=one_machine)
                    if rank == 0:
                        # Trainer reserializes defaults and runtime metadata. Keep the original
                        # model config so the server can verify every architecture setting.
                        shutil.copyfile(
                            ctx.staged_paths["model"] / "config.json", event.path / "config.json"
                        )
                        seal(event.path, world, event.step, self.strategy, fp16=trainer.args.fp16)
                        yield event
                    dist.barrier()
                elif rank == 0 or isinstance(event, Progress):
                    yield event
            dist.barrier()
        finally:
            PartialState.wait_for_everyone = wait
            dist.destroy_process_group()
            _end(followers)
        _check(followers)
