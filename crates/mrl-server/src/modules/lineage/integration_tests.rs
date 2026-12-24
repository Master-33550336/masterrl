//! The Solo owner reads lineage and artifacts of orgs made with `POST /orgs`
//! (`mrl dev seed`, onboarding), whose items are stored under that org, not `local`.
use crate::{
    pg::TestDb,
    supabase::{
        core::{Auth, CoreServer},
        MockSupabase,
    },
};
use axum::http::Method;
use mrl_domain::ids::{ArtifactId, DatasetVersionId, ModelVersionId, OrgId, ProjectId, RunId};
use mrl_server::Mode;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn solo_owner_reads_lineage_of_orgs_made_with_post_orgs() {
    let sb = MockSupabase::start().await;
    let cfg = crate::supabase::core::config(Mode::Solo, &sb);
    let core = CoreServer::try_start(cfg, TestDb::new().await, Arc::default())
        .await
        .unwrap();
    let made = core
        .call(
            Method::POST,
            "/api/v1/orgs",
            &Auth::Launch,
            Some(json!({"slug": "lab", "name": "Lab"})),
        )
        .await;
    assert_eq!(made.status, 201, "{}", made.text());
    let org_text = made.json()["id"].as_str().unwrap().to_owned();
    let o = org_text.parse::<OrgId>().unwrap().as_uuid();
    let (ws, p, m, mv, d, dsv, e, r, art) = (
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
    );
    let prj = ProjectId::from_uuid(p);
    core.db.seed(&format!(
        "INSERT INTO workspaces(id,org_id,slug,name) VALUES ('{ws}','{o}','main','Main');
         INSERT INTO projects(id,org_id,workspace_id,slug,name) VALUES ('{p}','{o}','{ws}','demo','Demo');
         INSERT INTO models (id,org_id,project_id,name,created_by) VALUES ('{m}','{o}','{p}','tiny','seed');
         INSERT INTO model_versions (id,org_id,project_id,model_id,seq,kind,source_kind,source_ref,state,license_kind,license_sha256,weights_sha256,manifest_sha256,model_type,created_by)
         VALUES ('{mv}','{o}','{p}','{m}',1,'full_weights','upload','{{}}','READY','spdx',decode(repeat('ab',32),'hex'),decode(repeat('cd',32),'hex'),decode(repeat('ef',32),'hex'),'llama','seed');
         INSERT INTO datasets (id, org_id, project_id, name, created_by) VALUES ('{d}', '{o}', '{p}', 'chats', 'seed');
         INSERT INTO dataset_versions (id, org_id, dataset_id, seq, schema_id, state, source_kind, row_count, content_sha256, created_by, ready_at)
         VALUES ('{dsv}', '{o}', '{d}', 1, 'sft.messages.v1', 'READY', 'upload', 1, decode(repeat('11', 32), 'hex'), 'seed', now());
         INSERT INTO experiments (id, org_id, project_id, name, created_by) VALUES ('{e}', '{o}', '{p}', 'Experiment', 'seed');
         INSERT INTO runs (id, org_id, project_id, experiment_id, name, kind, algorithm_id, base_model_version_id, submit_key, submit_fingerprint, created_by)
         VALUES ('{r}', '{o}', '{p}', '{e}', 'Run', 'TRAIN', 'sft', '{mv}', '{r}', '', 'seed');
         INSERT INTO lineage_edges (org_id, from_kind, from_id, relation, to_kind, to_id)
         VALUES ('{org_text}', 'run', '{r}', 'trained_on', 'dsv', '{dsv}'),
                ('{org_text}', 'run', '{r}', 'trained_on', 'mv', '{mv}');
         INSERT INTO artifacts (id, org_id, project_id, name, kind, prefix, manifest, size_bytes, state, created_by, committed_at)
         VALUES ('{art}', '{org_text}', '{prj}', 'notes', 'other', 'artifacts/{art}/',
           '{{\"schema_version\":\"artifact-manifest/v1\",\"kind\":\"other\",\"created_at\":\"2026-12-24T00:00:00Z\",\"files\":[]}}',
           0, 'COMMITTED', 'seed', now());"
    )).await;
    let run = RunId::from_uuid(r).to_string();
    let roots = [
        ModelVersionId::from_uuid(mv).to_string(),
        DatasetVersionId::from_uuid(dsv).to_string(),
        run.clone(),
    ];
    for root in &roots {
        let got = core
            .call(
                Method::GET,
                &format!("/api/v1/lineage/{root}"),
                &Auth::Launch,
                None,
            )
            .await;
        assert_eq!(got.status, 200, "{root}: {}", got.text());
        let graph: Value = got.json();
        let ids: Vec<&str> = graph["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["id"].as_str().unwrap())
            .collect();
        assert!(ids.contains(&run.as_str()), "{root}: {graph}");
        assert!(
            !graph["edges"].as_array().unwrap().is_empty(),
            "{root}: {graph}"
        );
    }
    let art = ArtifactId::from_uuid(art);
    let got = core
        .call(
            Method::GET,
            &format!("/api/v1/artifacts/{art}"),
            &Auth::Launch,
            None,
        )
        .await;
    assert_eq!(got.status, 200, "{}", got.text());
    core.stop().await;
}
