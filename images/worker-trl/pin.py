#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.12,<3.13"
# dependencies = ["pyyaml==6.0.3"]
# ///
"""Pin published worker-trl images into the TRL manifest (container mode, ADR draft "container").

The release workflow builds the images on main, pushes them and runs this with their digests.
It writes the fragment mrl-engine.d/images.yaml: one `oci` environment per image, a twin of the
manifest's uv environment for the same hardware, with the image digest and the hash of the lock
the image was installed from. Commit that file with a TRL version bump (a pin changes the
manifest). `just gen` refuses a pin whose lock no longer matches (tools/gen/engines.py).

Usage: pin.py --cpu <registry/repo@sha256:...> --gpu <registry/repo@sha256:...> [--out FILE]
"""

import argparse
import hashlib
import json
import re
from pathlib import Path

import yaml

ADAPTER = Path(__file__).resolve().parents[2] / "python/adapters/mrl-adapter-trl"
MANIFEST = ADAPTER / "src/mrl_adapter_trl/mrl-engine.yaml"
OUT = MANIFEST.parent / "mrl-engine.d/images.yaml"
# Image variant -> (the uv environment it mirrors, the lock the Dockerfile installs).
VARIANTS = {"gpu": ("cuda13-uv", "uv.lock"), "cpu": ("cpu-uv", "runtimes/trainer.lock")}
PINNED = re.compile(r"^[a-z0-9][a-z0-9._/:-]*@sha256:[0-9a-f]{64}$")


def fragment(images: dict[str, str]) -> str:
    base = yaml.safe_load(MANIFEST.read_text(encoding="utf-8"))
    by_id = {e["id"]: e for e in base["spec"]["runtime"]["environments"]}
    envs, runtimes = [], []
    for variant, image in images.items():
        if not PINNED.match(image):
            raise SystemExit(f"{variant}: {image!r} is not registry/repo@sha256:<64 hex>")
        twin_id, lock = VARIANTS[variant]
        twin = by_id[twin_id]
        env_id = twin_id.removesuffix("-uv") + "-oci"
        envs.append(
            {
                "id": env_id,
                "kind": "oci",
                "image": image,
                "lockfile": lock,
                "lockSha256": hashlib.sha256((ADAPTER / lock).read_bytes()).hexdigest(),
                **{k: twin[k] for k in ("python", "platform", "accelerator", "mrlRuntime")},
            }
        )
        runtimes.append({"role": "trainer", "runtime_ref": env_id})
    doc = {"spec": {"runtime": {"environments": envs}, "runtimes": runtimes}}
    return (
        "# Container mode: published worker-trl images, written by images/worker-trl/pin.py.\n"
        "# Do not edit by hand; commit with a TRL version bump. JSON is valid YAML.\n"
        + json.dumps(doc, indent=2)
        + "\n"
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cpu", required=True)
    parser.add_argument("--gpu", required=True)
    parser.add_argument("--out", type=Path, default=OUT)
    args = parser.parse_args()
    args.out.write_text(fragment({"gpu": args.gpu, "cpu": args.cpu}), encoding="utf-8")
    print(f"pin: wrote {args.out}")
