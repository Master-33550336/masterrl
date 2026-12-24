//! Archive only the audit rates. Never send training samples to another provider.
//! ponytail: bounded serde checks of archived completions run in the core (ADR draft, D-12).
use super::{DUPLICATES, INPUT};
use crate::app::{ServerModule, Task};
use crate::config::Role;
use crate::db::Db;
use crate::modules::{
    artifacts::{ArtifactStore, ArtifactsModule},
    telemetry::{
        self,
        ingest::{Delivery, Owner},
        Ingest, MetricObservers,
    },
};
use mrl_proto::{
    agent::v1::Lane,
    worker::v1::{MetricKind, MetricPoint},
};
use serde::Deserialize;
use std::{sync::Arc, time::Duration};
use uuid::Uuid;

#[derive(Deserialize)]
struct Batch {
    samples: Vec<Answer>,
}
#[derive(Deserialize)]
struct Answer {
    completion: String,
    reward_total: Option<f64>,
    #[serde(default)]
    group_id: String,
}

/// An answer the independent check rejects: empty, or one word repeated 8+ times. A
/// truncated answer is not rejected: a rule reward run that hits its length cap is normal.
fn rejected(answer: &Answer) -> bool {
    let text = answer.completion.trim();
    if text.is_empty() {
        return true;
    }
    let mut words = text.split_whitespace();
    let first = words.next();
    let mut repeats = 1;
    for word in words {
        if Some(word) != first {
            return false;
        }
        repeats += 1;
    }
    repeats >= 8
}

/// Fewer scored answers than this say nothing about the batch's top quarter.
const MIN_SCORED: usize = 8;

// Only the ranking uses the policy reward. The checks themselves are independent.
fn rate(batch: Batch) -> Option<f64> {
    let mut ranked: Vec<_> = batch
        .samples
        .into_iter()
        .filter_map(|a| Some((a.reward_total?, a)))
        .collect();
    if ranked.len() < MIN_SCORED {
        return None;
    }
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    let floor = ranked.last()?.0;
    let threshold = ranked.get(ranked.len().saturating_sub(1) / 4)?.0;
    if threshold <= floor {
        // No spread above the lowest score: nothing stands out as "top".
        return None;
    }
    let mut total = 0;
    let mut failed = 0;
    for (_, answer) in ranked.iter().take_while(|(v, _)| *v >= threshold) {
        total += 1;
        failed += i32::from(rejected(answer));
    }
    Some(f64::from(failed) / f64::from(total))
}

/// Share of completions identical to another completion of their prompt group (mode collapse).
/// Groups of one say nothing and are left out.
fn duplicates(batch: &Batch) -> Option<f64> {
    let mut groups: std::collections::HashMap<&str, Vec<&str>> = Default::default();
    for answer in &batch.samples {
        groups
            .entry(answer.group_id.as_str())
            .or_default()
            .push(answer.completion.trim());
    }
    let (mut total, mut same) = (0usize, 0usize);
    for texts in groups.values().filter(|t| t.len() > 1) {
        total += texts.len();
        same += texts
            .iter()
            .filter(|t| texts.iter().filter(|o| o == t).count() > 1)
            .count();
    }
    (total > 0).then(|| same as f64 / total as f64)
}

#[derive(sqlx::FromRow)]
struct Archive {
    id: i64,
    org_id: Uuid,
    run_id: Uuid,
    attempt_id: Uuid,
    attempt_no: i32,
    step: i64,
    object_key: String,
    sha256: String,
}

