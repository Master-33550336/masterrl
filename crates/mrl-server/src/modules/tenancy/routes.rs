//! Tenancy endpoints (Doc 09 §6.3): `GET|POST /orgs`, `GET|POST /orgs/{org}/workspaces`,
//! `GET|POST /workspaces/{ws}/projects`. Bodies `{slug, name}`; lists are cursor pages.
//! `GET|PATCH /orgs/{org}/settings`: org settings the product reads (today the experimental
//! method toggle, Doc 05 §18 row 21), read with `tenancy.read`, changed with
//! `tenancy.manage_org` (the org owner) and audited.
//!
//! RBAC: listing your orgs needs only a sign-in; creating an org needs `admin.manage`
//! (the platform owner); reading a level needs `tenancy.read` and creating inside it
//! `tenancy.manage_projects` (owner or maintainer of the parent). Another org's ids → 404.
//! Members endpoints are P43's.

use super::{acting_user, bind_role, Scope};
use crate::app::AppState;
use crate::db::Db;
use crate::error::{ApiError, ErrorCode, FieldError};
use crate::http::etag;
use crate::http::pagination::{Page, PageQuery, PageRequest};
use crate::modules::audit;
use crate::modules::auth::problem::{Coded, Fail};
use crate::modules::auth::{commit, db_error};
use crate::seams::{AuditOutcome, RequestContext, Resource};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};
use mrl_domain::ids::{OrgId, ProjectId, WorkspaceId};
use mrl_domain::rbac::Role;
use serde::{Deserialize, Serialize};
use std::str::FromStr;
use time::OffsetDateTime;
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

/// Code: the slug is taken at this level.
pub const SLUG_TAKEN: &str = "MRL-CONFLICT-160";

pub(super) fn router(db: Db) -> Router<AppState> {
    Router::new()
        .route("/me/scopes", get(my_scopes))
        .route("/orgs", get(list_orgs).post(create_org))
        .route(
            "/orgs/{org}/settings",
            get(org_settings).patch(set_org_settings),
        )
        .route(
            "/orgs/{org}/workspaces",
            get(list_workspaces).post(create_workspace),
        )
        .route(
            "/workspaces/{ws}/projects",
            get(list_projects).post(create_project),
        )
        .layer(Extension(db))
        .layer(axum::middleware::from_fn(
            crate::modules::auth::problem::render,
        ))
}

pub(super) fn doc() -> utoipa::openapi::OpenApi {
    TenancyDoc::openapi()
}

#[derive(OpenApi)]
#[openapi(
    paths(my_scopes, list_orgs, create_org, org_settings, set_org_settings, list_workspaces, create_workspace, list_projects, create_project),
    components(schemas(NewItem, Org, OrgSettings, OrgSettingsPatch, ExperimentalMethods, Workspace, Project, ScopeTree, ScopeOrg, ScopeWorkspace, ScopeProject)),
    tags((name = "tenancy", description = "Orgs, workspaces and projects."))
)]
struct TenancyDoc;

/// A new org, workspace or project.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewItem {
    /// Short name used in addresses: 1–63 lower-case letters, digits and `-`, starting with a letter or digit.
    pub slug: String,
    /// Display name, 1–100 characters.
    pub name: String,
}

/// An org.
#[derive(Debug, Serialize, ToSchema)]
pub struct Org {
    /// `org_…`.
    pub id: String,
    /// Slug, unique on this core.
    pub slug: String,
    /// Name.
    pub name: String,
    /// `personal` or `team`.
    pub kind: String,
    /// Created.
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub created_at: OffsetDateTime,
}

/// A workspace.
#[derive(Debug, Serialize, ToSchema)]
pub struct Workspace {
    /// `ws_…`.
    pub id: String,
    /// `org_…`.
    pub org_id: String,
    /// Slug, unique in the org.
    pub slug: String,
    /// Name.
    pub name: String,
    /// Created.
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub created_at: OffsetDateTime,
}

