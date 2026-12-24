"""Write one TC7 evidence record for a support-matrix cell (engine x version x method x hardware).

CI (default): the run is this GitHub Actions run; the record is signed with the CI key in
MRL_TC7_SIGNING_KEY (PEM), the way matrix.py checks it: `openssl dgst -sha256` over the
exact JSON bytes, written next to it as `.sig`.

Owner-run (`--owner-run SESSION`, used by tools/gpu-session/run.mjs): the same fields, unsigned,
with `"suite": "gpu-session"` and `"attestation": "owner-run"`. matrix.py does not count
these (ADR draft gap-audit-2026-12-24/adr-drafts/ci.md): the cell stays Estimated.
"""

import argparse
import json
import os
import subprocess
import tempfile
from datetime import UTC, datetime
from pathlib import Path

from matrix import BUNDLES, RUN, matrix


def cell(bundles: Path, engine: str, algorithm: str, hardware: str) -> dict:
    for c in matrix(bundles, [], datetime.now(UTC)):
        if (c["engine"], c["algorithm"], c["hardware"]) == (engine, algorithm, hardware):
            del c["label"]
            return c
    raise SystemExit(f"No support-matrix cell {engine} {algorithm} {hardware}.")


def ci_run() -> str:
    env = os.environ
    run = f"{env.get('GITHUB_SERVER_URL')}/{env.get('GITHUB_REPOSITORY')}/actions/runs/"
    run += env.get("GITHUB_RUN_ID", "")
    if not RUN.fullmatch(run):
        raise SystemExit(f"Not a run of this repository's GitHub Actions: {run}")
    return run


def write(row: dict, out: Path, key_pem: str | None) -> Path:
    out.mkdir(parents=True, exist_ok=True)
    path = out / f"{row['engine']}-{row['algorithm']}-{row['hardware']}.json"
    path.write_bytes(json.dumps(row, indent=2).encode() + b"\n")
    if key_pem is not None:
        with tempfile.TemporaryDirectory() as tmp:
            key = Path(tmp) / "key.pem"
            key.touch(mode=0o600)
            key.write_text(key_pem, encoding="ascii")
            sig = path.with_suffix(".sig")
            subprocess.run(
                ["openssl", "dgst", "-sha256", "-sign", key, "-out", sig, path],
                check=True,
                capture_output=True,
            )
    return path


def main(argv: list[str] | None = None) -> Path:
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--engine", required=True)
    p.add_argument("--algorithm", required=True)
    p.add_argument("--hardware", required=True)
    p.add_argument("--passed", choices=("true", "false"), required=True)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--owner-run", metavar="SESSION", help="unsigned owner-run record")
    p.add_argument("--bundles", type=Path, default=BUNDLES, help=argparse.SUPPRESS)
    args = p.parse_args(argv)
    row = {
        **cell(args.bundles, args.engine, args.algorithm, args.hardware),
        "suite": "TC7",
        "at": datetime.now(UTC).isoformat(),
        "passed": args.passed == "true",
    }
    if args.owner_run:
        owner = {"suite": "gpu-session", "attestation": "owner-run"}
        row.update(owner, run=f"owner-run:{args.owner_run}")
        return write(row, args.out, None)
    key = os.environ.get("MRL_TC7_SIGNING_KEY")
    if not key:
        raise SystemExit("Set MRL_TC7_SIGNING_KEY to the CI signing key (PEM).")
    row["run"] = ci_run()
    return write(row, args.out, key)


if __name__ == "__main__":
    print(main())
