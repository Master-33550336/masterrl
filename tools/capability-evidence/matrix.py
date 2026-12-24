"""Generate support-matrix.yaml (JSON subset of YAML) from bundles and CI records.

Records come from `--records DIR`, or with `--from-actions` from the signed
`capability-evidence-*` artifacts that ci-trl and ci-mac upload on main (needs `gh` and
GH_TOKEN). The site build runs it that way; the committed file has no records.
"""

import argparse
import hashlib
import json
import os
import re
import subprocess
import tempfile
import zipfile
from datetime import UTC, datetime, timedelta
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BUNDLES = ROOT / "crates/mrl-server/engines/first_party"
OUTPUT = ROOT / "support-matrix.yaml"
REPO = "Master-33550336/masterrl"
RUN = re.compile(r"https://github\.com/Master-33550336/masterrl/actions/runs/[1-9][0-9]*")
# One artifact per CI job that runs TC7 on a real cell (ci-trl.yml, ci-mac.yml).
ARTIFACTS = ("capability-evidence-trl-cpu", "capability-evidence-mlx-apple")


def verified_records(folder: Path, public_key: Path | None) -> list[dict]:
    """Only the protected CI signing key can attest a run. Sign the exact JSON bytes."""
    rows = []
    for file in sorted(folder.glob("*.json")):
        if json.loads(file.read_bytes()).get("attestation") == "owner-run":
            # Owner-run hardware evidence is unsigned and does not count (ADR draft, GC-2).
            continue
        if not public_key:
            raise ValueError("Supply the CI public key to check these records.")
        data = file.read_bytes()
        subprocess.run(
            [
                "openssl",
                "dgst",
                "-sha256",
                "-verify",
                str(public_key),
                "-signature",
                str(file.with_suffix(".sig")),
            ],
            input=data,
            check=True,
            capture_output=True,
        )
        row = json.loads(data)
        if row["suite"] != "TC7" or not RUN.fullmatch(row["run"]):
            raise ValueError(f"Invalid conformance record: {file}")
        rows.append(row)
    return rows


def fetch(folder: Path, gh: str = "gh") -> None:
    """Unpack the unexpired evidence artifacts of main-branch runs into `folder`."""
    for name in ARTIFACTS:
        listed = subprocess.run(
            [gh, "api", f"repos/{REPO}/actions/artifacts?name={name}&per_page=30"],
            check=True,
            capture_output=True,
        )
        for art in json.loads(listed.stdout)["artifacts"]:
            if art["expired"] or (art.get("workflow_run") or {}).get("head_branch") != "main":
                continue
            data = subprocess.run(
                [gh, "api", f"repos/{REPO}/actions/artifacts/{art['id']}/zip"],
                check=True,
                capture_output=True,
            ).stdout
            archive = folder / f"{art['id']}.zip"
            archive.write_bytes(data)
            with zipfile.ZipFile(archive) as z:
                for member in z.namelist():
                    if re.fullmatch(r"[\w.-]+\.(json|sig)", member):
                        (folder / f"{art['id']}-{member}").write_bytes(z.read(member))
            archive.unlink()


def matrix(bundles: Path, records: list[dict], now: datetime) -> list[dict]:
    """A later failure cancels a pass. Equal timestamps resolve to failure."""
    cells = []
    for file in sorted(bundles.glob("*.json")):
        data = file.read_bytes()
        bundle = json.loads(data)
        if bundle["dev_only"] or bundle["kind"] != "engine":
            continue
        doc = bundle["manifest"]
        meta = doc["metadata"]
        for method in doc["spec"]["algorithms"]:
            for hardware in sorted(doc["spec"]["hardware"]["accelerators"]):
                key = {
                    "engine": meta["name"],
                    "version": meta["version"],
                    "algorithm": method["id"],
                    "hardware": hardware,
                    "bundle_sha256": hashlib.sha256(data).hexdigest(),
                }
                matching = [
                    (datetime.fromisoformat(r["at"]), r["passed"] is not True, r["run"])
                    for r in records
                    if all(r[k] == v for k, v in key.items())
                ]
                cell = {**key, "label": "Estimated"}
                if matching:
                    when, failed, run = max(matching)
                    expiry = when + timedelta(days=14)
                    if not failed and when <= now < expiry:
                        cell.update(label="Verified", run=run, expires=expiry.isoformat())
                cells.append(cell)
    return cells


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--public-key", type=Path)
    parser.add_argument("--records", type=Path, default=Path(__file__).parent / "records")
    parser.add_argument("--from-actions", action="store_true", help="use CI artifacts")
    parser.add_argument("--output", type=Path, default=OUTPUT)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        key = args.public_key
        if key is None and (pem := os.environ.get("MRL_TC7_PUBLIC_KEY")):
            key = Path(tmp) / "tc7.pem"
            key.write_text(pem, encoding="ascii")
        if args.from_actions:
            args.records = Path(tmp) / "records"
            args.records.mkdir()
            fetch(args.records)
        evidence = verified_records(args.records, key)
    content = json.dumps(matrix(BUNDLES, evidence, datetime.now(UTC)), indent=2) + "\n"
    if args.check:
        if args.output.read_text(encoding="utf-8") != content:
            raise SystemExit("Run tools/capability-evidence/matrix.py to refresh the matrix.")
    else:
        args.output.write_text(content, encoding="utf-8")