/// A project.
#[derive(Debug, Serialize, ToSchema)]
pub struct Project {
    /// `prj_…`.
    pub id: String,
    /// `org_…`.
    pub org_id: String,
    /// `ws_…`.
    pub workspace_id: String,
    /// Slug, unique in the workspace.
    pub slug: String,
    /// Name.
    pub name: String,
    /// Created.
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub created_at: OffsetDateTime,
}

fn check(item: &NewItem) -> Result<(), ApiError> {
    let s = &item.slug;
    let slug_ok = (1..=63).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !s.starts_with('-');
    let mut errors = Vec::new();
    if !slug_ok {
        errors.push(FieldError::new(
            "/slug",
            ErrorCode::FieldValue,
            "slug must be 1–63 lower-case letters, digits and '-', starting with a letter or digit",
            "Use something like vision-lab.",
        ));
    }
    let n = item.name.trim().chars().count();
    if !(1..=100).contains(&n) {
        errors.push(FieldError::new(
            "/name",
            ErrorCode::FieldValue,
            "name must have 1–100 characters",
            "Use a short, readable name.",
        ));
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(ApiError::validation(errors))
    }
}

/// 409 with MRL-CONFLICT-160.
fn slug_taken(slug: &str, level: &str) -> Fail {
    Coded::new(
        SLUG_TAKEN,
        StatusCode::CONFLICT,
        format!("{level} already has something named {slug:?}; pick another slug."),
    )
    .into()
}

fn missing(what: &str) -> ApiError {
    ApiError::new(
        ErrorCode::NotFound,
        format!("No {what} with this id exists."),
    )
}

fn after_uuid(page: &PageRequest) -> Result<Option<Uuid>, ApiError> {
    page.after
        .as_deref()
        .map(|a| {
            Uuid::parse_str(a).map_err(|_| {
                ApiError::new(
                    ErrorCode::Pagination,
                    "cursor must be the next_cursor value from an earlier page, unchanged.",
                )
            })
        })
        .transpose()
}

fn limit(page: &PageRequest) -> i64 {
    i64::try_from(page.fetch()).unwrap_or(201)
}

async fn audited(
    state: &AppState,
    tx: &mut crate::db::Tx,
    ctx: &RequestContext,
    org: Option<&str>,
    target: &str,
    step: &str,
) -> Result<(), ApiError> {
    let event = audit::event(
        state.seams.clock.now(),
        &ctx.principal.id,
        org,
        "tenancy.manage_projects",
        target,
        AuditOutcome::Success,
        &ctx.trace_id,
    );
    audit::write(tx, &event, &serde_json::json!({ "step": step }))
        .await
        .map_err(db_error)
}

type OrgRow = (Uuid, String, String, String, OffsetDateTime);

fn org_of(r: OrgRow) -> Org {
    Org {
        id: OrgId::from_uuid(r.0).to_string(),
        slug: r.1,
        name: r.2,
        kind: r.3,
        created_at: r.4,
    }
}

#[derive(Serialize, ToSchema)]
struct ScopeTree {
    orgs: Vec<ScopeOrg>,
}

#[derive(Serialize, ToSchema)]
struct ScopeOrg {
    id: String,
    name: String,
    workspaces: Vec<ScopeWorkspace>,
}

#[derive(Serialize, ToSchema)]
struct ScopeWorkspace {
    id: String,
    name: String,
    projects: Vec<ScopeProject>,
}

#[derive(Serialize, ToSchema)]
struct ScopeProject {
    id: String,
    name: String,
}

#[derive(sqlx::FromRow)]
struct ScopeRow {
    org: Uuid,
    org_name: String,
    workspace: Option<Uuid>,
    workspace_name: Option<String>,
    project: Option<Uuid>,
    project_name: Option<String>,
}

#[utoipa::path(get, path = "/me/scopes", tag = "tenancy",
    responses((status = 200, body = ScopeTree), (status = 403, body = crate::error::Problem)))]
