import io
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
    assert verified_records(tmp_path, public) == []  # bad signature: skipped, not fatal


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
    # A bad signature (or a rotated key) warns and leaves the cell Estimated.
    path.write_text(json.dumps(dict(record, passed=True)))
    checked = subprocess.run(cmd, check=True, env=env, capture_output=True, text=True)
    assert "::warning::skipped evidence test.json: bad or missing signature" in checked.stdout
    assert json.loads(output.read_text())[0]["label"] == "Estimated"


def keys(tmp_path: Path) -> tuple[Path, Path]:
    private, public = tmp_path / "private.pem", tmp_path / "public.pem"
    subprocess.run(["openssl", "genrsa", "-out", private, "2048"], check=True)
    subprocess.run(["openssl", "rsa", "-in", private, "-pubout", "-out", public], check=True)
    return private, public


def test_ci_records_are_signed_and_need_the_ci_key(tmp_path, monkeypatch):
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
    assert "signed_by" not in json.loads((out / "trl-sft-cpu.json").read_text())
    rows = verified_records(out, public)
    now = datetime.now(UTC)
    cells = {(c["engine"], c["algorithm"], c["hardware"]): c for c in matrix(BUNDLES, rows, now)}
    assert cells["trl", "sft", "cpu"]["label"] == "Verified"
    assert cells["trl", "sft", "cpu"]["signed_by"] == "ci"
    assert cells["trl", "sft", "cpu"]["run"].endswith("/actions/runs/77")
    assert cells["trl", "dpo", "cpu"]["label"] == "Estimated"
    # The owner key never stands in for the CI key.
    assert verified_records(out, None, None, public) == []
    with pytest.raises(SystemExit):
        record.main([*cli[:2], "no-such-engine", *cli[2:], "--passed", "true"])


def test_owner_signed_records_verify_with_the_owner_key_only(tmp_path, monkeypatch):
    (tmp_path / "ci").mkdir()
    _, ci_public = keys(tmp_path / "ci")
    private, public = keys(tmp_path)
    out = tmp_path / "owner"
    cli = ["--engine", "trl", "--algorithm", "dpo", "--hardware", "nvidia", "--out", str(out)]
    owner = [*cli, "--owner-run", "session-1"]
    monkeypatch.delenv("MRL_OWNER_EVIDENCE_KEY", raising=False)
    with pytest.raises(SystemExit, match="MRL_OWNER_EVIDENCE_KEY"):
        record.main([*owner, "--passed", "true"])
    inside = record.ROOT / "tools/capability-evidence/test_matrix.py"
    monkeypatch.setenv("MRL_OWNER_EVIDENCE_KEY", str(inside))
    with pytest.raises(SystemExit, match="outside the checkout"):
        record.main([*owner, "--passed", "true"])
    assert not out.exists()
    monkeypatch.setenv("MRL_OWNER_EVIDENCE_KEY", str(private))
    with pytest.raises(SystemExit):
        record.main([*cli, "--owner-run", "../x", "--passed", "true"])
    path = record.main([*owner, "--passed", "true"])
    row = json.loads(path.read_text())
    assert (row["suite"], row["signed_by"], row["session"]) == ("gpu-session", "owner", "session-1")
    assert "run" not in row

    def dpo(cells):
        return next(c for c in cells if (c["algorithm"], c["hardware"]) == ("dpo", "nvidia"))

    def cell(rows, now=None):
        return dpo(matrix(BUNDLES, rows, now or datetime.now(UTC)))

    rows = verified_records(out, ci_public, None, public)
    verified = cell(rows)
    assert (verified["label"], verified["signed_by"]) == ("Verified", "owner")
    assert verified["run"].endswith("/owner-records/trl-dpo-nvidia.json")
    # Same 14-day validity as CI records.
    assert cell(rows, datetime.now(UTC) + timedelta(days=14, seconds=1))["label"] == "Estimated"
    # No owner key, or another key (the CI key, an unknown key): skipped.
    assert verified_records(out, ci_public) == []
    assert verified_records(out, None, None, ci_public) == []
    # Tampered bytes break the signature.
    data = path.read_bytes()
    path.write_bytes(data.replace(b'"passed": true', b'"passed": false'))
    assert verified_records(out, None, None, public) == []
    path.write_bytes(data)


