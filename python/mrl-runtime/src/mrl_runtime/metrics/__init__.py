"""MetricsBatch and SampleBatch emitters.

Engine-side metric names map to canonical names through, in order: a declared metric's
`source`, a declared canonical name, an exact `spec.metrics.namespaces` key, the longest
matching namespace prefix. Declared metrics carry their freshness (live, sampled, delayed);
anything else is forwarded as undeclared (Doc 05 §11.6 rule 6).
"""

import sys
from collections.abc import Mapping, Sequence

from mrl_runtime._generated.mrl.worker.v1 import worker_control_pb2 as pb
from mrl_runtime.adapter.events import Metrics, Samples
from mrl_runtime.adapter.manifest import DeclaredMetric
from mrl_runtime.redact import Redactor

try:
    import resource  # Unix only; the runtime runs in WSL2 on Windows
except ImportError:  # pragma: no cover
    resource = None

FRESHNESS: dict[str, pb.MetricKind] = {
    "live": pb.METRIC_KIND_LIVE,
    "sampled": pb.METRIC_KIND_SAMPLED,
    "delayed": pb.METRIC_KIND_DELAYED,
}


class MetricsMapper:
    def __init__(self, declared: Sequence[DeclaredMetric], namespaces: Mapping[str, str]) -> None:
        self._by_name = {m.name: m for m in declared}
        self._by_source = {m.source: m for m in declared if m.source}
        self._namespaces = sorted(namespaces.items(), key=lambda kv: len(kv[0]), reverse=True)
        self.seen: set[str] = set()
        self.undeclared: set[str] = set()

    def canonical(self, engine_name: str) -> tuple[str, DeclaredMetric | None]:
        if engine_name in self._by_source:
            metric = self._by_source[engine_name]
            return metric.name, metric
        name = engine_name
        if name not in self._by_name:
            for key, value in self._namespaces:
                if name == key or name.startswith(key):
                    name = value + name[len(key) :]
                    break
        return name, self._by_name.get(name)

    def batch(self, event: Metrics) -> pb.MetricsBatch:
        out = pb.MetricsBatch()
        for engine_name, value in event.values.items():
            name, declared = self.canonical(engine_name)
            point = out.points.add(
                name=name,
                step=event.step,
                value=float(value),
                split=event.split,
                kind=FRESHNESS[declared.kind] if declared else pb.METRIC_KIND_LIVE,
                undeclared=declared is None,
            )
            point.time.GetCurrentTime()
            self.seen.add(name)
            if declared is None:
                self.undeclared.add(name)
        return out

    def missing_required(self) -> list[str]:
        return sorted(
            m.name for m in self._by_name.values() if m.required and m.name not in self.seen
        )


def add_resource_peaks(batch: pb.MetricsBatch, step: int, phase: str) -> None:
    """Appends this process's memory peaks as `resource/…` points (bytes, Doc 07 §6.10).

    The server keeps the peak per attempt, device and phase (the point's split) in
    `resource_actuals`: `host_rss_peak` for the host, and per reserved GPU (the visible CUDA
    devices, by NVML uuid) what torch allocated and reserved, when the engine already loaded
    torch and used CUDA. Nothing is imported here.
    """
    peaks: dict[str, float] = {}
    if resource is not None:
        rss = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
        peaks["resource/host_rss_peak"] = float(rss if sys.platform == "darwin" else rss * 1024)
    torch = sys.modules.get("torch")
    try:
        if torch is not None and torch.cuda.is_initialized():
            for i in range(torch.cuda.device_count()):
                uuid = getattr(torch.cuda.get_device_properties(i), "uuid", None)
                device = f"/GPU-{uuid}" if uuid else ""
                peaks[f"resource/torch_allocated_peak{device}"] = float(
                    torch.cuda.max_memory_allocated(i)
                )
                peaks[f"resource/torch_reserved_peak{device}"] = float(
                    torch.cuda.max_memory_reserved(i)
                )
    except Exception:  # a sample is never worth failing the run
        pass
    for name, value in peaks.items():
        point = batch.points.add(
            name=name, step=step, value=value, split=phase, kind=pb.METRIC_KIND_LIVE
        )
        point.time.GetCurrentTime()


class SampleEmitter:
    """Redacts samples and splits a step's samples into batches that each fit one message."""

    def __init__(self, redactor: Redactor, max_message_bytes: int) -> None:
        self._redactor = redactor
        self._budget = max_message_bytes * 9 // 10  # leave room for the envelope

    def batches(self, event: Samples) -> list[pb.SampleBatch]:
        out = [pb.SampleBatch(step=event.step)]
        size = out[0].ByteSize()
        for s in event.items:
            sample = pb.Sample(
                sample_id=s.sample_id,
                group_id=s.group_id,
                prompt=self._redactor.text(s.prompt),
                completion=self._redactor.text(s.completion),
                reward_total=s.reward_total,
                reward_components=dict(s.reward_components),
                truncated=s.truncated,
                completion_tokens=s.completion_tokens,
                policy_version=s.policy_version,
            )
            cost = self._fit(sample) + _FIELD_OVERHEAD
            if out[-1].samples and size + cost > self._budget:
                out.append(pb.SampleBatch(step=event.step))
                size = out[-1].ByteSize()
            out[-1].samples.append(sample)
            size += cost
        return out

    def _fit(self, sample: pb.Sample) -> int:
        """Trims the texts of a sample that alone would exceed one message. Returns its size."""
        if (size := sample.ByteSize()) <= self._budget - 64:  # fits an empty batch
            return size
        keep = self._budget // 4  # bytes each for prompt and completion
        for name in ("prompt", "completion"):
            raw = getattr(sample, name).encode()
            if len(raw) > keep:
                setattr(sample, name, raw[:keep].decode(errors="ignore") + TRIMMED)
        return sample.ByteSize()


TRIMMED = " [trimmed]"
_FIELD_OVERHEAD = 6  # repeated-field tag and length prefix