async fn my_scopes(
    State(state): State<AppState>,
    Extension(db): Extension<Db>,
    ctx: RequestContext,
) -> Result<Json<ScopeTree>, Fail> {
    if ctx.principal.kind == crate::seams::PrincipalKind::Service {
        return Err(ApiError::new(
            ErrorCode::Forbidden,
            "Sign in as a person to list your work.",
        )
        .into());
    }
    state
        .authorize(&ctx, "auth.session", &Resource::kind("account"))
        .await?;
    let user = acting_user(&db, &ctx.principal).await.map_err(db_error)?;
    let rows: Vec<ScopeRow> = sqlx::query_as(
        "SELECT o.id AS org, o.name AS org_name, w.id AS workspace, w.name AS workspace_name,
                p.id AS project, p.name AS project_name
         FROM organizations o
         LEFT JOIN workspaces w ON w.org_id = o.id AND w.deleted_at IS NULL
         LEFT JOIN projects p ON p.workspace_id = w.id AND p.org_id = o.id AND p.deleted_at IS NULL
         WHERE EXISTS (
           SELECT 1 FROM role_bindings rb
           WHERE rb.org_id = o.id AND rb.principal_kind = 'user' AND rb.principal_id = $1
             AND rb.role = ANY($2) AND (rb.scope_kind = 'org'
               OR (rb.scope_kind = 'workspace' AND rb.scope_id = w.id)
               OR (rb.scope_kind = 'project' AND rb.scope_id = p.id))
         ) ORDER BY o.id, w.id, p.id",
    )
    .bind(user.map(|id| id.as_uuid()))
    .bind(super::roles_allowing(mrl_domain::rbac::Action::TenancyRead))
    .fetch_all(db.pool())
    .await
    .map_err(|e| db_error(e.into()))?;
    let mut tree = ScopeTree { orgs: Vec::new() };
    for row in rows {
        let org = OrgId::from_uuid(row.org).to_string();
        if tree.orgs.last().is_none_or(|last| last.id != org) {
            tree.orgs.push(ScopeOrg {
                id: org,
                name: row.org_name,
                workspaces: Vec::new(),
            });
        }
        let (Some(org), Some(ws), Some(name)) =
            (tree.orgs.last_mut(), row.workspace, row.workspace_name)
        else {
            continue;
        };
        let ws = WorkspaceId::from_uuid(ws).to_string();
        if org.workspaces.last().is_none_or(|last| last.id != ws) {
            org.workspaces.push(ScopeWorkspace {
                id: ws,
                name,
                projects: Vec::new(),
            });
        }
        if let (Some(ws), Some(project), Some(name)) =
            (org.workspaces.last_mut(), row.project, row.project_name)
        {
            ws.projects.push(ScopeProject {
                id: ProjectId::from_uuid(project).to_string(),
                name,
            });
        }
    }
    Ok(Json(tree))
}

#[utoipa::path(get, path = "/orgs", tag = "tenancy", params(PageQuery),
    responses((status = 200, description = "Orgs you hold a role in.", body = Page<Org>)))]