def test_owner_records_must_be_sessions_and_expire_like_ci_records(tmp_path, monkeypatch):
    private, public = keys(tmp_path)
    monkeypatch.setenv("MRL_OWNER_EVIDENCE_KEY", str(private))
    cli = ["--engine", "trl", "--algorithm", "dpo", "--hardware", "nvidia", "--passed", "true"]
    path = record.main([*cli, "--out", str(tmp_path / "owner"), "--owner-run", "s-2"])
    row = json.loads(path.read_text())

    def dpo(cells):
        return next(c for c in cells if (c["algorithm"], c["hardware"]) == ("dpo", "nvidia"))

    # A record the owner key signs must still be an owner session record.
    for edit in (
        {"run": "https://github.com/Master-33550336/masterrl/actions/runs/5"},
        {"suite": "TC7"},
        {"session": "../x"},
    ):
        bad = tmp_path / "bad"
        bad.mkdir(exist_ok=True)
        (bad / "r.json").write_text(json.dumps(dict(row, **edit)))
        subprocess.run(
            ["openssl", "dgst", "-sha256", "-sign", private, "-out", bad / "r.sig", bad / "r.json"],
            check=True,
        )
        assert verified_records(bad, None, None, public) == []
    # CLI: the owner public key comes from the environment.
    output = tmp_path / "matrix.yaml"
    script = str(Path(__file__).with_name("matrix.py"))
    cmd = [sys.executable, script, "--records", str(path.parent), "--output", str(output)]
    env = {**os.environ, "MRL_OWNER_EVIDENCE_PUBLIC_KEY": public.read_text()}
    env.pop("MRL_TC7_PUBLIC_KEY", None)
    subprocess.run(cmd, check=True, env=env)
    assert dpo(json.loads(output.read_text()))["label"] == "Verified"
    # An expired owner record leaves the cell Estimated.
    old = (datetime.now(UTC) - timedelta(days=15)).isoformat()
    path.write_text(json.dumps(dict(row, at=old), indent=2) + "\n")
    subprocess.run(
        ["openssl", "dgst", "-sha256", "-sign", private, "-out", path.with_suffix(".sig"), path],
        check=True,
    )
    subprocess.run(cmd, check=True, env=env)
    assert dpo(json.loads(output.read_text()))["label"] == "Estimated"


REPO_ID = 7
RUN_URL = "https://github.com/Master-33550336/masterrl/actions/runs/{}"


def fake_gh(tmp_path: Path, routes: dict[str, bytes]) -> str:
    """A `gh api ENDPOINT` that serves `routes` and fails on anything else."""
    served = tmp_path / "served"
    served.mkdir()
    table = {}
    for i, (endpoint, body) in enumerate(routes.items()):
        (served / str(i)).write_bytes(body)
        table[endpoint] = str(served / str(i))
    (served / "table.json").write_text(json.dumps(table))
    gh = tmp_path / "gh"
    gh.write_text(
        f"#!{sys.executable}\nimport json, sys\n"
        f"table = json.load(open({str(served / 'table.json')!r}))\n"
        "sys.stdout.buffer.write(open(table[sys.argv[2]], 'rb').read())\n"
    )
    gh.chmod(0o755)
    return str(gh)


def zipped(members: dict[str, bytes]) -> bytes:
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as z:
        for name, data in members.items():
            z.writestr(name, data)
    return buf.getvalue()


def listing(name: str, page: int) -> str:
    return f"repos/Master-33550336/masterrl/actions/artifacts?name={name}&per_page=100&page={page}"


