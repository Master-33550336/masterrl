//! The engine's part of a launch (A1, at the P24 merge): the run's engine version, picked at
//! submit (`runs.engine_version_id`), gives the engine name and version and, for every role, the
//! runtime environment that matches the hardware the role was placed on.
//!
//! - [`EngineRuntime`] (launch chain): an NVIDIA/AMD/Apple role takes the role's environment
//!   with that accelerator on the machine's OS; a processor-only role takes a CPU environment
//!   (its OS first, else any: a uv lock resolves on the machine). `uv` environments are named
//!   `uv:sha256:<lockSha256>`, images `oci:<image>`. A run config's pinned runtime stays.
//! - [`EnginePause`] (pause chain): the method's `pause` flag in the manifest.

use crate::db::Db;
use crate::modules::jobs::{AttemptRow, JobRow};
use crate::modules::scheduler::pipeline::{
    LaunchContributor, LaunchError, LaunchPlan, PauseSupport, Placement,
};
use crate::modules::scheduler::SchedError;
use mrl_domain::failure::FailureClass;
use serde_json::Value;
use sqlx::Row;
use uuid::Uuid;

/// The run's engine version: name, version and stored manifest.
async fn engine_of(db: &Db, job: &JobRow) -> Result<Option<(String, String, Value)>, sqlx::Error> {
    let Some(run) = job.run_id else {
        return Ok(None);
    };
    let row = sqlx::query(
        "SELECT te.name, ev.version, ev.manifest FROM runs r
         JOIN engine_versions ev ON ev.id = r.engine_version_id
         JOIN training_engines te ON te.id = ev.engine_id
         WHERE r.id = $1 AND r.org_id = $2",
    )
    .bind(run)
    .bind(job.org_id)
    .fetch_optional(db.pool())
    .await?;
    row.map(|r| {
        Ok((
            r.try_get("name")?,
            r.try_get("version")?,
            r.try_get("manifest")?,
        ))
    })
    .transpose()
}

/// What a machine runs workers on (from its inventory).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct NodeRuntime {
    /// The OS part of an environment platform (`linux/amd64` → `linux`).
    pub os: Option<&'static str>,
    /// The machine's image platform (`linux/amd64`) when its operator set
    /// `worker_mode = "container"`: it then runs only digest-pinned images built for it.
    pub container: Option<String>,
}

impl NodeRuntime {
    /// From a stored inventory (`compute_nodes.inventory`).
    pub fn from_inventory(inv: &Value) -> Self {
        let os = match inv["platform"].as_str() {
            Some("PLATFORM_LINUX" | "PLATFORM_WSL2") => Some("linux"),
            Some("PLATFORM_MACOS") => Some("darwin"),
            Some("PLATFORM_WINDOWS") => Some("windows"),
            _ => None,
        };
        let arch = match inv["arch"].as_str().unwrap_or_default() {
            "x86_64" => "amd64",
            "aarch64" => "arm64",
            other => other,
        };
        let container =
            (inv["container_mode"] == true).then(|| format!("{}/{arch}", os.unwrap_or("unknown")));
        Self { os, container }
    }
}

/// The machine's OS and worker mode.
pub async fn node_runtime(db: &Db, node: Uuid) -> Result<NodeRuntime, sqlx::Error> {
    let inventory: Option<Value> =
        sqlx::query_scalar("SELECT inventory FROM compute_nodes WHERE id = $1")
            .bind(node)
            .fetch_optional(db.pool())
            .await?
            .flatten();
    Ok(inventory
        .map(|i| NodeRuntime::from_inventory(&i))
        .unwrap_or_default())
}