async fn list_orgs(
    State(state): State<AppState>,
    Extension(db): Extension<Db>,
    ctx: RequestContext,
    Query(q): Query<PageQuery>,
) -> Result<Json<Page<Org>>, Fail> {
    let page = q.resolve()?;
    let user = acting_user(&db, &ctx.principal).await.map_err(db_error)?;
    // A token needs a tenancy scope and sees only the org it is bound to; a one-project
    // token sees no org list at all (org-wide reads are outside it).
    let mut only_org = None;
    if ctx.principal.kind == crate::seams::PrincipalKind::Service {
        let grant = crate::modules::auth::credentials::token_grant(&db, &ctx.principal.id)
            .await
            .map_err(db_error)?;
        let refuse = || {
            ApiError::new(
                ErrorCode::Forbidden,
                "Your account cannot do tenancy.read on this org.",
            )
        };
        let Some(g) = grant else {
            return Err(refuse().into());
        };
        if !super::is_active(&db, g.user).await.map_err(db_error)? {
            return Err(refuse().into());
        }
        if !crate::modules::auth::credentials::scopes_allow(
            &g.scopes,
            mrl_domain::rbac::Action::TenancyRead,
        ) || g.project.is_some()
        {
            return Err(refuse().into());
        }
        only_org = g.org;
    } else {
        // People: any signed-in, active account; the list below holds only orgs they may read.
        state
            .authorize(&ctx, "auth.session", &Resource::kind("account"))
            .await?;
    }
    // Only orgs where an org-wide role allows tenancy.read (as `GET /orgs/{org}/…` checks),
    // filtered before paging.
    let readers = super::roles_allowing(mrl_domain::rbac::Action::TenancyRead);
    let rows: Vec<OrgRow> = sqlx::query_as(
        "SELECT o.id, o.slug, o.name, o.kind, o.created_at FROM organizations o \
         WHERE EXISTS (SELECT 1 FROM role_bindings rb WHERE rb.org_id = o.id AND rb.principal_kind = 'user' \
                       AND rb.principal_id = $1 AND rb.scope_kind = 'org' AND rb.role = ANY($4)) \
           AND ($5::uuid IS NULL OR o.id = $5) \
           AND ($2::uuid IS NULL OR o.id > $2) ORDER BY o.id LIMIT $3",
    )
    .bind(user.map(|u| u.as_uuid()))
    .bind(after_uuid(&page)?)
    .bind(limit(&page))
    .bind(&readers)
    .bind(only_org.map(|o| o.as_uuid()))
    .fetch_all(db.pool())
    .await
    .map_err(|e| db_error(e.into()))?;
    Ok(Json(Page::from_overfetch(
        rows.into_iter().map(org_of).collect(),
        &page,
        |o| {
            OrgId::from_str(&o.id)
                .map(|i| i.as_uuid().to_string())
                .unwrap_or_default()
        },
    )))
}

#[utoipa::path(post, path = "/orgs", tag = "tenancy", request_body = NewItem,
    responses((status = 201, body = Org), (status = 403, body = crate::error::Problem), (status = 409, body = crate::error::Problem)))]
async fn create_org(
    State(state): State<AppState>,
    Extension(db): Extension<Db>,
    ctx: RequestContext,
    crate::modules::auth::problem::Body(item): crate::modules::auth::problem::Body<NewItem>,
) -> Result<Response, Fail> {
    state
        .authorize(&ctx, "admin.manage", &Resource::kind(super::PLATFORM))
        .await?;
    check(&item)?;
    let user = acting_user(&db, &ctx.principal)
        .await
        .map_err(db_error)?
        .ok_or_else(|| {
            ApiError::new(
                ErrorCode::Unauthenticated,
                "This sign-in has no account behind it.",
            )
        })?;
    let id = OrgId::new();
    let mut tx = db.begin().await.map_err(db_error)?;
    let created: Option<OffsetDateTime> = sqlx::query_scalar(
        "INSERT INTO organizations (id, slug, name, kind) VALUES ($1, $2, $3, 'team') ON CONFLICT DO NOTHING RETURNING created_at",
    )
    .bind(id.as_uuid())
    .bind(&item.slug)
    .bind(item.name.trim())
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| db_error(e.into()))?;
    let Some(created_at) = created else {
        return Err(slug_taken(&item.slug, "This server"));
    };
    // The creator owns the new org.
    bind_role(&mut tx, id, user, Role::Owner, Scope::Org)
        .await
        .map_err(db_error)?;
    audited(
        &state,
        &mut tx,
        &ctx,
        Some(&id.to_string()),
        &id.to_string(),
        "org_created",
    )
    .await?;
    commit(tx).await?;
    let org = Org {
        id: id.to_string(),
        slug: item.slug,
        name: item.name.trim().to_owned(),
        kind: "team".into(),
        created_at,
    };
    Ok((StatusCode::CREATED, Json(org)).into_response())
}

