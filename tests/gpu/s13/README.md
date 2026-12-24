# S13 laptop readiness

Run only on laptop day, on a single NVIDIA GPU under Linux or WSL2, through MasterRL (ADR-033). Use an isolated Solo setup whose machine is this laptop and a test project. Stage an approved, full safetensors copy of Qwen2.5-0.5B-Instruct locally. From the checkout root run `just gpu-session --machines <this laptop> --suite wave-09` with `MRL_PROJECT`, `MODEL` and `MRL_VRAM` (4 or 6), or directly:

```sh
uv run --locked python tests/gpu/s13/readiness.py --project "$MRL_PROJECT" --model "$MODEL" --gb 4 --output /tmp/s13-4gb.json
uv run --locked python tests/gpu/s13/readiness.py --plan --gb 4   # the requests only, no server
```

The script imports the folder as a model, uploads the tickets as datasets and trains DPO and a scalar reward model for 100 steps each on this laptop. Both use the matching QLoRA preset and a learning rate of 0.0002. Each run sees 512 training tickets. A separate set of 256 balanced ticket IDs tests the same routing rule.

A DPO win means the correct answer is the likelier one (a MasterRL multiple-choice evaluation). The DPO checkpoint is compared with the base model; the paired 95% bootstrap interval for the gain must lie above zero. The reward model's held-out accuracy (its evaluation split) must beat the majority answer baseline (50%). The script saves both results and exits with an error on a missed threshold. A failed run keeps its failure, the worker traceback (from the agent's `jobs/<attempt>/staging/failure/traceback.txt`; set `MRL_AGENT_STATE_DIR` if the agent does not use the default folder) and the log tail in the report, and writes each traceback next to it.