/// The environment of `spec` for `role` on hardware `class` (`cpu`, `nvidia`, …) on `node`.
/// A container-mode machine gets only an image for its platform (never process mode); other
/// machines prefer a uv environment and take an image only when the engine has nothing else.
pub fn environment<'a>(
    spec: &'a Value,
    role: &str,
    class: &str,
    node: &NodeRuntime,
) -> Option<&'a Value> {
    let envs = spec["runtime"]["environments"].as_array()?;
    let listed: Vec<&str> = spec["runtimes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["role"] == role)
        .filter_map(|r| r["runtime_ref"].as_str())
        .collect();
    let mut candidates: Vec<&Value> = envs
        .iter()
        .filter(|e| {
            (listed.is_empty() || e["id"].as_str().is_some_and(|id| listed.contains(&id)))
                && e["accelerator"]["vendor"].as_str().unwrap_or("cpu") == class
        })
        .collect();
    if let Some(platform) = &node.container {
        return candidates
            .into_iter()
            .find(|e| e["kind"] == "oci" && e["platform"] == platform.as_str());
    }
    candidates.sort_by_key(|e| e["kind"] == "oci");
    let same_os = |e: &&Value| {
        node.os.is_some_and(|os| {
            e["platform"]
                .as_str()
                .is_some_and(|p| p.split('/').next() == Some(os))
        })
    };
    if let Some(e) = candidates.iter().find(|e| same_os(e)) {
        return Some(e);
    }
    // A processor-only uv lock resolves on any machine; GPU runtimes need their own OS.
    if class == "cpu" {
        return candidates.drain(..).next();
    }
    None
}

/// How the agent names an environment.
pub fn runtime_ref(env: &Value) -> Option<String> {
    match env["kind"].as_str() {
        Some("uv") => env["lockSha256"].as_str().map(|h| format!("uv:sha256:{h}")),
        _ => env["image"].as_str().map(|i| format!("oci:{i}")),
    }
}

/// The only TRL lock with vLLM in it: an image counts as a vLLM runtime only when built from it
/// (worker-trl images from `uv.lock` have no vLLM).
const VLLM_LOCK: &str = "runtimes/rollout.lock";

pub(super) fn approved_vllm(
    spec: &Value,
    mode: &str,
    roles: &[mrl_proto::agent::v1::RoleLaunch],
) -> bool {
    let provider = match mode {
        "colocate" => "vllm-colocate",
        "server" => "vllm-server",
        _ => return true,
    };
    let has_provider = spec["capabilities"]["rollout"]["providers"]
        .as_array()
        .is_some_and(|providers| providers.iter().any(|p| p == provider));
    let approved = |kind: &str, selected: Option<&str>| {
        spec["runtime"]["environments"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|env| {
                let pinned = env["image"]
                    .as_str()
                    .and_then(|image| image.rsplit_once("@sha256:"));
                env["kind"] == "oci"
                    && env["lockfile"] == VLLM_LOCK
                    && env["accelerator"]["vendor"] == "nvidia"
                    && pinned.is_some_and(|(image, digest)| {
                        !image.is_empty()
                            && digest.len() == 64
                            && digest
                                .bytes()
                                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                    })
                    && selected.is_none_or(|selected| runtime_ref(env).as_deref() == Some(selected))
                    && spec["runtimes"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|entry| entry["role"] == kind && entry["runtime_ref"] == env["id"])
            })
    };
    let has_rollout = spec["topology"]["roles"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|role| role["kind"] == "rollout_server");
    has_provider
        && approved("trainer", None)
        && (mode == "colocate" || (has_rollout && approved("rollout", None)))
        && roles.iter().all(|role| {
            let kind = if role.kind == "rollout_server" {
                "rollout"
            } else {
                &role.kind
            };
            approved(kind, Some(role.runtime_ref.as_str()))
        })
}

/// Launch contributor: engine name, version and each role's runtime.
pub struct EngineRuntime {
    db: Db,
}

impl EngineRuntime {
    /// Reads runs and engine versions from `db`.
    pub fn new(db: Db) -> Self {
        Self { db }
    }
}