/// Where experimental methods (manifest `maturity: experimental`) may be picked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(untagged)]
pub enum ExperimentalMethods {
    /// `true`: every workspace of the org; `false`: none.
    All(bool),
    /// Only these workspaces (`ws_…`).
    Workspaces(Vec<String>),
}

/// The org settings to change.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct OrgSettingsPatch {
    /// Experimental methods are hidden and refused (MRL-CAP-022) outside these workspaces.
    pub experimental_methods: ExperimentalMethods,
}

/// Org settings.
#[derive(Debug, Serialize, ToSchema)]
pub struct OrgSettings {
    /// Experimental methods are hidden and refused (MRL-CAP-022) outside these workspaces.
    pub experimental_methods: ExperimentalMethods,
    /// The `ETag` of these settings; send it as `If-Match` to change them safely.
    pub etag: String,
}

fn org_resource(org: OrgId) -> Resource {
    Resource {
        id: Some(org.to_string()),
        org: Some(org.to_string()),
        ..Resource::kind("org")
    }
}

/// The stored value (anything unreadable is "off", as the submission policy reads it) with
/// its `ETag`, a hash of the value.
fn settings_of(stored: Option<serde_json::Value>) -> (OrgSettings, HeaderValue) {
    use sha2::Digest;
    let experimental_methods = stored
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or(ExperimentalMethods::All(false));
    let digest = sha2::Sha256::digest(serde_json::json!(&experimental_methods).to_string());
    let hex: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    let tag = etag::from_version(hex);
    let settings = OrgSettings {
        experimental_methods,
        etag: tag.to_str().unwrap_or_default().to_owned(),
    };
    (settings, tag)
}

const READ_SETTINGS: &str =
    "SELECT settings -> 'experimental_methods' FROM organizations WHERE id = $1";

#[utoipa::path(get, path = "/orgs/{org}/settings", tag = "tenancy", params(("org" = String, Path, description = "`org_…`")),
    responses((status = 200, body = OrgSettings, headers(("ETag" = String, description = "Send as `If-Match` to change the settings."))), (status = 404, body = crate::error::Problem)))]
async fn org_settings(
    State(state): State<AppState>,
    Extension(db): Extension<Db>,
    ctx: RequestContext,
    Path(org): Path<String>,
) -> Result<Response, Fail> {
    let org = find_org(&db, &org).await?;
    state
        .authorize(&ctx, "tenancy.read", &org_resource(org))
        .await?;
    let stored = sqlx::query_scalar(READ_SETTINGS)
        .bind(org.as_uuid())
        .fetch_one(db.pool())
        .await
        .map_err(|e| db_error(e.into()))?;
    let (settings, tag) = settings_of(stored);
    Ok(([(header::ETAG, tag)], Json(settings)).into_response())
}

/// Replace the settings named in the body. Workspaces must belong to the org. With
/// `If-Match`, a change made since that `ETag` was read answers 412.
#[utoipa::path(patch, path = "/orgs/{org}/settings", tag = "tenancy", params(("org" = String, Path, description = "`org_…`"), ("If-Match" = Option<String>, Header, description = "The `ETag` from the last read.")), request_body = OrgSettingsPatch,
    responses((status = 200, body = OrgSettings, headers(("ETag" = String, description = "The new `ETag`."))), (status = 403, body = crate::error::Problem), (status = 404, body = crate::error::Problem), (status = 412, description = "`If-Match` is stale.", body = crate::error::Problem), (status = 422, body = crate::error::Problem)))]
