# /// script
# requires-python = ">=3.11"
# ///
"""`just demo`: a real solo core, one local CPU agent and the web app against them.

Starts from a clean `mrl_demo` database every time (PostgreSQL from `MRL_DEMO_PG`, default the
current user on 127.0.0.1:5432) with a file object store, so it needs no Docker. Seeds the demo
org, workspace and project with tiny-llama and the fixture datasets, then serves the web app on
http://127.0.0.1:${MRL_DEMO_WEB_PORT:-5173}. The Vite dev server forwards `/api/` to the core
the way the desktop app does (renderer token in, launch secret out; `apps/web/vite.config.ts`).

Prints `ready <url>` once everything answers and runs until SIGTERM or Ctrl-C (`just demo-stop`),
then stops everything it started. Logs and state: `target/demo/`.
"""

from __future__ import annotations

import getpass
import json
import os
import secrets
import shutil
import signal
import socket
import subprocess
import sys
import time
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PG = os.environ.get("MRL_DEMO_PG") or f"postgres://{getpass.getuser()}@127.0.0.1:5432"
os.environ["MRL_M1_PG"] = PG  # read by stack.py at import
sys.path.insert(0, str(ROOT / "tests" / "e2e" / "m1"))
from e2e1 import Run  # pyright: ignore[reportMissingImports]  # noqa: E402
from stack import BIN, Stack, log, sha256_file, stop  # pyright: ignore[reportMissingImports]  # noqa: E402

WORK = ROOT / "target" / "demo"
DB = "mrl_demo"
WEB_PORT = int(os.environ.get("MRL_DEMO_WEB_PORT", "5173"))


def psql(sql: str) -> None:
    subprocess.run(["psql", f"{PG}/postgres", "-qXc", sql], check=True)


def check_web_port() -> None:
    """Fails unless the web port is free, so the printed link never opens another server."""
    with socket.socket() as s:
        # A port left in TIME_WAIT by the last demo is free for Vite; a live listener is not.
        s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        try:
            s.bind(("127.0.0.1", WEB_PORT))
        except OSError as e:
            raise SystemExit(
                f"127.0.0.1:{WEB_PORT} is in use (another dev server?). Stop it, or set "
                f"MRL_DEMO_WEB_PORT to a free port."
            ) from e


def wait_http(url: str, web: subprocess.Popen, seconds: float) -> None:
    """Waits until our web server answers; fails as soon as it has exited."""
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if web.poll() is not None:
            raise RuntimeError(f"the web app exited ({web.returncode}); see target/demo/web.log")
        try:
            with urllib.request.urlopen(url, timeout=5):
                return
        except OSError:
            time.sleep(1)
    raise RuntimeError(f"{url} did not answer within {seconds:.0f} s")


def main() -> None:
    check_web_port()
    shutil.rmtree(WORK, ignore_errors=True)
    WORK.mkdir(parents=True)
    (WORK / "demo.pid").write_text(str(os.getpid()))
    # SIGTERM (just demo-stop) unwinds through `finally` like Ctrl-C.
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
    stack = Stack(WORK, DB)
    stack.extra_env["MRL_OBJECT_STORE__URL"] = f"file://{WORK / 'objects'}"
    # Never the macOS keychain: a rebuilt (ad-hoc signed) core would wait on its permission window.
    stack.extra_env["MRL_KEYCHAIN__BACKEND"] = "file"
    web = None
    try:
        log(f"database {DB} on {PG}")
        psql(f'DROP DATABASE IF EXISTS "{DB}" WITH (FORCE)')
        psql(f'CREATE DATABASE "{DB}"')
        subprocess.run(
            [str(BIN / "mrl-server"), "migrate"],
            env=stack.core_env(),
            check=True,
            stdout=subprocess.DEVNULL,
        )
        log("core")
        stack.start_core()
        log("agent (the first start sets up the TRL environment: a few minutes)")
        stack.enroll_agent()
        stack.start_agent()
        stack.wait_for_engines({"trl"}, 1200)
        # The evaluation engine's runtime, linked like stack.py links TRL's (tests/e2e/m3 too).
        lmeval = ROOT / "python" / "adapters" / "mrl-adapter-lmeval"
        runtimes = WORK / "agent-state" / "runtimes"
        (runtimes / f"uv-sha256-{sha256_file(lmeval / 'uv.lock')}").symlink_to(lmeval)
        log("seed")
        project, model, dataset = Run(stack).seed()
        url = f"http://127.0.0.1:{WEB_PORT}"
        env = {
            **os.environ,
            "VITE_MRL_MOCKS": "off",
            "VITE_MRL_API_URL": url,
            "VITE_MRL_API_TOKEN": secrets.token_urlsafe(32),
            "MRL_DEV_CORE_PORT": str(stack.api_port),
            "MRL_DEV_LAUNCH_SECRET": stack.secret,
        }
        check_web_port()  # again: the stack took minutes to start
        with (WORK / "web.log").open("ab") as out:
            web = subprocess.Popen(
                ["pnpm", "--filter", "web", "dev", "--host", "127.0.0.1", "--port", str(WEB_PORT)],
                cwd=ROOT,
                env=env,
                stdout=out,
                stderr=subprocess.STDOUT,
                start_new_session=True,
            )
        wait_http(url, web, 120)
        org, workspace = next(
            (o["id"], w["id"])
            for o in stack.api("GET", "/me/scopes")["orgs"]
            for w in o["workspaces"]
            if any(p["id"] == project for p in w["projects"])
        )
        ids = {
            "url": f"{url}/?org={org}&workspace={workspace}&project={project}",
            "org": org,
            "workspace": workspace,
            "project": project,
            "model_version": model,
            "dataset_version": dataset,
            "eval_dataset_version": next(
                v["id"]
                for d in stack.api("GET", f"/projects/{project}/datasets")["items"]
                for v in stack.api("GET", f"/datasets/{d['id']}/versions")["items"]
                if v["schema_id"] == "eval.v1"
            ),
            "node": stack.node_id,
        }
        (WORK / "demo.json").write_text(json.dumps(ids, indent=2))
        print(f"ready {ids['url']}", flush=True)
        while web.poll() is None and stack.core and stack.core.poll() is None:
            time.sleep(2)
        log("the web app or the core stopped; see target/demo/*.log")
    finally:
        stop(web)
        stack.stop_agent()
        stack.stop_core()
        (WORK / "demo.pid").unlink(missing_ok=True)


if __name__ == "__main__":
    main()
