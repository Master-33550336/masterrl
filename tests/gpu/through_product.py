"""Steps the owner-run GPU suites share. Everything goes through MasterRL with mrl_sdk (ADR-033).

Supply MRL_SERVER and MRL_TOKEN (or the Solo MRL_LAUNCH_SECRET). Run on the laptop itself:
the suites train on the machine whose hostname is this one.
"""

import hashlib
import json
import os
import socket
import time
import urllib.request
import uuid
from collections.abc import Callable
from pathlib import Path
from typing import Any

from mrl_sdk import Client
from mrl_sdk.client import LAUNCH_SECRET_HEADER

ENDED = {"FAILED", "REJECTED", "CANCELLED", "PAUSED"}


def poll(check: Callable[[], Any], seconds: float, what: str, every: float = 3.0) -> Any:
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if found := check():
            return found
        time.sleep(every)
    raise TimeoutError(f"timed out after {seconds:.0f} s waiting for {what}")


def suffix() -> str:
    """Names are unique per project; each session gets its own."""
    return uuid.uuid4().hex[:8]


def this_machine(client: Client) -> dict:
    here = socket.gethostname()
    found = [m for m in client.call("machines_list")["items"] if m["hostname"] == here]
    if len(found) != 1 or not found[0].get("gpu_count"):
        raise SystemExit(f"Connect this GPU laptop ({here}) to the setup first.")
    return found[0]


def trainer(node: str, gb: int) -> dict:
    return {
        "role": "trainer",
        "node_ids": [node],
        "replicas": 1,
        "gpu_count": 1,
        "gpu": {"vendor": "nvidia", "min_vram_bytes": gb << 30},
        "cpu_millis": 2000,
        "mem_bytes": 8 << 30,
    }


def import_model(client: Client, project: str, folder: Path, node: str, name: str) -> str:
    """A staged folder on this laptop as a READY model version, its license acknowledged."""
    source = {"kind": "node_path", "path": str(folder.resolve()), "node_id": node}
    body = {"name": name, "source": source}
    version = client.call("import_model", path={"prj": project}, body=body)["id"]

    def ready():
        row = client.call("get_model_version", path={"mv": version})
        if row["state"] == "INVALID":
            raise RuntimeError(f"the model import is INVALID: {row.get('invalid_reason')}")
        return row if row["state"] == "READY" else None

    lic = poll(ready, 1800, f"model import {name}").get("license") or {}
    if lic.get("sha256") and not lic.get("acknowledged"):
        client.call(
            "acknowledge_model_license",
            path={"mv": version},
            body={"license_sha256": lic["sha256"]},
        )
    return version


def put(client: Client, url: str, data: bytes) -> None:
    """PUT to an upload ticket: the core's own (relative) or a presigned storage URL."""
    own = url.startswith("/")
    headers: dict[str, str] = {}
    if own and client.token:
        headers["authorization"] = f"Bearer {client.token}"
    if own and client.launch_secret:
        headers[LAUNCH_SECRET_HEADER] = client.launch_secret
    request = urllib.request.Request(
        client.server + url if own else url, data, headers, method="PUT"
    )
    with urllib.request.urlopen(request, timeout=300) as response:
        if not 200 <= response.status < 300:
            raise RuntimeError(f"upload answered {response.status}")


def upload(client: Client, project: str, name: str, schema: str, rows: list[dict]) -> str:
    """A new dataset with one READY version of these JSON Lines rows."""
    data = b"".join(json.dumps(r).encode() + b"\n" for r in rows)
    dataset = client.call("create_dataset", path={"prj": project}, body={"name": name})["id"]
    body = {
        "project_id": project,
        "filename": f"{name}.jsonl",
        "size": len(data),
        "sha256": hashlib.sha256(data).hexdigest(),
    }
    up = client.call("create_upload", body=body)["id"]
    put(client, client.call("presign_upload", path={"up": up})["tickets"][0]["ticket"]["url"], data)
    client.call("complete_upload", path={"up": up})
    body = {"source": "upload", "schema_id": schema, "uploads": [up]}
    version = client.call("create_dataset_version", path={"ds": dataset}, body=body)["id"]

    def ready():
        row = client.call("get_dataset_version", path={"dsv": version})
        if row["state"] == "INVALID":
            raise RuntimeError(f"dataset version {version} is INVALID: {row}")
        return row if row["state"] == "READY" else None

    return poll(ready, 600, f"dataset {name}")["id"]


