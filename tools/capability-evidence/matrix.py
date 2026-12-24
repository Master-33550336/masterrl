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
# One artifact per CI job that runs TC7 on a real cell, and the workflow that may upload it.
ARTIFACTS = {
    "capability-evidence-trl-cpu": ".github/workflows/ci-trl.yml",
    "capability-evidence-mlx-apple": ".github/workflows/ci-mac.yml",
}
# Fork PRs can upload artifacts with these names too; only trusted main runs count.
EVENTS = {"push", "schedule", "workflow_dispatch"}
PAGE = 100


def warn(message: str) -> None:
    print(f"::warning::{message}", flush=True)


def verified_records(
    folder: Path, public_key: Path | None, runs: dict[str, str] | None = None
) -> list[dict]:
    """Only the protected CI signing key can attest a run. Sign the exact JSON bytes.

    A record that fails a check is skipped with a warning, so one bad artifact (or a key
    rotation) only leaves its cell Estimated. With `runs` (file name -> run URL from
    `fetch`), a record must name the run that uploaded it.
    """
    rows = []
    for file in sorted(folder.glob("*.json")):
        data = file.read_bytes()
        try:
            row = json.loads(data)
        except ValueError:
            warn(f"skipped evidence {file.name}: not JSON")
            continue
        if row.get("attestation") == "owner-run":
            # Owner-run hardware evidence is unsigned and does not count (ADR draft, GC-2).
            continue
        if not public_key:
            warn(f"skipped evidence {file.name}: no CI public key (MRL_TC7_PUBLIC_KEY)")
            continue
        checked = subprocess.run(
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
            check=False,
            capture_output=True,
        )
        if checked.returncode != 0:
            warn(f"skipped evidence {file.name}: bad or missing signature")
            continue
        run = row.get("run")
        if row.get("suite") != "TC7" or not isinstance(run, str) or not RUN.fullmatch(run):
            warn(f"skipped evidence {file.name}: not a TC7 record of a CI run")
            continue
        if runs is not None and runs.get(file.name) != run:
            warn(f"skipped evidence {file.name}: names another run than the one that uploaded it")
            continue
        rows.append(row)
    return rows


def gh_json(gh: str, endpoint: str) -> dict:
    out = subprocess.run([gh, "api", endpoint], check=True, capture_output=True).stdout
    return json.loads(out)


def fetch(folder: Path, gh: str = "gh") -> dict[str, str]:
    """Unpack the unexpired evidence artifacts of trusted main runs into `folder`.

    Trusted: a push, schedule or dispatch run on main of this repository's ci-trl or
    ci-mac workflow. Returns each record file name and the URL of the run that made it.
    """
    repo_id = gh_json(gh, f"repos/{REPO}")["id"]
    runs: dict[str, str] = {}
    for name, workflow in ARTIFACTS.items():
        page = 1
        while True:
            endpoint = f"repos/{REPO}/actions/artifacts?name={name}&per_page={PAGE}&page={page}"
            listed = gh_json(gh, endpoint)["artifacts"]
            for art in listed:
                origin = art.get("workflow_run") or {}
                if (
                    art["expired"]
                    or origin.get("head_repository_id") != repo_id
                    or origin.get("head_branch") != "main"
                ):
                    continue
                run = gh_json(gh, f"repos/{REPO}/actions/runs/{origin['id']}")
                if (
                    run.get("event") not in EVENTS
                    or run.get("path") != workflow
                    or run.get("head_branch") != "main"
                    or (run.get("head_repository") or {}).get("id") != repo_id
                ):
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
                            target = f"{art['id']}-{member}"
                            (folder / target).write_bytes(z.read(member))
                            runs[target] = run["html_url"]
                archive.unlink()
            if len(listed) < PAGE:
                break
            page += 1
    return runs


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
        runs = None
        if args.from_actions:
            args.records = Path(tmp) / "records"
            args.records.mkdir()
            runs = fetch(args.records)
        evidence = verified_records(args.records, key, runs)
    content = json.dumps(matrix(BUNDLES, evidence, datetime.now(UTC)), indent=2) + "\n"
    if args.check:
        if args.output.read_text(encoding="utf-8") != content:
            raise SystemExit("Run tools/capability-evidence/matrix.py to refresh the matrix.")
    else:
        args.output.write_text(content, encoding="utf-8")
