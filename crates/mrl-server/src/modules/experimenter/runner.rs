//! Doc 27 §4.2–4.3: a session opened with `auto` runs Plan → Run → Compare → Report on its
//! own, inside its approval mode and hard limits. It takes one action at a time, waits while
//! a request needs a person or its work is still running, and never applies or promotes a
//! result. A declined request hands the session back to the person. A session with nothing
//! left to do on its own, or whose next step is refused, ends with the reason in its journal.
use super::*;
use crate::modules::tenancy;
use crate::seams::RequestMeta;
use mrl_domain::ids::{ModelVersionId, ProjectId, UserId};

/// Stable call ids, so a retry after a restart replays instead of acting twice.
fn salted(session: Uuid, salt: u128) -> Uuid {
    Uuid::from_u128(session.as_u128() ^ salt)
}
const ADVANCE: u128 = 0xA11;
const EVAL: u128 = 0xE7A1;
const REPORT: u128 = 0x4E9047;

/// One pass: each live automatic session takes at most one action.
pub(crate) async fn tick(lab: &Lab, state: &AppState) -> Result<()> {
    // ponytail: a random 20 per pass, so sessions that only wait cannot starve newer ones;
    // a work queue if thousands run at once.
    let sessions: Vec<(Uuid, Uuid, Uuid, Uuid)> = sqlx::query_as(
        "SELECT s.id,s.org_id,s.project_id,s.owner_id FROM experiment_sessions s
         WHERE NOT s.stopped AND s.deadline>now() AND s.plan->>'auto'='true'
         AND NOT EXISTS(SELECT 1 FROM experiment_journal j WHERE j.session_id=s.id AND (j.state IN ('pending','declined')
             OR (j.state='reserved' AND j.tool<>'suggest') OR j.tool='report'))
         ORDER BY random() LIMIT 20",
    )
    .fetch_all(lab.0.db().pool())
    .await?;
    for (session, org, project, owner) in sessions {
        let Err(e) = one(lab, state, session, project, owner).await else {
            continue;
        };
        tracing::warn!(session = %session, "automatic experiment step: {e}");
        if !retryable(&e) {
            let result = json!({"code":e.code(),"message":e.to_string()});
            finish(lab.0.db(), org, session, "failed", &e.to_string(), result).await?;
        }
    }
    Ok(())
}

/// A refusal (terms, prices, budget, limits, a bad plan) stays a refusal on the next pass.
fn retryable(e: &JobsError) -> bool {
    let status = match e {
        JobsError::Api(a) => a.code.status(),
        JobsError::Domain(p) => p.status,
        _ => return true,
    };
    !status.is_client_error()
        || matches!(
            status,
            axum::http::StatusCode::CONFLICT | axum::http::StatusCode::TOO_MANY_REQUESTS
        )
}