def agent_state() -> Path:
    """Where this laptop's mrl-agent keeps attempts (its `state_dir`, Linux default)."""
    if found := os.environ.get("MRL_AGENT_STATE_DIR"):
        return Path(found)
    base = os.environ.get("XDG_STATE_HOME") or str(Path.home() / ".local/state")
    return Path(base) / "masterrl" / "agent"


def failure(client: Client, run: dict, state: Path) -> dict:
    """What a failed run left: each attempt's failure, the worker traceback the agent keeps in
    `jobs/<attempt>/staging/failure/traceback.txt` (removed after 3 days) and the log tail."""
    attempts = []
    for a in client.list_run_attempts(run["id"])["items"]:
        found = state / "jobs" / a["id"] / "staging" / "failure" / "traceback.txt"
        attempts.append(
            {
                "id": a["id"],
                "state": a["state"],
                "failure": f"{a.get('failure_class')}/{a.get('failure_sub_code')}",
                "traceback": found.read_text(errors="replace") if found.is_file() else None,
            }
        )
    tail: list[str] = []
    page: dict = {"next_cursor": None}
    for _ in range(50):
        query = {"limit": 1000, "cursor": page["next_cursor"]}
        page = client.call("list_run_logs", path={"run": run["id"]}, query=query)
        tail = (tail + [e["text"] for e in page["items"]])[-200:]
        if not page["items"] or not page["next_cursor"]:
            break
    return {
        "state": run["state"],
        "reason": run.get("state_reason"),
        "attempts": attempts,
        "log_tail": "".join(tail),
    }


def train(client: Client, project: str, body: dict, seconds: float) -> dict:
    """Validate, submit and wait. Returns the run; a run that did not complete carries
    `failure` (see `failure`)."""
    checked = client.call("validate_run", path={"prj": project}, body=body)
    if not checked["ok"]:
        raise RuntimeError(f"{body['name']} does not validate: {checked['issues']}")
    run = client.submit_run(project, body, idempotency_key=str(uuid.uuid4()))["id"]  # type: ignore[arg-type]
    print(body["name"], run, flush=True)

    def ended():
        row = client.get_run(run)
        return row if row["state"] in ENDED | {"COMPLETED"} else None

    row = dict(poll(ended, seconds, f"run {body['name']}"))
    if row["state"] != "COMPLETED":
        row["failure"] = failure(client, row, agent_state())
    return row


def final_checkpoint(client: Client, run: dict, steps: int) -> dict:
    final = client.call("get_checkpoint", path={"ckpt": run["final_checkpoint_id"]})
    if final["state"] != "COMMITTED" or final["step"] != steps or not final["is_final"]:
        raise RuntimeError(f"{run['id']} has no committed final checkpoint at step {steps}")
    return final


def evaluate(client: Client, project: str, suite_version: str, subject: dict) -> dict:
    """One READY evaluation of `subject` (`model_version_id` or `checkpoint_id`)."""
    body = {"suite_version_id": suite_version, "use_gpu": False, **subject}
    started = client.call(
        "start_evaluation",
        path={"prj": project},
        body=body,
        headers={"idempotency-key": str(uuid.uuid4())},
    )

    def done():
        row = client.call("get_evaluation", path={"evr": started["id"]})
        if row["state"] == "FAILED":
            raise RuntimeError(f"evaluation {started['id']} failed: {row.get('state_reason')}")
        return row if row["state"] == "READY" else None

    return poll(done, 3600, f"evaluation {started['id']}")
