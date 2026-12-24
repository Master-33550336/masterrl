//! Launch contributor: an evaluation's checkpoint subject, fully verified (P23's
//! `require_full_verification`: every byte re-hashed in a background task unless that was
//! already done and the objects are unchanged; the launch waits for it as a transient), staged as the `subject` folder input. Model version
//! subjects are staged as `model` by P26's contributor; the suite's datasets as
//! `dataset_<n>` by P27's. The suite's benchmark versions are staged here, each as the folder
//! `benchmark_<n>` (its `dataset.json` and shards).

use super::{benchmarks, storage, store, submission::SUBJECT_INPUT};
use crate::db::Db;
use crate::modules::artifacts::InputFile;
use crate::modules::jobs::{AttemptRow, JobRow, JobsError};
use crate::modules::scheduler::pipeline::{
    Admission, AdmissionPolicy, LaunchContributor, LaunchError, LaunchPlan, Placement, PoolInfo,
    QueuedJob,
};
use crate::modules::scheduler::SchedError;
use mrl_domain::failure::FailureClass;

/// See the module docs.
pub struct EvalInputs {
    db: Db,
}

impl EvalInputs {
    /// Reads evaluations from `db`; verifies checkpoints with the evals module's service.
    pub fn new(db: Db) -> Self {
        Self { db }
    }
}

fn hex(bytes: &[u8]) -> String {
    super::spec::hex(bytes)
}

impl EvalInputs {
    async fn benchmarks(
        &self,
        eval: &store::EvaluationRow,
        plan: &mut LaunchPlan,
    ) -> Result<(), LaunchError> {
        let transient = |e: &dyn std::fmt::Display| {
            LaunchError::Transient(format!("the database did not answer: {e}"))
        };
        let Some(version) = store::version(&self.db, eval.suite_version_id)
            .await
            .map_err(|e| transient(&e))?
        else {
            return Ok(());
        };
        if version.benchmark_version_ids.is_empty() {
            return Ok(());
        }
        let shared = storage::lookup(&self.db).ok_or_else(|| {
            LaunchError::Transient("evaluation storage is not available yet".into())
        })?;
        let org = crate::modules::checkpoints::service::storage_org(eval.org_id);
        for (n, id) in version.benchmark_version_ids.iter().enumerate() {
            let v = benchmarks::store::version(&self.db, *id)
                .await
                .map_err(|e| transient(&e))?
                .filter(|v| v.org_id == eval.org_id && v.state == "READY")
                .ok_or_else(|| {
                    LaunchError::Fail(
                        FailureClass::UserConfig,
                        "A benchmark version this evaluation reads is no longer ready.".into(),
                    )
                })?;
            let files = benchmarks::jobs::folder(
                &shared.store,
                &org,
                &v,
                &benchmarks::jobs::staged_name(n),
            )
            .await
            .map_err(LaunchError::from)?;
            plan.inputs.extend(files);
        }
        Ok(())
    }
}

/// Admission (GB-4): an evaluation of a checkpoint waits in the queue, with no attempt and
/// no retry spent, while the checkpoint's full re-hash runs in the background (this starts
/// it). Anything else wrong with the checkpoint is left for the launch to report.
/// ponytail: asked once per pool per tick (a size and tag check per file once verified).
pub struct CheckpointVerified(pub Db);

#[async_trait::async_trait]
impl AdmissionPolicy for CheckpointVerified {
    fn name(&self) -> &'static str {
        "eval_checkpoint_verified"
    }

    async fn admit(&self, q: &QueuedJob, _pool: &PoolInfo) -> Result<Admission, SchedError> {
        let Some(run) = q.job.run_id.filter(|_| q.job.kind == "EVAL") else {
            return Ok(Admission::Admit);
        };
        let Some(ckpt) = store::evaluation_of_run(&self.0, run)
            .await?
            .and_then(|e| e.checkpoint_id)
        else {
            return Ok(Admission::Admit);
        };
        let Some(service) = storage::lookup(&self.0).and_then(|s| s.checkpoints) else {
            return Ok(Admission::Admit);
        };
        let verifying = crate::modules::checkpoints::codes::VERIFYING;
        Ok(
            match service
                .require_verified_within(ckpt, std::time::Duration::ZERO)
                .await
            {
                Err(e) if e.code() == verifying.to_string() => Admission::Hold {
                    code: verifying.to_string(),
                    message: "Waiting while every file of the checkpoint is checked.".into(),
                },
                _ => Admission::Admit,
            },
        )
    }
}

#[async_trait::async_trait]
impl LaunchContributor for EvalInputs {
    fn name(&self) -> &'static str {
        "eval_inputs"
    }

    async fn contribute(
        &self,
        job: &JobRow,
        _attempt: &AttemptRow,
        _placement: &Placement,
        plan: &mut LaunchPlan,
    ) -> Result<(), LaunchError> {
        let transient = |e: &dyn std::fmt::Display| {
            LaunchError::Transient(format!("the database did not answer: {e}"))
        };
        let Some(run) = job.run_id.filter(|_| job.kind == "EVAL") else {
            return Ok(());
        };
        let Some(eval) = store::evaluation_of_run(&self.db, run)
            .await
            .map_err(|e| transient(&e))?
        else {
            return Ok(());
        };
        self.benchmarks(&eval, plan).await?;
        let Some(ckpt) = eval.checkpoint_id else {
            return Ok(());
        };
        let service = storage::lookup(&self.db)
            .and_then(|s| s.checkpoints)
            .ok_or_else(|| {
                LaunchError::Transient("checkpoint verification is not available yet".into())
            })?;
        let row = match service
            .require_verified_within(ckpt, std::time::Duration::ZERO)
            .await
        {
            Ok(row) => row,
            // GB-4: admission holds the job until the re-hash is done; this is the rare race
            // where the files changed after admission.
            Err(e) if e.code() == crate::modules::checkpoints::codes::VERIFYING.to_string() => {
                return Err(LaunchError::Transient(
                    "the checkpoint is still being verified".into(),
                ))
            }
            Err(JobsError::Domain(p)) => {
                return Err(LaunchError::Fail(
                    FailureClass::UserConfig,
                    format!(
                        "The checkpoint this evaluation reads can't be used: {}",
                        p.detail
                    ),
                ))
            }
            Err(JobsError::Api(a)) if a.code == crate::error::ErrorCode::NotFound => {
                return Err(LaunchError::Fail(
                    FailureClass::UserConfig,
                    "The checkpoint this evaluation reads is no longer available.".into(),
                ))
            }
            Err(e) => {
                return Err(LaunchError::Transient(format!(
                    "the checkpoint could not be verified: {e}"
                )))
            }
        };
        let files = service.files(row.id).await.map_err(|e| transient(&e))?;
        for f in files {
            if f.path == "checkpoint-manifest.json" {
                continue;
            }
            plan.inputs.push(InputFile {
                name: SUBJECT_INPUT.into(),
                key: f.object_key,
                sha256: hex(&f.sha256),
                size: u64::try_from(f.size_bytes).unwrap_or_default(),
                local_path: format!("{SUBJECT_INPUT}/{}", f.path),
            });
        }
        Ok(())
    }
}