async fn set_org_settings(
    State(state): State<AppState>,
    Extension(db): Extension<Db>,
    ctx: RequestContext,
    Path(org): Path<String>,
    headers: HeaderMap,
    crate::modules::auth::problem::Body(body): crate::modules::auth::problem::Body<
        OrgSettingsPatch,
    >,
) -> Result<Response, Fail> {
    let org = find_org(&db, &org).await?;
    state
        .authorize(&ctx, "tenancy.manage_org", &org_resource(org))
        .await?;
    let mut value = body.experimental_methods;
    if let ExperimentalMethods::Workspaces(ids) = &mut value {
        // Stored in canonical form: the policy compares `ws_…` text exactly.
        let parsed: Option<Vec<WorkspaceId>> =
            ids.iter().map(|i| WorkspaceId::from_str(i).ok()).collect();
        let mut canonical: Vec<String> = parsed.iter().flatten().map(ToString::to_string).collect();
        canonical.sort();
        canonical.dedup();
        let uuids: Vec<Uuid> = parsed.iter().flatten().map(|w| w.as_uuid()).collect();
        let known: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM workspaces WHERE org_id = $1 AND id = ANY($2) AND deleted_at IS NULL",
        )
        .bind(org.as_uuid())
        .bind(&uuids)
        .fetch_one(db.pool())
        .await
        .map_err(|e| db_error(e.into()))?;
        if parsed.is_none() || usize::try_from(known).ok() != Some(canonical.len()) {
            return Err(ApiError::validation(vec![FieldError::new(
                "/experimental_methods",
                ErrorCode::FieldValue,
                "every entry must be a workspace (`ws_…`) of this org",
                "Pick workspaces from this org, or send true or false.",
            )])
            .into());
        }
        *ids = canonical;
    }
    let json = serde_json::json!(&value);
    let mut tx = db.begin().await.map_err(db_error)?;
    let stored = sqlx::query_scalar(concat!(
        "SELECT settings -> 'experimental_methods' FROM organizations WHERE id = $1",
        " FOR UPDATE"
    ))
    .bind(org.as_uuid())
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| db_error(e.into()))?;
    etag::check_if_match(&headers, &settings_of(stored).1, false)?;
    sqlx::query(
        "UPDATE organizations SET settings = settings || jsonb_build_object('experimental_methods', $2::jsonb) WHERE id = $1",
    )
    .bind(org.as_uuid())
    .bind(&json)
    .execute(&mut *tx)
    .await
    .map_err(|e| db_error(e.into()))?;
    let event = audit::event(
        state.seams.clock.now(),
        &ctx.principal.id,
        Some(&org.to_string()),
        "tenancy.manage_org",
        &org.to_string(),
        AuditOutcome::Success,
        &ctx.trace_id,
    );
    audit::write(
        &mut tx,
        &event,
        &serde_json::json!({ "step": "settings_changed", "experimental_methods": json }),
    )
    .await
    .map_err(db_error)?;
    commit(tx).await?;
    let (settings, tag) = settings_of(Some(json));
    Ok(([(header::ETAG, tag)], Json(settings)).into_response())
}

/// The org, if it exists (any caller may learn nothing more than 404 from a bad id).
async fn find_org(db: &Db, raw: &str) -> Result<OrgId, ApiError> {
    let id = OrgId::from_str(raw).map_err(|_| missing("org"))?;
    let found: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM organizations WHERE id = $1)")
            .bind(id.as_uuid())
            .fetch_one(db.pool())
            .await
            .map_err(|e| db_error(e.into()))?;
    found.then_some(id).ok_or_else(|| missing("org"))
}

type WsRow = (Uuid, Uuid, String, String, OffsetDateTime);

fn ws_of(r: WsRow) -> Workspace {
    Workspace {
        id: WorkspaceId::from_uuid(r.0).to_string(),
        org_id: OrgId::from_uuid(r.1).to_string(),
        slug: r.2,
        name: r.3,
        created_at: r.4,
    }
}

#[utoipa::path(get, path = "/orgs/{org}/workspaces", tag = "tenancy", params(("org" = String, Path, description = "`org_…`"), PageQuery),
    responses((status = 200, body = Page<Workspace>), (status = 404, body = crate::error::Problem)))]
