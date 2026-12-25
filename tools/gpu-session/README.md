# GPU sessions

Run on laptop day from the checkout root with Node 24. Use an isolated Solo test setup. Set `MRL_SERVER` to its loopback origin and `MRL_SECRET_FILE` to the desktop launch-secret file. Use machine hostnames or node IDs. For aliases set `MRL_NODE_LAPTOP_A` and `MRL_NODE_LAPTOP_B` to the enrolled node IDs.

```sh
just gpu-session --machines laptop-a,laptop-b --suite wave-09
```

- Wave 07 runs M1 on one SSH host. Set MRL_SSH_HOST, MRL_HOST_FINGERPRINT, MRL_REMOTE_CHECKOUT and MRL_VRAM (4 or 6). Follow the prerequisites in tests/gpu/m1/tier_g.py. The SSH hostname must match the selected agent. The isolated agent state and exports are removed on exit.
- Wave 08 on one Apple Silicon Mac runs tests/mac. Build the CLI, server and agent and cache the test model first. With two laptops this is an offline check of M2 results collected per tests/gpu/m2/README.md after DG-20. Set MRL_M2_GPU_RESULTS to the session JSON. Include its original 40-character commit in revision and trainer and rollout IDs in node_ids, in order. Use those IDs or the matching aliases. This mode saves a private copy and reports validation only.
- Wave 09 with two GPUs runs distributed parity and recovery. Set MRL_PROJECT, MRL_MODEL and MRL_DATASET to the approved test IDs. On a single Linux or WSL2 GPU it runs S13. Set MODEL and MRL_VRAM per tests/gpu/s13/README.md.
- Wave 10 first runs the milestone suites, then the soak. On one CUDA laptop (inside Linux or WSL2, from that laptop) it runs M3 (tests/gpu/m3/run_laptop.py) and distillation (tests/gpu/advanced/distillation.py) with the TRL dev environment. Set MODEL, MRL_VRAM (4 or 6), MRL_TEACHER and MRL_TRAIN. With two machines it runs M4: TRL multi-machine training through MasterRL (tests/gpu/distributed/laptops.py); set MRL_PROJECT, MRL_MODEL and MRL_DATASET. Add `--only m3|distillation|m4|soak` to rerun one part. Each step's result is in result.json.
- The Wave 10 soak monitors Solo for seven days. Begin with both GPUs idle. After Link Doctor prompts you, start one long GPU training workload per selected machine or one distributed run across both. The wrapper waits up to 30 minutes for GPU use and records each machine’s job, run, attempt and role. Keep those placements unchanged for the entire soak. A failed or missed sample fails the soak. Keep the desktop open.

Live sessions run Environment Doctor and, for a pair, Link Doctor. Mac and Tier G use the test run’s own peak and timing measurements in summary.json. Select the local host for Mac or S13. Distributed recovery shows the unplug and reconnect prompts in the terminal. The wrapper records versions, peak bytes, results and a filtered log in the main checkout under docs/implementation/evidence/wave-NN/gpu. Keep logs private. P28 records calibration from completed platform runs. The wrapper removes its own temporary files and leaves shared model and environment caches alone.

Signed capability records: each finished suite writes one record per support-matrix cell it trained to `capability/` in the session folder and signs it with your key. Set `MRL_OWNER_EVIDENCE_KEY` to your private key file, kept outside the checkout. Without it no record is written and the session says so. Make the key once:

```sh
mkdir -p ~/.masterrl-keys && openssl genrsa -out ~/.masterrl-keys/evidence.pem 3072
chmod 600 ~/.masterrl-keys/evidence.pem && export MRL_OWNER_EVIDENCE_KEY=~/.masterrl-keys/evidence.pem
openssl rsa -in ~/.masterrl-keys/evidence.pem -pubout
```

Paste the printed public key into the repository variable `MRL_OWNER_EVIDENCE_PUBLIC_KEY` (Settings > Secrets and variables > Actions > Variables). Never commit a key: the site trusts only that variable. To publish results, copy the `.json` and `.sig` files unchanged into `tools/capability-evidence/owner-records/` and open a PR. The site marks those cells Verified for 14 days from the run.

For laptop upgrades, set the same two Solo variables. Run `node tools/upgrade/live.mjs before receipt.json`, update using the installer, and refresh the port. Wait for each run to create and commit a checkpoint after the new core is ready. Then run `node tools/upgrade/live.mjs after receipt.json`. Use a fresh receipt path each time.
