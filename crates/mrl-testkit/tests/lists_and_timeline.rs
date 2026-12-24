//! Run and job lists (`?filter=`, `?order_by=`) and the run timeline after outbox retention
//! (`just test-integration`; needs `DATABASE_URL`).

use axum::http::Method;
use mrl_domain::ids::{JobId, ProjectId, RunId};
use mrl_server::modules::events::sweep;
use mrl_server::modules::jobs::{projects::Projects, Chains};
use mrl_server::modules::runs::RunsModule;
use mrl_server::seams::LAUNCH_SECRET_HEADER;
use mrl_server::ServerModule;
use mrl_testkit::pg::{event, TestDb};
use mrl_testkit::server::{TestResponse, TestServer, TEST_SECRET};
use serde_json::Value;
use uuid::Uuid;

/// One project with three runs (state, algorithm), oldest first: `(project, [(run, job)])`.
async fn seed(t: &TestDb) -> (Uuid, Vec<(Uuid, Uuid)>) {
    let (org, ws, prj, exp) = (
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
    );
    t.seed(&format!(
        "INSERT INTO organizations (id, slug, name, kind) VALUES ('{org}', 'me', 'Me', 'personal');
         INSERT INTO workspaces (id, org_id, slug, name) VALUES ('{ws}', '{org}', 'default', 'Default');
         INSERT INTO projects (id, org_id, workspace_id, slug, name)
           VALUES ('{prj}', '{org}', '{ws}', 'p', 'Project');
         INSERT INTO experiments (id, org_id, project_id, name, created_by)
           VALUES ('{exp}', '{org}', '{prj}', 'Experiment', 'seed');"
    ))
    .await;
    let mut runs = Vec::new();
    for (state, algo) in [("FAILED", "sft"), ("RUNNING", "dpo"), ("QUEUED", "sft")] {
        let (r, j, a) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        t.seed(&format!(
            "INSERT INTO runs (id, org_id, project_id, experiment_id, name, kind, algorithm_id,
                 base_model_version_id, submit_key, submit_fingerprint, created_by)
               VALUES ('{r}', '{org}', '{prj}', '{exp}', 'Run', 'TRAIN', '{algo}', '{a}', '{r}', '', 'seed');
             INSERT INTO jobs (id, org_id, project_id, kind, run_id, state, resource_request, retry_policy, created_by)
               VALUES ('{j}', '{org}', '{prj}', 'TRAIN', '{r}', '{state}', '{{}}', '{{}}', 'seed');
             INSERT INTO job_attempts (id, org_id, job_id, attempt_no, epoch, state)
               VALUES ('{a}', '{org}', '{j}', 1, 1, 'EXITED_ERROR');"
        ))
        .await;
        runs.push((r, j));
    }
    (prj, runs)
}

async fn server(t: &TestDb) -> TestServer {
    let db = t.db().clone();
    let runs = RunsModule::with_chains(db.clone(), Chains::new(vec![], vec![], vec![]))
        .with_projects(Projects::registered(&db));
    let modules: Vec<Box<dyn ServerModule>> = vec![Box::new(runs)];
    TestServer::solo(modules).await
}

async fn get(s: &TestServer, path: &str) -> TestResponse {
    // The few characters the filters below use, percent-encoded.
    let path = path
        .replace(' ', "%20")
        .replace('"', "%22")
        .replace('>', "%3E");
    s.request(
        Method::GET,
        &format!("/api/v1{path}"),
        &[(LAUNCH_SECRET_HEADER, TEST_SECRET)],
        axum::body::Body::empty(),
    )
    .await
}

fn ids(r: &TestResponse) -> Vec<String> {
    assert_eq!(r.status, 200, "{}", r.text());
    r.json()["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs DATABASE_URL"]
async fn run_and_job_lists_filter_and_sort() {
    let t = TestDb::new().await;
    let (prj, runs) = seed(&t).await;
    let s = server(&t).await;
    let base = format!("/projects/{}/runs", ProjectId::from_uuid(prj));
    let run = |i: usize| RunId::from_uuid(runs[i].0).to_string();
    let job = |i: usize| JobId::from_uuid(runs[i].1).to_string();

    assert_eq!(ids(&get(&s, &base).await), [run(2), run(1), run(0)]);
    assert_eq!(
        ids(&get(&s, &format!("{base}?filter=state in (RUNNING,QUEUED)")).await),
        [run(2), run(1)]
    );
    assert_eq!(
        ids(&get(
            &s,
            &format!(r#"{base}?filter=algorithm_id = "sft" and state != QUEUED"#)
        )
        .await),
        [run(0)]
    );
    assert_eq!(
        ids(&get(
            &s,
            &format!(r#"{base}?filter=created_at > "2000-01-01T00:00:00Z""#)
        )
        .await)
        .len(),
        3
    );
    // Oldest first, across pages.
    let first = get(&s, &format!("{base}?order_by=created_at asc&limit=2")).await;
    assert_eq!(ids(&first), [run(0), run(1)]);
    let cursor = first.json()["next_cursor"].as_str().unwrap().to_owned();
    let next = get(
        &s,
        &format!("{base}?order_by=created_at asc&limit=2&cursor={cursor}"),
    )
    .await;
    assert_eq!(ids(&next), [run(2)]);

    let bad = get(&s, &format!("{base}?filter=bogus = 1")).await;
    assert_eq!(
        (bad.status, bad.json()["code"].clone()),
        (400, Value::from("MRL-VAL-006"))
    );
    let bad = get(&s, &format!("{base}?order_by=name")).await;
    assert_eq!(
        (bad.status, bad.json()["code"].clone()),
        (400, Value::from("MRL-VAL-005"))
    );

    assert_eq!(
        ids(&get(
            &s,
            "/jobs?filter=state = FAILED or state = QUEUED&order_by=created_at asc"
        )
        .await),
        [job(0), job(2)]
    );
    s.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs DATABASE_URL"]
async fn the_run_timeline_outlives_outbox_retention() {
    let t = TestDb::new().await;
    let (_, runs) = seed(&t).await;
    let (run, job) = runs[0];
    let attempt: Uuid = sqlx::query_scalar("SELECT id FROM job_attempts WHERE job_id = $1")
        .bind(job)
        .fetch_one(t.pool())
        .await
        .unwrap();
    t.write_events(&[
        event("job", job, 1),
        event("attempt", attempt, 1),
        event("job", job, 2),
        // Not a run's: a job with no run, and another kind.
        event("job", Uuid::now_v7(), 1),
        event("node", Uuid::now_v7(), 1),
    ])
    .await;
    t.seed("UPDATE outbox_events SET created_at = now() - interval '8 days'")
        .await;
    // No consumers: every event is past every cursor.
    assert_eq!(sweep(t.db(), &[]).await.unwrap().outbox, 2);
    let s = server(&t).await;
    let timeline = get(&s, &format!("/runs/{}/timeline", RunId::from_uuid(run))).await;
    assert_eq!(timeline.status, 200, "{}", timeline.text());
    let types: Vec<(String, i64)> = timeline.json()["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["aggregate_kind"].as_str().unwrap().to_owned(),
                i["aggregate_seq"].as_i64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        types,
        [("job".into(), 1), ("attempt".into(), 1), ("job".into(), 2)]
    );
    s.shutdown().await.unwrap();
}