async fn list_workspaces(
    State(state): State<AppState>,
    Extension(db): Extension<Db>,
    ctx: RequestContext,
    Path(org): Path<String>,
    Query(q): Query<PageQuery>,
) -> Result<Json<Page<Workspace>>, Fail> {
    let page = q.resolve()?;
    let org = find_org(&db, &org).await?;
    let resource = Resource {
        id: Some(org.to_string()),
        org: Some(org.to_string()),
        ..Resource::kind("org")
    };
    state.authorize(&ctx, "tenancy.read", &resource).await?;
    let rows: Vec<WsRow> = sqlx::query_as(
        "SELECT id, org_id, slug, name, created_at FROM workspaces \
         WHERE org_id = $1 AND deleted_at IS NULL AND ($2::uuid IS NULL OR id > $2) ORDER BY id LIMIT $3",
    )
    .bind(org.as_uuid())
    .bind(after_uuid(&page)?)
    .bind(limit(&page))
    .fetch_all(db.pool())
    .await
    .map_err(|e| db_error(e.into()))?;
    Ok(Json(Page::from_overfetch(
        rows.into_iter().map(ws_of).collect(),
        &page,
        |w| {
            WorkspaceId::from_str(&w.id)
                .map(|i| i.as_uuid().to_string())
                .unwrap_or_default()
        },
    )))
}

#[utoipa::path(post, path = "/orgs/{org}/workspaces", tag = "tenancy", params(("org" = String, Path, description = "`org_…`")), request_body = NewItem,
    responses((status = 201, body = Workspace), (status = 403, body = crate::error::Problem), (status = 404, body = crate::error::Problem), (status = 409, body = crate::error::Problem)))]
async fn create_workspace(
    State(state): State<AppState>,
    Extension(db): Extension<Db>,
    ctx: RequestContext,
    Path(org): Path<String>,
    crate::modules::auth::problem::Body(item): crate::modules::auth::problem::Body<NewItem>,
) -> Result<Response, Fail> {
    let org = find_org(&db, &org).await?;
    let resource = Resource {
        id: Some(org.to_string()),
        org: Some(org.to_string()),
        ..Resource::kind("org")
    };
    state
        .authorize(&ctx, "tenancy.manage_projects", &resource)
        .await?;
    check(&item)?;
    let id = WorkspaceId::new();
    let mut tx = db.begin().await.map_err(db_error)?;
    let created: Option<OffsetDateTime> = sqlx::query_scalar(
        "INSERT INTO workspaces (id, org_id, slug, name) VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING RETURNING created_at",
    )
    .bind(id.as_uuid())
    .bind(org.as_uuid())
    .bind(&item.slug)
    .bind(item.name.trim())
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| db_error(e.into()))?;
    let Some(created_at) = created else {
        return Err(slug_taken(&item.slug, "This org"));
    };
    audited(
        &state,
        &mut tx,
        &ctx,
        Some(&org.to_string()),
        &id.to_string(),
        "workspace_created",
    )
    .await?;
    commit(tx).await?;
    let ws = Workspace {
        id: id.to_string(),
        org_id: org.to_string(),
        slug: item.slug,
        name: item.name.trim().to_owned(),
        created_at,
    };
    Ok((StatusCode::CREATED, Json(ws)).into_response())
}

/// The workspace and its org, if it exists.
async fn find_workspace(db: &Db, raw: &str) -> Result<(WorkspaceId, OrgId), ApiError> {
    let id = WorkspaceId::from_str(raw).map_err(|_| missing("workspace"))?;
    let org: Option<Uuid> =
        sqlx::query_scalar("SELECT org_id FROM workspaces WHERE id = $1 AND deleted_at IS NULL")
            .bind(id.as_uuid())
            .fetch_optional(db.pool())
            .await
            .map_err(|e| db_error(e.into()))?;
    org.map(|o| (id, OrgId::from_uuid(o)))
        .ok_or_else(|| missing("workspace"))
}

fn ws_resource(ws: WorkspaceId, org: OrgId) -> Resource {
    Resource {
        id: Some(ws.to_string()),
        org: Some(org.to_string()),
        ..Resource::kind("workspace")
    }
}

