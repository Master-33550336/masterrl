//! Container mode end to end (GB-9): an attempt whose runtime is a digest-pinned worker image.
//! The agent pulls the image by digest, checks it, and runs the real `mrl-worker` in it under
//! Docker (no network, read-only inputs, the worker socket mounted) until the run completes.
//!
//! Needs Docker and `MRL_TEST_WORKER_IMAGE` = `<registry>/<repo>@sha256:<digest>` of a
//! worker-trl image (release.yml `worker-trl image (cpu)` pushes the CPU image it just built
//! to a local registry). Without the variable it prints SKIPPED and passes.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use mrl_agent::attempts::record::{AttemptRecord, ProcIdentity};
use mrl_agent::attempts::{AttemptSpec, Attempts};
use mrl_agent::config::{AgentConfig, CacheConfig, SandboxChoice, SandboxConfig};
use mrl_agent::AgentContext;
use mrl_proto::worker::v1::ExitKind;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker and a worker image; runs in release.yml worker-trl image (cpu)"]
async fn a_run_completes_in_the_pinned_worker_image() {
    let Some(image) = std::env::var("MRL_TEST_WORKER_IMAGE")
        .ok()
        .filter(|s| !s.is_empty())
    else {
        eprintln!("SKIPPED a_run_completes_in_the_pinned_worker_image: no MRL_TEST_WORKER_IMAGE");
        return;
    };
    let docker = mrl_agent::envs::which("docker").expect("Docker is required");
    // Not on this machine yet (CI removes its local tags): the agent must pull it by digest.
    let local = std::process::Command::new(&docker)
        .args(["image", "inspect", &image])
        .output()
        .unwrap()
        .status
        .success();

    let dir = tempfile::tempdir().unwrap();
    let config = AgentConfig {
        state_dir: dir.path().join("state"),
        cache: CacheConfig {
            max_bytes: Some(20 << 30),
            min_free_bytes: 0,
        },
        sandbox: SandboxConfig {
            backend: SandboxChoice::None,
            bwrap_path: None,
        },
        ..AgentConfig::default()
    };
    let ctx = Arc::new(AgentContext::with_hw(config, Vec::new()).unwrap());
    let (tx, mut rx) = mrl_agent::attempts::attempt_events(1024);
    let events = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = Arc::clone(&events);
    tokio::spawn(async move {
        while let Some(e) = rx.recv().await {
            let line: String = format!("{:?}", e.saved()).chars().take(400).collect();
            seen.lock().unwrap().push(line);
        }
    });
    let attempts = Attempts::new(Arc::clone(&ctx), tx, None).unwrap();

    let rt = format!("oci:{image}");
    let spec = AttemptSpec::from_json(
        &serde_json::json!({
            "attempt": {"job_id": "job_c", "attempt_id": "att_container", "fencing_epoch": 1},
            "engine": "fake",
            "job_spec": {
                "run_id": "run_c", "job_kind": "TRAIN", "algorithm": "x-fake.steps",
                "common": {"seed": 7}, "engine": {"steps": 4, "checkpoint_every": 2},
                "switch": {}, "base_model_sha256": "0".repeat(64)
            },
            "runtimes": [{"runtime_ref": rt}],
            "roles": [{"role_id": "trainer", "kind": "trainer", "primary": true, "runtime_ref": rt}],
            "upload_dir": dir.path().join("out")
        })
        .to_string(),
    )
    .unwrap();
    let started = std::time::Instant::now();
    attempts.launch(spec).unwrap();
    let decision = tokio::time::timeout(Duration::from_secs(120), attempts.wait("att_container"))
        .await
        .ok()
        .flatten();
    // How the image was prepared (pulled or already there), shown with --nocapture.
    let env_log = ctx
        .state
        .job_dir("att_container")
        .join("logs/environment.log");
    eprintln!(
        "finished after {:?}; environment log:\n{}",
        started.elapsed(),
        std::fs::read_to_string(env_log).unwrap_or_default()
    );
    let completed = decision
        .as_ref()
        .is_some_and(|d| d.exit_kind == ExitKind::Completed as i32 && d.failure.is_none());
    if !completed {
        // The folder goes away with the test: show what happened first.
        for e in events.lock().unwrap().iter() {
            eprintln!("event: {e}");
        }
        let job = ctx.state.job_dir("att_container");
        let mut stack = vec![job.clone()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.to_string_lossy().contains("/logs/")
                    || p.extension()
                        .is_some_and(|x| x == "log" || x == "txt" || x == "json")
                {
                    let bytes = std::fs::read(&p).unwrap_or_default();
                    let tail = &bytes[bytes.len().saturating_sub(8 << 10)..];
                    eprintln!("==> {}\n{}", p.display(), String::from_utf8_lossy(tail));
                }
            }
        }
        for (prog, args) in [
            (docker.to_str().unwrap(), &["ps", "-a", "--no-trunc"][..]),
            (docker.to_str().unwrap(), &["image", "ls", "--digests"][..]),
            ("ps", &["-eo", "pid,ppid,etime,stat,args"][..]),
        ] {
            let out = std::process::Command::new(prog)
                .args(args)
                .output()
                .unwrap();
            eprintln!(
                "$ {prog} {args:?}\n{}",
                String::from_utf8_lossy(&out.stdout)
            );
        }
        panic!("the run did not complete: {decision:?}");
    }

    // It really ran in the container, from the image the agent pulled and verified.
    let rec = AttemptRecord::load(&ctx.state.job_dir("att_container"))
        .unwrap()
        .unwrap();
    assert!(rec
        .workers
        .iter()
        .any(|w| w.primary && matches!(w.identity, ProcIdentity::Container { .. })));
    let env = attempts
        .envs()
        .installed()
        .into_iter()
        .find(|e| e.runtime_ref == rt)
        .expect("the image is an installed environment");
    assert!(Path::new(&env.dir).is_dir());
    if !local {
        let digests = std::process::Command::new(&docker)
            .args([
                "image",
                "inspect",
                "--format",
                "{{json .RepoDigests}}",
                &image,
            ])
            .output()
            .unwrap();
        let digest = image.rsplit_once('@').unwrap().1;
        assert!(
            String::from_utf8_lossy(&digests.stdout).contains(digest),
            "pulled by digest"
        );
    }
}
