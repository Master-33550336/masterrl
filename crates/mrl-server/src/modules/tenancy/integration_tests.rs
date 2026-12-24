//! PostgreSQL tests for org settings: the experimental-method toggle (GB-1).

use crate::pg::TestDb;
use crate::supabase::core::{Auth, CoreServer};
use crate::supabase::{MockSupabase, MockUser};
use axum::http::Method;
use mrl_domain::ids::{OrgId, UserId, WorkspaceId};
use mrl_domain::rbac::Role;
use mrl_server::config::Mode;
use mrl_server::modules::submission::policy::experimental_allowed;
use mrl_server::modules::tenancy::{self, Scope};
use serde_json::{json, Value};
use std::sync::Arc;

async fn member(core: &CoreServer, sb: &MockSupabase, org: OrgId, role: Role) -> Auth {
    let handle = role.as_str();
    let person = MockUser::new(&format!("{handle}@example.com"), handle);
    let auth = Auth::Bearer(sb.access_token(&person, 600));
    let response = core.call(Method::GET, "/api/v1/auth/me", &auth, None).await;
    assert_eq!(response.status, 200, "{}", response.text());
    let user = sqlx::query_scalar("SELECT id FROM users WHERE supabase_user_id = $1")
        .bind(person.id)
        .fetch_one(core.db.pool())
        .await
        .unwrap();
    let mut tx = core.db.db().begin().await.unwrap();
    tenancy::bind_role(&mut tx, org, UserId::from_uuid(user), role, Scope::Org)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    auth
}

#[tokio::test]
#[ignore = "needs PostgreSQL"]
async fn the_owner_turns_experimental_methods_on_per_workspace() {
    let sb = MockSupabase::start().await;
    let core = CoreServer::start(Mode::Team, &sb, TestDb::new().await, Arc::default()).await;
    let (org, ws, other) = (OrgId::new(), WorkspaceId::new(), WorkspaceId::new());
    sqlx::query(
        "INSERT INTO organizations (id, slug, name, kind) VALUES ($1, 'lab', 'Lab', 'team')",
    )
    .bind(org.as_uuid())
    .execute(core.db.pool())
    .await
    .unwrap();
    for (id, slug) in [(ws, "a"), (other, "b")] {
        sqlx::query("INSERT INTO workspaces (id, org_id, slug, name) VALUES ($1, $2, $3, $3)")
            .bind(id.as_uuid())
            .bind(org.as_uuid())
            .bind(slug)
            .execute(core.db.pool())
            .await
            .unwrap();
    }
    let owner = member(&core, &sb, org, Role::Owner).await;
    let maintainer = member(&core, &sb, org, Role::Maintainer).await;
    let path = format!("/api/v1/orgs/{org}/settings");
    let stored = || async {
        sqlx::query_scalar::<_, Value>(
            "SELECT settings -> 'experimental_methods' FROM organizations WHERE id = $1",
        )
        .bind(org.as_uuid())
        .fetch_one(core.db.pool())
        .await
        .unwrap()
    };

    let res = core.call(Method::GET, &path, &maintainer, None).await;
    assert_eq!(res.status, 200, "{}", res.text());
    assert_eq!(res.json()["experimental_methods"], json!(false));
    let first = res.json()["etag"].as_str().unwrap().to_owned();
    assert_eq!(res.headers["etag"].to_str().unwrap(), first);

    // Lower-case ids are stored in the canonical form the policy compares.
    let on = json!({"experimental_methods": [ws.to_string().to_lowercase(), ws.to_string()]});
    let res = core
        .call(Method::PATCH, &path, &maintainer, Some(on.clone()))
        .await;
    assert_eq!(res.status, 403, "{}", res.text());

    let if_match = [("if-match", first.as_str())];
    let res = core
        .call_with(Method::PATCH, &path, &owner, Some(on.clone()), &if_match)
        .await;
    assert_eq!(res.status, 200, "{}", res.text());
    assert_eq!(res.json()["experimental_methods"], json!([ws.to_string()]));
    assert_ne!(res.json()["etag"], json!(first));
    // A second save from the same (now stale) read is refused, not lost.
    let res = core
        .call_with(Method::PATCH, &path, &owner, Some(on), &if_match)
        .await;
    assert_eq!(res.status, 412, "{}", res.text());
    // The submission policy reads the same value: on here, off in the other workspace.
    let value = stored().await;
    assert!(experimental_allowed(&value, Some(ws.as_uuid())));
    assert!(!experimental_allowed(&value, Some(other.as_uuid())));
    let audited: Value = sqlx::query_scalar(
        "SELECT details FROM audit_events WHERE action = 'tenancy.manage_org' AND target = $1",
    )
    .bind(org.to_string())
    .fetch_one(core.db.pool())
    .await
    .unwrap();
    assert_eq!(audited["experimental_methods"], json!([ws.to_string()]));

    // A workspace of another org, or not a workspace id at all, is refused.
    for bad in [
        json!([WorkspaceId::new().to_string()]),
        json!(["nope"]),
        json!("yes"),
    ] {
        let res = core
            .call(
                Method::PATCH,
                &path,
                &owner,
                Some(json!({"experimental_methods": bad})),
            )
            .await;
        assert!(matches!(res.status, 400 | 422), "{bad}: {}", res.text());
    }
    assert_eq!(stored().await, json!([ws.to_string()]));

    let res = core
        .call(
            Method::PATCH,
            &path,
            &owner,
            Some(json!({"experimental_methods": true})),
        )
        .await;
    assert_eq!(res.status, 200, "{}", res.text());
    assert!(experimental_allowed(&stored().await, Some(other.as_uuid())));
    let res = core.call(Method::GET, &path, &owner, None).await;
    assert_eq!(res.json()["experimental_methods"], json!(true));
}