/// Ends a session the runner cannot take further; the journal says why.
async fn finish(
    db: &crate::db::Db,
    org: Uuid,
    session: Uuid,
    state: &str,
    reason: &str,
    result: Value,
) -> Result<()> {
    let mut tx = db.begin().await?;
    sqlx::query("UPDATE experiment_sessions SET stopped=true WHERE id=$1")
        .bind(session)
        .execute(&mut *tx)
        .await?;
    close_pending(&mut tx, org, session, "experimenter").await?;
    let id = Uuid::now_v7();
    sqlx::query("INSERT INTO experiment_journal(session_id,id,ticket,actor,tool,arguments,reason,state,result) VALUES ($1,$2,$2,'experimenter','finish','{}',$3,$4,$5)")
        .bind(session).bind(id).bind(reason).bind(state).bind(result).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

async fn one(lab: &Lab, state: &AppState, session: Uuid, project: Uuid, owner: Uuid) -> Result<()> {
    // One runner per session across core processes; the lock ends with the connection.
    let mut lock = lab.0.db().dedicated().await?;
    if !sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_lock(hashtextextended($1,51100))")
        .bind(session.to_string())
        .fetch_one(&mut lock)
        .await?
    {
        return Ok(());
    }
    // The session owner's own principal, so every existing permission and audit rule applies.
    let principal = tenancy::principal_for(
        lab.0.db(),
        state.config.server.mode,
        UserId::from_uuid(owner),
    )
    .await?;
    let meta = RequestMeta {
        trace_id: Uuid::now_v7().simple().to_string(),
        request_id: format!("experimenter-{session}"),
    };
    let c = Call::new(
        state.clone(),
        lab.clone(),
        RequestContext::new(principal, &meta),
        ProjectId::from_uuid(project).to_string(),
        "runs.submit",
    )
    .await?;
    match act(&c, session).await? {
        true => Ok(()),
        false => {
            finish(
                c.db(),
                c.org,
                session,
                "done",
                "Nothing more to run on its own. Review the results, or start a new session.",
                json!({}),
            )
            .await
        }
    }
}

/// Runs, controls and evaluations of the session that are not finished yet.
async fn busy(c: &Call, session: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM experiment_journal j
            JOIN runs r ON r.submit_key='experiment-'||j.ticket::text AND r.created_by=COALESCE(j.decided_by,j.actor)
            JOIN jobs b ON b.run_id=r.id
            WHERE j.session_id=$1 AND b.state NOT IN ('COMPLETED','CANCELLED','FAILED','REJECTED'))
         OR EXISTS(SELECT 1 FROM experiment_journal j JOIN weight_controls w ON w.id=j.ticket
            JOIN model_versions v ON v.id=w.version_id JOIN jobs b ON b.id=v.job_id
            WHERE j.session_id=$1 AND (b.state NOT IN ('COMPLETED','CANCELLED','FAILED','REJECTED')
              OR (b.state='COMPLETED' AND v.state='IMPORTING')))
         OR EXISTS(SELECT 1 FROM experiment_journal j
            JOIN runs r ON r.submit_key='experiment-'||j.ticket::text AND r.created_by=COALESCE(j.decided_by,j.actor)
            JOIN evaluations e ON e.run_id=r.id WHERE j.session_id=$1 AND e.state='SCORING')",
    )
    .bind(session)
    .fetch_one(c.db().pool())
    .await?)
}

#[derive(sqlx::FromRow)]
struct Done {
    id: Uuid,
    tool: String,
    state: String,
    arguments: Value,
    result: Option<Value>,
}

/// What to do next. Pure, so each phase is tested without a database.
#[derive(Debug, PartialEq)]
enum Next {
    /// Nothing to do yet: a run's output is not registered.
    Wait,
    /// Nothing left to do on its own.
    Done,
    Step,
    Advance,
    Evaluate(String),
    Report,
}

/// `output`: the full-size training run's READY output model version, once registered.
fn next(plan: &Plan, session: Uuid, journal: &[Done], output: Option<&str>) -> Next {
    let template = plan.template.as_ref();
    let control = template.is_some_and(|t| t["control"].is_object());
    let advance = salted(session, ADVANCE ^ 3);
    let advanced = journal.iter().any(|e| e.id == advance);
    let tool = if control {
        "apply_weight_control"
    } else {
        "start_run"
    };
    let pilots: Vec<&Done> = journal
        .iter()
        .filter(|e| e.tool == tool && e.state == "done" && e.id != advance)
        .collect();
    let compare = plan.benchmark.is_some();
    // Leave run slots for one evaluation per pilot plus the baseline, or for the full-size run
    // (and its evaluation with the baseline's).
    let cap = match (control, compare) {
        (true, true) => (plan.max_runs - 1) / 2,
        (true, false) => plan.max_runs,
        (false, true) => plan.max_runs - 3,
        (false, false) => plan.max_runs - 1,
    };
    let suggests = journal.iter().filter(|e| e.tool == "suggest").count();
    if !plan.providers.is_empty()
        && (pilots.len() as i32) < cap
        && suggests < 2 * plan.max_runs as usize
    {
        return Next::Step;
    }
    if !control
        && !advanced
        && !pilots.is_empty()
        && template.is_some_and(|t| t["config"].is_object())
    {
        return Next::Advance;
    }
    if !compare || (!control && !advanced) {
        return Next::Done;
    }
    if !control && output.is_none() {
        return Next::Wait;
    }
    let evaluated = |model: &str| {
        journal
            .iter()
            .any(|e| e.tool == "start_eval" && e.arguments["model_version_id"] == model)
    };
    let (baseline, candidates): (Option<&str>, Vec<&str>) = if control {
        (
            template.and_then(|t| t["model_version_id"].as_str()),
            pilots
                .iter()
                .filter_map(|e| e.result.as_ref()?["model_version_id"].as_str())
                .collect(),
        )
    } else {
        (
            template.and_then(|t| t["base_model_version_id"].as_str()),
            output.into_iter().collect(),
        )
    };
    for model in baseline.into_iter().chain(candidates) {
        if !evaluated(model) {
            return Next::Evaluate(model.to_owned());
        }
    }
    if journal.iter().filter(|e| e.tool == "start_eval").count() > 1 {
        Next::Report
    } else {
        Next::Done
    }
}

