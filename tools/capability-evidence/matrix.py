"""Generate support-matrix.yaml (JSON subset of YAML) from bundles and CI records.

Records come from `--records DIR`, or with `--from-actions` from the signed
`capability-evidence-*` artifacts that ci-trl and ci-mac upload on main (needs `gh` and
GH_TOKEN) plus the owner-signed records committed in `owner-records/`. The site build runs
it that way; the committed file has no records.

Two keys can attest a cell (ADR draft ADR-D-CI-1, option 3):
- the CI key (MRL_TC7_PUBLIC_KEY): a TC7 record of a GitHub Actions run of this repo;
- the owner key (repository variable MRL_OWNER_EVIDENCE_PUBLIC_KEY): a `gpu-session` record
  with `"signed_by": "owner"` and a session id instead of a run URL.
The owner key is never read from the checkout: a PR could swap a committed key together with
records signed by it. `--owner-public-key` is for local previews and refused with
`--from-actions`.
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
SESSION = re.compile(r"[\w.-]{1,100}")
HERE = Path(__file__).resolve().parent
OWNER_RECORDS = HERE / "owner-records"
# The site links an owner cell to its committed record.
OWNER_URL = f"https://github.com/{REPO}/blob/main/tools/capability-evidence/owner-records/"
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
    folder: Path,
    public_key: Path | None,
    runs: dict[str, str] | None = None,
    owner_key: Path | None = None,
) -> list[dict]:
    """Only the protected CI key or the owner's key can attest a record. Sign the exact bytes.

    A record that fails a check is skipped with a warning, so one bad artifact (or a key
    rotation) only leaves its cell Estimated. With `runs` (file name -> run URL from
    `fetch`), a CI record must name the run that uploaded it. A record names its key with
    `signed_by` ("owner"); CI records leave it out.
    """
    rows = []
    for file in sorted(folder.glob("*.json")):
        data = file.read_bytes()
        try:
            row = json.loads(data)
        except ValueError:
            warn(f"skipped evidence {file.name}: not JSON")
            continue
        owner = isinstance(row, dict) and row.get("signed_by") == "owner"
        key = owner_key if owner else public_key
        if not key:
            which = "owner public key (MRL_OWNER_EVIDENCE_PUBLIC_KEY)" if owner else "CI public key"
            warn(f"skipped evidence {file.name}: no {which}")
            continue
        checked = subprocess.run(
            [
                "openssl",
                "dgst",
                "-sha256",
                "-verify",
                str(key),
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
        if owner:
            session = row.get("session")
            if (
                row.get("suite") != "gpu-session"
                or "run" in row
                or not isinstance(session, str)
                or not SESSION.fullmatch(session)
            ):
                warn(f"skipped evidence {file.name}: not an owner gpu-session record")
                continue
            rows.append(dict(row, run=OWNER_URL + file.name))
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
                    (datetime.fromisoformat(r["at"]), r["passed"] is not True, r)
                    for r in records
                    if all(r[k] == v for k, v in key.items())
                ]
                cell = {**key, "label": "Estimated"}
                if matching:
                    when, failed, r = max(matching, key=lambda m: m[:2])
                    expiry = when + timedelta(days=14)
                    if not failed and when <= now < expiry:
                        cell.update(
                            label="Verified",
                            run=r["run"],
                            expires=expiry.isoformat(),
                            signed_by=r.get("signed_by", "ci"),
                        )
                cells.append(cell)
    return cells


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--public-key", type=Path)
    parser.add_argument("--owner-public-key", type=Path)
    parser.add_argument("--records", type=Path, default=Path(__file__).parent / "records")
    parser.add_argument("--from-actions", action="store_true", help="use CI artifacts")
    parser.add_argument("--output", type=Path, default=OUTPUT)
    args = parser.parse_args()
    if args.from_actions and args.owner_public_key:
        parser.error("--from-actions trusts only MRL_OWNER_EVIDENCE_PUBLIC_KEY")
    with tempfile.TemporaryDirectory() as tmp:
        key = args.public_key
        if key is None and (pem := os.environ.get("MRL_TC7_PUBLIC_KEY")):
            key = Path(tmp) / "tc7.pem"
            key.write_text(pem, encoding="ascii")
        owner = args.owner_public_key
        if owner is None and (pem := os.environ.get("MRL_OWNER_EVIDENCE_PUBLIC_KEY", "").strip()):
            owner = Path(tmp) / "owner.pem"
            owner.write_text(pem + "\n", encoding="ascii")
        if args.from_actions and owner is None:
            print("::notice::owner records ignored: MRL_OWNER_EVIDENCE_PUBLIC_KEY not set")
        runs = None
        evidence = []
        if args.from_actions:
            args.records = Path(tmp) / "records"
            args.records.mkdir()
            runs = fetch(args.records)
            evidence = verified_records(OWNER_RECORDS, None, None, owner)
        evidence += verified_records(args.records, key, runs, owner)
    content = json.dumps(matrix(BUNDLES, evidence, datetime.now(UTC)), indent=2) + "\n"
    if args.check:
        if args.output.read_text(encoding="utf-8") != content:
            raise SystemExit("Run tools/capability-evidence/matrix.py to refresh the matrix.")
    else:
        args.output.write_text(content, encoding="utf-8")