#[async_trait::async_trait]
impl LaunchContributor for EngineRuntime {
    fn name(&self) -> &'static str {
        "engine_runtime"
    }

    async fn contribute(
        &self,
        job: &JobRow,
        _attempt: &AttemptRow,
        placement: &Placement,
        plan: &mut LaunchPlan,
    ) -> Result<(), LaunchError> {
        let transient =
            |e: sqlx::Error| LaunchError::Transient(format!("the database did not answer: {e}"));
        // No engine recorded (not a run, or submitted before P24): the launch check decides.
        let Some((name, version, manifest)) = engine_of(&self.db, job).await.map_err(transient)?
        else {
            return Ok(());
        };
        let node = node_runtime(&self.db, placement.node_id)
            .await
            .map_err(transient)?;
        let spec = &manifest["spec"];
        for role in &mut plan.launch.roles {
            if !role.runtime_ref.is_empty() {
                continue;
            }
            let class = placement
                .roles
                .iter()
                .find(|(r, _)| *r == role.kind)
                .and_then(|(_, gpus)| gpus.first())
                .map_or("cpu", |g| g.vendor.as_str());
            let env = environment(spec, &role.kind, class, &node).ok_or_else(|| {
                LaunchError::Fail(
                    FailureClass::DependencyEnv,
                    match &node.container {
                        Some(platform) => format!(
                            "This machine runs workers in containers, and the engine {name} {version} has no published {class} image for {platform} ({} role). Pick an engine version with worker images, or set worker_mode = \"process\" in the machine's agent.toml.",
                            role.kind
                        ),
                        None => format!(
                            "The engine {name} {version} has no {} runtime for the {} role on this machine.",
                            class, role.kind
                        ),
                    },
                )
            })?;
            role.runtime_ref = runtime_ref(env).ok_or_else(|| {
                LaunchError::Fail(
                    FailureClass::DependencyEnv,
                    format!(
                        "The engine {name} {version} names an environment it does not describe."
                    ),
                )
            })?;
            if role.primary {
                plan.launch.environment_id = env["id"].as_str().unwrap_or_default().to_owned();
                plan.launch.environment_digest =
                    env["lockSha256"].as_str().unwrap_or_default().to_owned();
            }
        }
        if name == "trl" {
            let job_spec: Value =
                serde_json::from_str(&plan.launch.job_spec_json).map_err(|_| {
                    LaunchError::Fail(
                        FailureClass::HarnessError,
                        "The launch settings do not read.".into(),
                    )
                })?;
            if let Some(mode) = job_spec.pointer("/rollout/mode").and_then(Value::as_str) {
                if !approved_vllm(spec, mode, &plan.launch.roles) {
                    return Err(LaunchError::Fail(
                        FailureClass::DependencyEnv,
                        "This vLLM launch needs approved GPU runtimes and topology. Choose HF generation until those are available.".into(),
                    ));
                }
            }
        }
        plan.launch.engine_name = name;
        plan.launch.engine_version = version;
        Ok(())
    }
}

/// Pause support: the method's `pause` flag in the run's engine manifest.
pub struct EnginePause {
    db: Db,
}

impl EnginePause {
    /// Reads runs and engine versions from `db`.
    pub fn new(db: Db) -> Self {
        Self { db }
    }
}