type PrjRow = (Uuid, Uuid, Uuid, String, String, OffsetDateTime);

fn prj_of(r: PrjRow) -> Project {
    Project {
        id: ProjectId::from_uuid(r.0).to_string(),
        org_id: OrgId::from_uuid(r.1).to_string(),
        workspace_id: WorkspaceId::from_uuid(r.2).to_string(),
        slug: r.3,
        name: r.4,
        created_at: r.5,
    }
}

#[utoipa::path(get, path = "/workspaces/{ws}/projects", tag = "tenancy", params(("ws" = String, Path, description = "`ws_…`"), PageQuery),
    responses((status = 200, body = Page<Project>), (status = 404, body = crate::error::Problem)))]
async fn list_projects(
    State(state): State<AppState>,
    Extension(db): Extension<Db>,
    ctx: RequestContext,
    Path(ws): Path<String>,
    Query(q): Query<PageQuery>,
) -> Result<Json<Page<Project>>, Fail> {
    let page = q.resolve()?;
    let (ws, org) = find_workspace(&db, &ws).await?;
    state
        .authorize(&ctx, "tenancy.read", &ws_resource(ws, org))
        .await?;
    let rows: Vec<PrjRow> = sqlx::query_as(
        "SELECT id, org_id, workspace_id, slug, name, created_at FROM projects \
         WHERE workspace_id = $1 AND deleted_at IS NULL AND ($2::uuid IS NULL OR id > $2) ORDER BY id LIMIT $3",
    )
    .bind(ws.as_uuid())
    .bind(after_uuid(&page)?)
    .bind(limit(&page))
    .fetch_all(db.pool())
    .await
    .map_err(|e| db_error(e.into()))?;
    Ok(Json(Page::from_overfetch(
        rows.into_iter().map(prj_of).collect(),
        &page,
        |p| {
            ProjectId::from_str(&p.id)
                .map(|i| i.as_uuid().to_string())
                .unwrap_or_default()
        },
    )))
}

#[utoipa::path(post, path = "/workspaces/{ws}/projects", tag = "tenancy", params(("ws" = String, Path, description = "`ws_…`")), request_body = NewItem,
    responses((status = 201, body = Project), (status = 403, body = crate::error::Problem), (status = 404, body = crate::error::Problem), (status = 409, body = crate::error::Problem)))]
async fn create_project(
    State(state): State<AppState>,
    Extension(db): Extension<Db>,
    ctx: RequestContext,
    Path(ws): Path<String>,
    crate::modules::auth::problem::Body(item): crate::modules::auth::problem::Body<NewItem>,
) -> Result<Response, Fail> {
    let (ws, org) = find_workspace(&db, &ws).await?;
    state
        .authorize(&ctx, "tenancy.manage_projects", &ws_resource(ws, org))
        .await?;
    check(&item)?;
    let id = ProjectId::new();
    let mut tx = db.begin().await.map_err(db_error)?;
    let created: Option<OffsetDateTime> = sqlx::query_scalar(
        "INSERT INTO projects (id, org_id, workspace_id, slug, name) VALUES ($1, $2, $3, $4, $5) ON CONFLICT DO NOTHING RETURNING created_at",
    )
    .bind(id.as_uuid())
    .bind(org.as_uuid())
    .bind(ws.as_uuid())
    .bind(&item.slug)
    .bind(item.name.trim())
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| db_error(e.into()))?;
    let Some(created_at) = created else {
        return Err(slug_taken(&item.slug, "This workspace"));
    };
    audited(
        &state,
        &mut tx,
        &ctx,
        Some(&org.to_string()),
        &id.to_string(),
        "project_created",
    )
    .await?;
    commit(tx).await?;
    let p = Project {
        id: id.to_string(),
        org_id: org.to_string(),
        workspace_id: ws.to_string(),
        slug: item.slug,
        name: item.name.trim().to_owned(),
        created_at,
    };
    Ok((StatusCode::CREATED, Json(p)).into_response())
}