def test_fetch_takes_trusted_main_runs_only_and_pages(tmp_path):
    private, public = keys(tmp_path)
    cell = {k: v for k, v in matrix(BUNDLES, [], NOW)[0].items() if k != "label"}

    def signed(run: int, **edit) -> dict[str, bytes]:
        data = json.dumps(
            dict(cell, suite="TC7", at=NOW.isoformat(), passed=True, run=RUN_URL.format(run)) | edit
        ).encode()
        sig = subprocess.run(
            ["openssl", "dgst", "-sha256", "-sign", private],
            input=data,
            check=True,
            capture_output=True,
        ).stdout
        return {"r.json": data, "r.sig": sig, "../escape.json": b"no"}

    def art(i: int, run: int, *, expired=False, repo=REPO_ID, branch="main") -> dict:
        origin = {"id": run, "head_repository_id": repo, "head_branch": branch}
        return {"id": i, "expired": expired, "workflow_run": origin}

    trl = ".github/workflows/ci-trl.yml"
    runs = {  # run id -> (event, workflow, head repo)
        10: ("push", trl, REPO_ID),
        11: ("schedule", trl, REPO_ID),
        12: ("pull_request", trl, REPO_ID),
        13: ("push", ".github/workflows/other.yml", REPO_ID),
        14: ("push", trl, REPO_ID),
    }
    # Page 1 is full (100 artifacts, all from a fork), so the trusted ones are on page 2.
    fork = [art(1000 + i, 99, repo=8) for i in range(100)]
    page2 = [
        art(1, 10),  # trusted push
        art(2, 11),  # trusted schedule; its record is badly signed
        art(3, 10, expired=True),
        art(4, 12),  # pull_request event
        art(5, 13),  # another workflow
        art(6, 10, branch="feature"),
        art(7, 14),  # trusted run, but the record names run 10
    ]
    routes = {
        "repos/Master-33550336/masterrl": json.dumps({"id": REPO_ID}).encode(),
        listing("capability-evidence-trl-cpu", 1): json.dumps({"artifacts": fork}).encode(),
        listing("capability-evidence-trl-cpu", 2): json.dumps({"artifacts": page2}).encode(),
        listing("capability-evidence-mlx-apple", 1): b'{"artifacts": []}',
    }
    for run, (event, path, repo) in runs.items():
        routes[f"repos/Master-33550336/masterrl/actions/runs/{run}"] = json.dumps(
            {
                "event": event,
                "path": path,
                "head_branch": "main",
                "head_repository": {"id": repo},
                "html_url": RUN_URL.format(run),
            }
        ).encode()
    bad = signed(11)
    bad["r.sig"] = signed(11, passed=False)["r.sig"]
    zips = {1: signed(10), 2: bad, 3: signed(10), 4: signed(12), 5: signed(13), 6: signed(10)}
    zips[7] = signed(10)
    for i, members in zips.items():
        routes[f"repos/Master-33550336/masterrl/actions/artifacts/{i}/zip"] = zipped(members)
    out = tmp_path / "records"
    out.mkdir()
    found = fetch(out, gh=fake_gh(tmp_path, routes))  # fork artifacts are never downloaded
    names = sorted(p.name for p in out.iterdir())
    assert names == [f"{i}-r.{ext}" for i in (1, 2, 7) for ext in ("json", "sig")]
    assert found["1-r.json"] == RUN_URL.format(10)
    rows = verified_records(out, public, found)
    assert [r["run"] for r in rows] == [RUN_URL.format(10)]  # 2: bad signature; 7: wrong run
    assert matrix(BUNDLES, rows, NOW)[0]["label"] == "Verified"


def test_from_actions_trusts_only_the_owner_key_variable(tmp_path, monkeypatch):
    """A PR can commit a public key with records signed by it; CI must not trust that file."""
    private, public = keys(tmp_path)
    repo = tmp_path / "repo"
    tool = repo / "tools/capability-evidence"
    tool.mkdir(parents=True)
    (repo / "crates").symlink_to(record.ROOT / "crates")
    script = tool / "matrix.py"
    script.write_bytes(Path(__file__).with_name("matrix.py").read_bytes())
    monkeypatch.setenv("MRL_OWNER_EVIDENCE_KEY", str(private))
    cli = ["--engine", "trl", "--algorithm", "dpo", "--hardware", "nvidia", "--passed", "true"]
    record.main([*cli, "--out", str(tool / "owner-records"), "--owner-run", "s-3"])
    (tool / "owner-public-key.pem").write_bytes(public.read_bytes())  # a committed key
    gh = fake_gh(
        tmp_path,
        {
            "repos/Master-33550336/masterrl": json.dumps({"id": REPO_ID}).encode(),
            listing("capability-evidence-trl-cpu", 1): b'{"artifacts": []}',
            listing("capability-evidence-mlx-apple", 1): b'{"artifacts": []}',
        },
    )
    output = tmp_path / "matrix.yaml"
    cmd = [sys.executable, str(script), "--from-actions", "--output", str(output)]
    env = {**os.environ, "PATH": f"{Path(gh).parent}{os.pathsep}{os.environ['PATH']}"}
    env.pop("MRL_TC7_PUBLIC_KEY", None)

    def labels(owner_key: str | None) -> set[str]:
        env.pop("MRL_OWNER_EVIDENCE_PUBLIC_KEY", None)
        if owner_key is not None:
            env["MRL_OWNER_EVIDENCE_PUBLIC_KEY"] = owner_key
        done = subprocess.run(cmd, check=True, env=env, capture_output=True, text=True)
        assert ("owner records ignored" in done.stdout) == (not owner_key)
        return {c["label"] for c in json.loads(output.read_text())}

    assert labels(None) == {"Estimated"}
    assert labels("") == {"Estimated"}
    assert labels(public.read_text()) == {"Estimated", "Verified"}
    refused = subprocess.run([*cmd, "--owner-public-key", str(public)], env=env, check=False)
    assert refused.returncode != 0