/// The READY model version registered from the full-size run's checkpoint, if any.
async fn output(c: &Call, session: Uuid) -> Result<Option<String>> {
    let id: Option<Uuid> = sqlx::query_scalar(
        "SELECT v.id FROM experiment_journal j JOIN model_versions v
            ON v.source_kind='checkpoint' AND v.source_ref->>'run_id'=COALESCE(j.result->>'run_id',j.result->>'id')
         WHERE j.session_id=$1 AND j.id=$2 AND j.tool='start_run' AND j.state='done'
           AND v.org_id=$3 AND v.project_id=$4 AND v.state='READY'
         ORDER BY v.created_at DESC LIMIT 1",
    )
    .bind(session)
    .bind(salted(session, ADVANCE ^ 3))
    .bind(c.org)
    .bind(c.project)
    .fetch_optional(c.db().pool())
    .await?;
    Ok(id.map(|v| ModelVersionId::from_uuid(v).to_string()))
}

/// One action; `false` when the session has nothing left to do on its own.
async fn act(c: &Call, session: Uuid) -> Result<bool> {
    let raw: Value = sqlx::query_scalar("SELECT plan FROM experiment_sessions WHERE id=$1")
        .bind(session)
        .fetch_one(c.db().pool())
        .await?;
    let plan: Plan = decode(raw)?;
    if busy(c, session).await? {
        return Ok(true);
    }
    let journal: Vec<Done> = sqlx::query_as(
        "SELECT id,tool,state,arguments,result FROM experiment_journal WHERE session_id=$1 ORDER BY created_at",
    )
    .bind(session)
    .fetch_all(c.db().pool())
    .await?;
    let training = plan
        .template
        .as_ref()
        .is_some_and(|t| t["config"].is_object());
    let output = if training && plan.benchmark.is_some() {
        output(c, session).await?
    } else {
        None
    };
    match next(&plan, session, &journal, output.as_deref()) {
        Next::Wait => Ok(true),
        Next::Done => Ok(false),
        Next::Step => agent::step(c, session, Uuid::now_v7(), &plan, false)
            .await
            .map(|_| true),
        Next::Advance => agent::step(c, session, salted(session, ADVANCE), &plan, true)
            .await
            .map(|_| true),
        Next::Evaluate(model) => {
            let model_id: ModelVersionId = scope::parse_id(&model, "model version")?;
            let id = salted(session, EVAL ^ model_id.as_uuid().as_u128());
            tools_api::dispatch(
                c,
                tools_api::ExperimentCall {
                    session: session.to_string(),
                    id: id.to_string(),
                    name: "start_eval".into(),
                    arguments: json!({"model_version_id":model,"benchmark":plan.benchmark}),
                },
            )
            .await
            .map(|_| true)
        }
        Next::Report => agent::report(c, session, salted(session, REPORT), &plan, false)
            .await
            .map(|_| true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(template: Value, benchmark: Option<&str>, providers: usize) -> Plan {
        decode(json!({"goal":"Improve accuracy","variables":{"ratio":[0,1]},"success":"accuracy","guards":[],
            "max_runs":5,"wall_seconds":3600,"max_gpu_hours":1,"machines":[NodeId::new()],"providers":vec!["prv_x";providers],
            "max_spend":1,"auto":true,"template":template,"benchmark":benchmark}))
        .unwrap()
    }
    fn entry(id: Uuid, tool: &str, arguments: Value, result: Value) -> Done {
        Done {
            id,
            tool: tool.into(),
            state: "done".into(),
            arguments,
            result: Some(result),
        }
    }

    #[test]
    fn weight_sessions_search_then_evaluate_then_report() {
        let s = Uuid::now_v7();
        let p = plan(
            json!({"model_version_id":"mv_base","control":{"method":"linear"}}),
            Some("bsv_1"),
            1,
        );
        let mut journal = vec![];
        assert_eq!(next(&p, s, &journal, None), Next::Step);
        // Five runs: the baseline evaluation plus two pilots and their evaluations.
        for model in ["mv_a", "mv_b"] {
            journal.push(entry(
                Uuid::now_v7(),
                "apply_weight_control",
                json!({}),
                json!({"model_version_id":model}),
            ));
        }
        assert_eq!(
            next(&p, s, &journal, None),
            Next::Evaluate("mv_base".into())
        );
        for model in ["mv_base", "mv_a"] {
            journal.push(entry(
                Uuid::now_v7(),
                "start_eval",
                json!({"model_version_id":model}),
                json!({}),
            ));
        }
        assert_eq!(next(&p, s, &journal, None), Next::Evaluate("mv_b".into()));
        journal.push(entry(
            Uuid::now_v7(),
            "start_eval",
            json!({"model_version_id":"mv_b"}),
            json!({}),
        ));
        assert_eq!(next(&p, s, &journal, None), Next::Report);
    }

    #[test]
    fn training_sessions_run_pilots_then_one_full_size_run() {
        let s = Uuid::now_v7();
        let p = plan(json!({"config":{"engine":{"max_steps":10}}}), None, 1);
        let mut journal: Vec<Done> = (0..4)
            .map(|_| entry(Uuid::now_v7(), "start_run", json!({}), json!({})))
            .collect();
        assert_eq!(next(&p, s, &journal, None), Next::Advance);
        journal.push(entry(
            salted(s, ADVANCE ^ 3),
            "start_run",
            json!({}),
            json!({}),
        ));
        assert_eq!(next(&p, s, &journal, None), Next::Done);
    }

    #[test]
    fn training_sessions_with_a_benchmark_evaluate_the_full_size_output_then_report() {
        let s = Uuid::now_v7();
        let p = plan(
            json!({"base_model_version_id":"mv_base","config":{"engine":{"max_steps":10}}}),
            Some("bsv_1"),
            1,
        );
        // Five runs: two pilots, the full-size run, and two evaluations.
        let mut journal: Vec<Done> = (0..2)
            .map(|_| entry(Uuid::now_v7(), "start_run", json!({}), json!({})))
            .collect();
        assert_eq!(next(&p, s, &journal, None), Next::Advance);
        journal.push(entry(
            salted(s, ADVANCE ^ 3),
            "start_run",
            json!({}),
            json!({}),
        ));
        assert_eq!(
            next(&p, s, &journal, None),
            Next::Wait,
            "output not registered"
        );
        let out = Some("mv_full");
        assert_eq!(next(&p, s, &journal, out), Next::Evaluate("mv_base".into()));
        journal.push(entry(
            Uuid::now_v7(),
            "start_eval",
            json!({"model_version_id":"mv_base"}),
            json!({}),
        ));
        assert_eq!(next(&p, s, &journal, out), Next::Evaluate("mv_full".into()));
        journal.push(entry(
            Uuid::now_v7(),
            "start_eval",
            json!({"model_version_id":"mv_full"}),
            json!({}),
        ));
        assert_eq!(next(&p, s, &journal, out), Next::Report);
    }

    #[test]
    fn refusals_end_the_session_and_outages_retry() {
        assert!(!retryable(&invalid("Set both token prices first.")));
        assert!(retryable(&JobsError::changed("session")));
        assert!(retryable(&JobsError::Api(crate::error::ApiError::new(
            crate::error::ErrorCode::Unavailable,
            "down"
        ))));
    }

    #[test]
    fn failed_suggestions_stop_after_twice_the_run_limit() {
        let s = Uuid::now_v7();
        let p = plan(json!({"config":{"engine":{"max_steps":10}}}), None, 1);
        let journal: Vec<Done> = (0..10)
            .map(|_| Done {
                state: "failed".into(),
                ..entry(Uuid::now_v7(), "suggest", json!({}), json!({}))
            })
            .collect();
        assert_eq!(next(&p, s, &journal, None), Next::Done);
    }
}
