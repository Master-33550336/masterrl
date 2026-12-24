"""Sample batches always fit one worker message (no staged overflow file)."""

from mrl_runtime.adapter.events import RolloutSample, Samples
from mrl_runtime.metrics import TRIMMED, SampleEmitter
from mrl_runtime.redact import Redactor

CAP = 64 * 1024


def _emit(*texts: str) -> list:
    items = tuple(RolloutSample(str(i), "p", t, group_id="g") for i, t in enumerate(texts))
    return SampleEmitter(Redactor(from_env=False), CAP).batches(Samples(7, items))


def test_an_oversized_step_is_split_into_batches_that_each_fit() -> None:
    texts = [f"{i:03d}" + "x" * 5000 for i in range(40)]  # ~200 KiB in all
    batches = _emit(*texts)
    assert len(batches) > 1
    assert all(b.ByteSize() <= CAP * 9 // 10 and b.step == 7 for b in batches)
    assert all(not b.overflow_ref for b in batches)
    assert [s.completion for b in batches for s in b.samples] == texts


def test_one_sample_above_the_cap_is_trimmed_not_dropped() -> None:
    (batch,) = _emit("y" * (2 * CAP))
    assert batch.ByteSize() <= CAP * 9 // 10
    assert batch.samples[0].completion.endswith(TRIMMED)


def test_a_small_step_stays_one_batch() -> None:
    (batch,) = _emit("a", "b")
    assert [s.completion for s in batch.samples] == ["a", "b"]
