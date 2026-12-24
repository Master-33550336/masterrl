import json
import os
import subprocess
import sys
import zipfile
from datetime import UTC, datetime, timedelta
from pathlib import Path

import pytest
import record
from matrix import BUNDLES, fetch, matrix, verified_records

NOW = datetime(2026, 12, 1, tzinfo=UTC)


def test_signature_and_demotion(tmp_path: Path):
    private, public = tmp_path / "key", tmp_path / "pub"
    subprocess.run(["openssl", "genrsa", "-out", private, "2048"], check=True)
    subprocess.run(["openssl", "rsa", "-in", private, "-pubout", "-out", public], check=True)
    cell = matrix(BUNDLES, [], NOW)[0]
    assert cell.pop("label") == "Estimated"
    record = dict(
        cell,
        suite="TC7",
        at=NOW.isoformat(),
        passed=True,
        run="https://github.com/Master-33550336/masterrl/actions/runs/1234",
    )
    path = tmp_path / "run.json"
    path.write_text(json.dumps(record), encoding="utf-8")
    subprocess.run(
        ["openssl", "dgst", "-sha256", "-sign", private, "-out", path.with_suffix(".sig"), path],
        check=True,
    )
    rows = verified_records(tmp_path, public)
    assert matrix(BUNDLES, rows, NOW)[0]["label"] == "Verified"
    for when in (NOW + timedelta(days=14), NOW - timedelta(seconds=1)):
        assert matrix(BUNDLES, rows, when)[0]["label"] == "Estimated"
    for edit in ({"passed": False}, {"version": "old"}, {"bundle_sha256": "wrong"}):
        assert matrix(BUNDLES, [{**record, **edit}], NOW)[0]["label"] == "Estimated"
    assert matrix(BUNDLES, [*rows, dict(record, passed=False)], NOW)[0]["label"] == "Estimated"
    path.write_text("{}", encoding="utf-8")
    with pytest.raises(subprocess.CalledProcessError):
        verified_records(tmp_path, public)


def test_cli_checks_signed_records_using_ci_key(tmp_path):
    public = tmp_path / "public.pem"
    key = tmp_path / "private.pem"
    subprocess.run(["openssl", "genrsa", "-out", key, "2048"], check=True)
    subprocess.run(["openssl", "rsa", "-in", key, "-pubout", "-out", public], check=True)
    cell = matrix(BUNDLES, [], NOW)[0]
    record = dict(
        cell,
        suite="TC7",
        at=datetime.now(UTC).isoformat(),
        passed=True,
        run="https://github.com/Master-33550336/masterrl/actions/runs/321",
    )
    path = tmp_path / "test.json"
    output = tmp_path / "matrix.yaml"
    cmd = [
        sys.executable,
        str(Path(__file__).with_name("matrix.py")),
        "--records",
        str(tmp_path),
        "--output",
        str(output),
    ]
    env = {**os.environ, "MRL_TC7_PUBLIC_KEY": public.read_text()}
    for passed in (True, False):
        record["passed"] = passed
        path.write_text(json.dumps(record))
        subprocess.run(
            ["openssl", "dgst", "-sha256", "-sign", key, "-out", path.with_suffix(".sig"), path],
            check=True,
        )
        subprocess.run(cmd, check=True, env=env)
        subprocess.run([*cmd, "--check"], check=True, env=env)
        assert json.loads(output.read_text())[0]["label"] == ("Verified" if passed else "Estimated")
    path.write_text("{}")
    assert subprocess.run(cmd, check=False, env=env, capture_output=True).returncode != 0


def keys(tmp_path: Path) -> tuple[Path, Path]:
    private, public = tmp_path / "private.pem", tmp_path / "public.pem"
    subprocess.run(["openssl", "genrsa", "-out", private, "2048"], check=True)
    subprocess.run(["openssl", "rsa", "-in", private, "-pubout", "-out", public], check=True)
    return private, public


def test_ci_records_are_signed_and_owner_runs_never_count(tmp_path, monkeypatch):
    private, public = keys(tmp_path)
    out = tmp_path / "out"
    cli = ["--engine", "trl", "--algorithm", "sft", "--hardware", "cpu", "--out", str(out)]
    monkeypatch.delenv("MRL_TC7_SIGNING_KEY", raising=False)
    with pytest.raises(SystemExit):
        record.main([*cli, "--passed", "true"])
    monkeypatch.setenv("MRL_TC7_SIGNING_KEY", private.read_text())
    monkeypatch.setenv("GITHUB_SERVER_URL", "https://github.com")
    monkeypatch.setenv("GITHUB_REPOSITORY", "someone/fork")
    monkeypatch.setenv("GITHUB_RUN_ID", "77")
    with pytest.raises(SystemExit):
        record.main([*cli, "--passed", "true"])  # not a run of this repository
    monkeypatch.setenv("GITHUB_REPOSITORY", "Master-33550336/masterrl")
    record.main([*cli, "--passed", "true"])
    rows = verified_records(out, public)
    now = datetime.now(UTC)
    cells = {(c["engine"], c["algorithm"], c["hardware"]): c for c in matrix(BUNDLES, rows, now)}
    assert cells["trl", "sft", "cpu"]["label"] == "Verified"
    assert cells["trl", "sft", "cpu"]["run"].endswith("/actions/runs/77")
    assert cells["trl", "dpo", "cpu"]["label"] == "Estimated"

    # The same cell from an owner's machine: unsigned, marked, and ignored by the matrix.
    owner = tmp_path / "owner"
    for passed in ("true", "false"):
        record.main([*cli[:-1], str(owner), "--passed", passed, "--owner-run", "session-1"])
    row = json.loads((owner / "trl-sft-cpu.json").read_text())
    assert row["attestation"] == "owner-run"
    assert row["run"] == "owner-run:session-1"
    assert not (owner / "trl-sft-cpu.sig").exists()
    assert verified_records(owner, None) == []
    with pytest.raises(SystemExit):
        record.main([*cli[:2], "no-such-engine", *cli[2:], "--passed", "true"])


def test_fetch_takes_unexpired_main_artifacts_only(tmp_path):
    arts = tmp_path / "arts"
    arts.mkdir()
    for art in (1, 2, 3):
        with zipfile.ZipFile(arts / f"{art}.zip", "w") as z:
            z.writestr("trl-sft-cpu.json", f"{art}")
            z.writestr("trl-sft-cpu.sig", "sig")
            z.writestr("../escape.json", "no")
    listing = {
        "artifacts": [
            {"id": 1, "expired": False, "workflow_run": {"head_branch": "main"}},
            {"id": 2, "expired": True, "workflow_run": {"head_branch": "main"}},
            {"id": 3, "expired": False, "workflow_run": {"head_branch": "feature"}},
        ]
    }
    (arts / "list.json").write_text(json.dumps(listing))
    gh = tmp_path / "gh"
    gh.write_text(
        f'#!/bin/sh\ncase "$2" in\n*/zip) id=${{2%/zip}}; cat {arts}/${{id##*/}}.zip ;;\n'
        f"*) cat {arts}/list.json ;;\nesac\n"
    )
    gh.chmod(0o755)
    out = tmp_path / "records"
    out.mkdir()
    fetch(out, gh=str(gh))
    assert sorted(p.name for p in out.iterdir()) == ["1-trl-sft-cpu.json", "1-trl-sft-cpu.sig"]