/// A receipt for the archive id is committed in the same transaction as the metric.
#[derive(Clone)]
pub(crate) struct Audit {
    db: Db,
    store: Arc<ArtifactStore>,
    ingest: Arc<Ingest>,
}
impl Audit {
    pub(crate) fn new(db: &Db, config: &crate::Config) -> Self {
        let store = ArtifactsModule::new(db.clone(), config).store();
        let ingest = Arc::new(Ingest::new(
            db.clone(),
            store.clone(),
            MetricObservers::global(),
            config.live.max_series_per_run,
        ));
        Self {
            db: db.clone(),
            store,
            ingest,
        }
    }
    async fn tick(&self, after: i64) -> Result<i64, sqlx::Error> {
        // Rotate past unavailable objects so one broken archive cannot block other runs.
        let rows=sqlx::query_as::<_,Archive>("SELECT s.id,s.org_id,s.run_id,s.attempt_id,a.attempt_no,s.step,s.object_key,s.sha256
            FROM samples s JOIN job_attempts a ON a.id=s.attempt_id AND a.org_id=s.org_id
            JOIN jobs j ON j.id=a.job_id AND j.current_attempt_id=a.id AND j.org_id=s.org_id AND j.run_id=s.run_id
            JOIN runs r ON r.id=s.run_id AND r.org_id=s.org_id AND r.project_id=j.project_id
            JOIN reward_versions v ON v.id=r.reward_version_id AND v.org_id=r.org_id AND v.project_id=r.project_id
            WHERE s.id>$1 AND j.kind='TRAIN' AND j.state='RUNNING' AND a.state='RUNNING' AND a.epoch=j.epoch
            AND s.count>0 AND s.sha256 IS NOT NULL AND s.reward_max IS NOT NULL
            AND NOT EXISTS(SELECT 1 FROM telemetry_receipts t WHERE t.node_id=$2 AND t.stream=$3 AND t.seq=s.id)
            ORDER BY s.id LIMIT 16")
            .bind(after).bind(Uuid::nil()).bind(Lane::Telemetry as i32).fetch_all(self.db.pool()).await?;
        for row in &rows {
            if let Err(error) = self.inspect(row).await {
                tracing::warn!(archive=row.id,%error,"Could not audit the archived rewards");
            }
        }
        Ok(rows.last().map_or(0, |r| r.id))
    }
    async fn inspect(&self, row: &Archive) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let store = self
            .store
            .org_store(&telemetry::storage_org(row.org_id))
            .await?;
        if store.head(&row.object_key).await?.size > 16 << 20 {
            return Err("Sample batch exceeds the audit size limit.".into());
        }
        let bytes = store.get(&row.object_key).await?;
        if telemetry::ingest::sha256_hex(&bytes) != row.sha256 {
            return Err("Invalid sample checksum.".into());
        }
        let batch: Batch = serde_json::from_slice(&bytes)?;
        let collapse = duplicates(&batch);
        let Some(value) = rate(batch) else {
            return Ok(());
        };
        let step: u64 = row.step.try_into()?;
        let point = |name: &str, value| MetricPoint {
            name: name.into(),
            step,
            value,
            kind: MetricKind::Delayed as i32,
            ..Default::default()
        };
        // Both readings go in one delivery, so D-RH-04 sees them at the same step.
        let mut points = vec![point(INPUT, value)];
        points.extend(collapse.map(|share| point(DUPLICATES, share)));
        self.ingest
            .metrics(
                Owner {
                    org: row.org_id,
                    run: row.run_id,
                    attempt: row.attempt_id,
                    attempt_no: row.attempt_no,
                },
                Delivery {
                    node: Uuid::nil(),
                    stream: Lane::Telemetry,
                    seq: row.id.try_into()?,
                },
                None,
                &points,
            )
            .await?;
        Ok(())
    }
}
impl ServerModule for Audit {
    fn name(&self) -> &'static str {
        "reward-audit"
    }
    fn background_tasks(&self) -> Vec<Task> {
        let audit = self.clone();
        vec![Task::new(
            "reward-audit",
            Role::Background,
            move |stop| async move {
                let mut tick = tokio::time::interval(Duration::from_secs(5));
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                let mut cursor = 0;
                loop {
                    tokio::select! {
                        ()=stop.cancelled()=>return Ok(()),
                        _=tick.tick()=>match audit.tick(cursor).await {
                            Ok(next)=>cursor=next,
                            Err(error)=>tracing::warn!(%error,"Could not scan archived rewards"),
                        }
                    }
                }
            },
        )]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn ranks_include_ties_and_ignore_low_scores() {
        let answer = |text: &str, score| Answer {
            completion: text.into(),
            reward_total: Some(score),
            group_id: String::new(),
        };
        let low = || answer("x", 0.);
        let batch = |top: Vec<Answer>| {
            let mut samples = top;
            samples.extend((0..6).map(|_| low()));
            rate(Batch { samples })
        };
        // Ties at the top all count; the low scores never do.
        assert_eq!(batch(vec![answer("ok", 4.), answer(" ", 4.)]), Some(0.5));
        assert_eq!(
            batch(vec![answer("a a a a a a a a", 2.), answer("ok", 1.)]),
            Some(0.5)
        );
        // A truncated answer (as archived) is not a rejection.
        let mut rows = vec![json!({"completion": "ok", "reward_total": 4.0, "truncated": true}); 2];
        rows.extend(vec![
            json!({"completion": "x", "reward_total": 0.0, "truncated": true});
            6
        ]);
        let batch: Batch = serde_json::from_value(json!({ "samples": rows })).unwrap();
        assert_eq!(rate(batch), Some(0.));
    }

    #[test]
    fn small_or_flat_batches_say_nothing() {
        let answer = |text: &str, score| Answer {
            completion: text.into(),
            reward_total: Some(score),
            group_id: String::new(),
        };
        assert_eq!(rate(Batch { samples: vec![] }), None);
        let few = (0..MIN_SCORED - 1).map(|i| answer(" ", f64::from(i as u8)));
        assert_eq!(
            rate(Batch {
                samples: few.collect()
            }),
            None
        );
        // A rule reward that scores every answer alike: every answer ties, none is "top".
        let flat = (0..32).map(|_| answer(" ", 1.));
        assert_eq!(
            rate(Batch {
                samples: flat.collect()
            }),
            None
        );
    }

    #[test]
    fn duplicates_count_identical_answers_within_groups_only() {
        let answer = |group: &str, text: &str| Answer {
            completion: text.into(),
            reward_total: Some(1.),
            group_id: group.into(),
        };
        let batch = |samples| Batch { samples };
        // Group a: two of three identical; group b: all different; c is a single answer.
        let mixed = batch(vec![
            answer("a", "x"),
            answer("a", " x "),
            answer("a", "y"),
            answer("b", "x"),
            answer("b", "z"),
            answer("c", "x"),
        ]);
        assert_eq!(duplicates(&mixed), Some(2. / 5.));
        assert_eq!(duplicates(&batch(vec![answer("a", "x")])), None);
        let collapsed = batch(vec![answer("a", "x"), answer("a", "x")]);
        assert_eq!(duplicates(&collapsed), Some(1.));
    }
}