#[async_trait::async_trait]
impl PauseSupport for EnginePause {
    fn name(&self) -> &'static str {
        "engine_pause"
    }

    async fn can_pause(&self, job: &JobRow) -> Result<Option<bool>, SchedError> {
        let db = |e: sqlx::Error| SchedError::Db(crate::db::DbError::from(e));
        let Some((_, _, manifest)) = engine_of(&self.db, job).await.map_err(db)? else {
            return Ok(None);
        };
        let Some(run) = job.run_id else {
            return Ok(None);
        };
        let algorithm: String = sqlx::query_scalar("SELECT algorithm_id FROM runs WHERE id = $1")
            .bind(run)
            .fetch_one(self.db.pool())
            .await
            .map_err(db)?;
        Ok(manifest["spec"]["algorithms"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|a| a["id"] == algorithm.as_str())
            .map(|a| a["pause"].as_bool().unwrap_or(false)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn vllm_requires_declared_digest_pinned_gpu_role_runtimes() {
        use mrl_proto::agent::v1::RoleLaunch;

        let image = format!("approved@sha256:{}", "a".repeat(64));
        let mut spec = json!({
            "capabilities": {"rollout": {"providers": ["vllm-colocate", "vllm-server"]}},
            "runtime": {"environments": [
                {"id":"gpu", "kind":"oci", "image":image, "lockfile": VLLM_LOCK,
                 "accelerator":{"vendor":"nvidia"}}
            ]},
            "runtimes": [{"role":"trainer", "runtime_ref":"gpu"}],
            "topology": {"roles":[{"kind":"trainer"}]}
        });
        let mut role = RoleLaunch {
            kind: "trainer".into(),
            runtime_ref: "uv:sha256:lock".into(),
            ..RoleLaunch::default()
        };
        assert!(approved_vllm(&spec, "hf", std::slice::from_ref(&role)));
        assert!(approved_vllm(&spec, "colocate", &[]));
        assert!(!approved_vllm(&spec, "server", &[]));
        assert!(!approved_vllm(
            &spec,
            "colocate",
            std::slice::from_ref(&role)
        ));
        role.runtime_ref = format!("oci:{image}");
        assert!(approved_vllm(
            &spec,
            "colocate",
            std::slice::from_ref(&role)
        ));
        assert!(!approved_vllm(&spec, "server", std::slice::from_ref(&role)));
        spec["topology"]["roles"] = json!([{"kind":"trainer"}, {"kind":"rollout_server"}]);
        let rollout = RoleLaunch {
            kind: "rollout".into(),
            ..role.clone()
        };
        assert!(!approved_vllm(
            &spec,
            "server",
            &[role.clone(), rollout.clone()]
        ));
        spec["runtimes"]
            .as_array_mut()
            .unwrap()
            .push(json!({"role":"rollout","runtime_ref":"gpu"}));
        assert!(approved_vllm(&spec, "server", &[]));
        assert!(approved_vllm(&spec, "server", &[role, rollout]));
    }

    /// GB-9 review: the published worker image (pin.py's cuda13-oci, built from uv.lock)
    /// is pinned, NVIDIA and a trainer runtime, yet ships no vLLM: colocate stays refused.
    #[test]
    fn a_pinned_worker_image_without_vllm_is_no_vllm_runtime() {
        let image = format!("ghcr.io/o/r/worker-trl@sha256:{}", "b".repeat(64));
        let spec = json!({
            "capabilities": {"rollout": {"providers": ["hf-generate", "vllm-colocate"]}},
            "runtime": {"environments": [
                {"id": "cuda13-uv", "kind": "uv", "lockfile": "uv.lock", "lockSha256": "aa",
                 "platform": "linux/amd64", "accelerator": {"vendor": "nvidia"}},
                {"id": "cuda13-oci", "kind": "oci", "image": image, "lockfile": "uv.lock",
                 "lockSha256": "aa", "platform": "linux/amd64",
                 "accelerator": {"vendor": "nvidia"}}
            ]},
            "runtimes": [{"role": "trainer", "runtime_ref": "cuda13-uv"},
                         {"role": "trainer", "runtime_ref": "cuda13-oci"}],
            "topology": {"roles": [{"kind": "trainer"}]}
        });
        assert!(!approved_vllm(&spec, "colocate", &[]));
        let role = mrl_proto::agent::v1::RoleLaunch {
            kind: "trainer".into(),
            runtime_ref: format!("oci:{image}"),
            ..Default::default()
        };
        assert!(!approved_vllm(&spec, "colocate", &[role]));
    }

    fn spec() -> Value {
        json!({
            "runtime": {"environments": [
                {"id": "cuda-uv", "kind": "uv", "lockSha256": "aa", "platform": "linux/amd64",
                 "accelerator": {"vendor": "nvidia"}},
                {"id": "cpu-uv", "kind": "uv", "lockSha256": "bb", "platform": "linux/amd64",
                 "accelerator": {"vendor": "cpu"}},
                {"id": "mps-uv", "kind": "uv", "lockSha256": "cc", "platform": "darwin/arm64",
                 "accelerator": {"vendor": "apple"}},
                {"id": "img", "kind": "oci", "image": "r/x@sha256:dd", "platform": "linux/amd64",
                 "accelerator": {"vendor": "amd"}}
            ]},
            "runtimes": [{"role": "trainer", "runtime_ref": "cuda-uv"},
                         {"role": "trainer", "runtime_ref": "cpu-uv"},
                         {"role": "trainer", "runtime_ref": "mps-uv"},
                         {"role": "trainer", "runtime_ref": "img"}]
        })
    }

    #[test]
    fn each_role_gets_the_runtime_of_its_hardware() {
        let s = spec();
        let pick = |class, os| {
            let node = NodeRuntime {
                os,
                container: None,
            };
            environment(&s, "trainer", class, &node).and_then(runtime_ref)
        };
        assert_eq!(
            pick("nvidia", Some("linux")).as_deref(),
            Some("uv:sha256:aa")
        );
        assert_eq!(
            pick("nvidia", Some("darwin")),
            None,
            "a GPU runtime needs its OS"
        );
        assert_eq!(
            pick("apple", Some("darwin")).as_deref(),
            Some("uv:sha256:cc")
        );
        assert_eq!(
            pick("cpu", Some("darwin")).as_deref(),
            Some("uv:sha256:bb"),
            "CPU on any OS"
        );
        assert_eq!(pick("cpu", None).as_deref(), Some("uv:sha256:bb"));
        assert_eq!(
            pick("amd", Some("linux")).as_deref(),
            Some("oci:r/x@sha256:dd")
        );
        assert_eq!(
            environment(&s, "reference", "cpu", &NodeRuntime::default()).map(|e| e["id"].clone()),
            Some(json!("cpu-uv")),
            "unlisted role: any environment"
        );
    }

    /// GB-9: a container-mode machine runs only the image built for its platform; process
    /// mode keeps preferring uv even when an image is listed first.
    #[test]
    fn container_mode_machines_get_only_pinned_images_for_their_platform() {
        let image = |id: &str, vendor: &str, platform: &str| {
            json!({"id": id, "kind": "oci", "image": format!("r/{id}@sha256:{}", "e".repeat(64)),
                   "platform": platform, "accelerator": {"vendor": vendor}})
        };
        let mut s = spec();
        let envs = s["runtime"]["environments"].as_array_mut().unwrap();
        envs.insert(0, image("cpu-oci", "cpu", "linux/amd64"));
        envs.insert(0, image("cuda-oci", "nvidia", "linux/amd64"));
        s["runtimes"] = json!([]);
        let inv = |arch: &str, container: bool| {
            NodeRuntime::from_inventory(&json!({
                "platform": "PLATFORM_LINUX", "arch": arch, "container_mode": container
            }))
        };
        let pick = |class, node: &NodeRuntime| {
            environment(&s, "trainer", class, node).and_then(|e| e["id"].as_str())
        };
        let amd64 = inv("x86_64", true);
        assert_eq!(amd64.container.as_deref(), Some("linux/amd64"));
        assert_eq!(pick("cpu", &amd64), Some("cpu-oci"));
        assert_eq!(pick("nvidia", &amd64), Some("cuda-oci"));
        assert_eq!(pick("apple", &amd64), None, "never process mode");
        assert_eq!(
            pick("cpu", &inv("aarch64", true)),
            None,
            "an amd64 image on arm64"
        );
        let mac = NodeRuntime::from_inventory(
            &json!({"platform": "PLATFORM_MACOS", "arch": "aarch64", "container_mode": true}),
        );
        assert_eq!(pick("cpu", &mac), None, "no image for darwin/arm64");
        let process = inv("x86_64", false);
        assert_eq!(process.container, None);
        assert_eq!(
            pick("cpu", &process),
            Some("cpu-uv"),
            "uv first in process mode"
        );
        assert_eq!(pick("nvidia", &process), Some("cuda-uv"));
        assert_eq!(
            pick("amd", &process),
            Some("img"),
            "an image-only engine still runs"
        );
    }
}
