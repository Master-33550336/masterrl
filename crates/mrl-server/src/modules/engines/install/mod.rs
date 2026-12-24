//! Owner-approved, signed platform adapters. The control plane only handles metadata.
//!
//! `POST /engines` stores the signed bundle (`engine_installs`) and registers the version in
//! the P24 registry at PENDING_APPROVAL. Its lifecycle is the registry's
//! (`engine_versions.status`, Doc 20 item 9), changed only through the domain machine:
//! `POST /engine-versions/{ev}:approve` (PENDING_APPROVAL → PROBING, or a disabled version that
//! passed its check back to ENABLED) and `:disable` (PROBING/ENABLED → DISABLED; a version
//! never approved → REVOKED). `{ev}` is `<engine>@<version>`. The first machine where the
//! signed runtime passes its check enables it; each machine that passed is recorded in
//! `engine_install_probes`, which the matcher reads as the version's machine allowlist.

mod probes;
pub use probes::Launch;

use crate::app::{AppState, ServerModule, Task};
use crate::config::{Mode, Role};
use crate::db::Db;
use crate::error::{ApiError, ErrorCode};
use crate::modules::engines::{store, EnginesError};
use crate::modules::jobs::{error::render, JobsError};
use crate::modules::machines::audit;
use crate::modules::nodes::{
    commands::{CommandKind, CommandSender},
    NodesModule,
};
use crate::seams::{PrincipalKind, RequestContext, Resource};
use axum::{
    extract::{Path, State},
    routing::{get, post},
    Extension, Json, Router,
};
use jsonwebtoken::{Algorithm, DecodingKey};
use mrl_domain::capability::manifest::Bundle;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use std::time::Duration;
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

/// An installation is public to the server, so only one designated Team org administers it.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct Settings {
    /// Trusted publisher's Ed25519 public key as unpadded base64url (32 raw bytes). Empty disables installs.
    pub publisher_key: String,
    /// Organization allowed to administer platform engines in Team mode.
    pub authority_org: Option<String>,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct EngineInstallRequest {
    /// Exact signed bundle JSON (manifest and inlined schemas).
    bundle: String,
    /// Lowercase SHA-256 of the UTF-8 bundle.
    digest: String,
    /// Base64url without padding, Ed25519 over the exact UTF-8 bundle.
    signature: String,
}

#[derive(Serialize, ToSchema)]
struct EngineInstallReceipt {
    /// `<engine>@<version>`: the `{ev}` of `/engine-versions/{ev}:approve` and `:disable`.
    id: String,
    name: String,
    version: String,
    /// The engine version's status: PENDING_APPROVAL, PROBING, ENABLED, DISABLED or REVOKED.
    status: String,
}

fn invalid(reason: &str) -> JobsError {
    ApiError::new(ErrorCode::Validation, reason.to_owned()).into()
}

fn verify(req: &EngineInstallRequest, settings: &Settings) -> Result<(Bundle, String), JobsError> {
    let bytes = req.bundle.as_bytes();
    if bytes.len() > 512 * 1024 || req.digest != mrl_storage::sha256_hex(bytes) {
        return Err(invalid("Check the bundle size and SHA-256 digest."));
    }
    let key = DecodingKey::from_ed_components(&settings.publisher_key)
        .map_err(|_| invalid("Set the publisher's Ed25519 public key on the server first."))?;
    if !matches!(
        jsonwebtoken::crypto::verify(&req.signature, bytes, &key, Algorithm::EdDSA),
        Ok(true)
    ) {
        return Err(invalid("The trusted publisher did not sign this bundle."));
    }
    let bundle = Bundle::parse(&req.bundle).map_err(|e| invalid(&e.to_string()))?;
    let spec = &bundle.raw["spec"];
    let env = &spec["runtime"]["environments"][0];
    let pin = env["lockSha256"].as_str().unwrap_or_default();
    let prefix = format!("x-{}.", bundle.name);
    let valid = bundle.engine.as_ref().is_some_and(|e| {
        e.spec
            .algorithms
            .iter()
            .all(|a| a.id.starts_with(&prefix) && a.maturity == "experimental")
    }) && !bundle.dev_only
        && bundle.source.strip_prefix("sha256:").is_some_and(|h| {
            h.len() == 64 && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })
        && bundle.name.starts_with("ext-")
        && spec["adapter"]["workerProtocol"] == ">=1.0,<2"
        && spec["adapter"]["adapterApi"] == ">=1.0,<2"
        && spec["runtime"]["environments"]
            .as_array()
            .is_some_and(|e| e.len() == 1)
        && env["kind"] == "uv"
        && env["lockfile"] == "uv.lock"
        && env["accelerator"]["vendor"] == "cpu"
        && pin.len() == 64
        && pin
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        && spec["hardware"]["accelerators"] == serde_json::json!(["cpu"])
        && spec["runtimes"] == serde_json::json!([{"role":"trainer","runtime_ref":env["id"]}])
        && spec["topology"]["network"] == "none"
        && spec["topology"]["launcher"] == "inprocess"
        && spec["topology"]["roles"].as_array().is_some_and(|roles| {
            roles.len() == 1
                && roles[0]["kind"] == "trainer"
                && roles[0]["environment"] == env["id"]
                && roles[0]["id"] == spec["topology"]["primary"]
                && roles[0]["count"] == 1
        })
        && spec["capabilities"]["trustRemoteCode"] == "never"
        && spec["capabilities"]["multiNode"] == false;
    if !valid {
        return Err(invalid("Include the package SHA-256 digest and use an ext- engine with experimental x-<engine> methods, one locked CPU trainer, no network and API and worker ranges >=1.0,<2."));
    }
    let hash = pin.to_owned();
    Ok((bundle, hash))
}

#[derive(Clone)]
/// Registry extension and resumable environment checks.
pub struct Installs {
    db: Db,
    sender: CommandSender,
    settings: Settings,
}

impl Installs {
    /// Use the agent command journal already owned by the nodes module.
    pub fn new(db: Db, config: &crate::Config) -> Self {
        let gateway = NodesModule::from_config(db.clone(), config).gateway();
        Self {
            db,
            sender: CommandSender::new(&gateway, &[CommandKind::Probe]),
            settings: config.engine_install.clone(),
        }
    }
}

async fn authorize(
    state: &AppState,
    ctx: &RequestContext,
    approval: bool,
) -> Result<(), JobsError> {
    // Team machine managers (org owners and maintainers) may approve a signed install.
    // Service tokens always need the distinct engines.manage scope.
    let team = state.config.server.mode == Mode::Team;
    let action = if approval && team && ctx.principal.kind == PrincipalKind::User {
        "compute.manage"
    } else {
        "engines.manage"
    };
    state
        .authorize(ctx, action, &Resource::kind("engine"))
        .await?;
    if team && (ctx.org.is_none() || state.config.engine_install.authority_org != ctx.org) {
        return Err(JobsError::not_found("engine installation"));
    }
    Ok(())
}

type Reply = Result<Json<EngineInstallReceipt>, JobsError>;

fn from_registry(e: EnginesError) -> JobsError {
    match e {
        EnginesError::Changed { .. } => {
            JobsError::illegal("This version already has a different signed bundle.")
        }
        EnginesError::Event(_) => JobsError::changed("engine version"),
        EnginesError::Db(e) => JobsError::Db(e),
        e => JobsError::Seam(e.into()),
    }
}

/// The installed version `{ev}` (`<engine>@<version>`) of this authority, with its bundle.
async fn installed(
    tx: &mut crate::db::Tx,
    ctx: &RequestContext,
    ev: &str,
) -> Result<sqlx::postgres::PgRow, JobsError> {
    let missing = || JobsError::not_found("engine version");
    let (name, version) = ev.split_once('@').ok_or_else(missing)?;
    sqlx::query(
        "SELECT i.* FROM engine_installs i JOIN engine_versions v ON v.id = i.id
         WHERE i.name = $1 AND i.version = $2 AND i.org IS NOT DISTINCT FROM $3",
    )
    .bind(name)
    .bind(version)
    .bind(&ctx.org)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(missing)
}

async fn receipt(tx: &mut crate::db::Tx, id: Uuid) -> Reply {
    let row = sqlx::query(
        "SELECT te.name, ev.version, ev.status FROM engine_versions ev
         JOIN training_engines te ON te.id = ev.engine_id WHERE ev.id = $1",
    )
    .bind(id)
    .fetch_one(&mut **tx)
    .await?;
    let (name, version): (String, String) = (row.try_get("name")?, row.try_get("version")?);
    Ok(Json(EngineInstallReceipt {
        id: format!("{name}@{version}"),
        name,
        version,
        status: row.try_get("status")?,
    }))
}

#[utoipa::path(get,path="/engine-installs",tag="engines",operation_id="list_engine_installs",
    responses((status=200,description="Installed versions of this authority; `id` is the `{ev}` of the approve and disable routes.",body=[EngineInstallReceipt])))]
async fn list(
    State(state): State<AppState>,
    Extension(service): Extension<Installs>,
    ctx: RequestContext,
) -> Result<Json<Vec<EngineInstallReceipt>>, JobsError> {
    authorize(&state, &ctx, true).await?;
    let rows = sqlx::query(
        "SELECT i.name, i.version, v.status FROM engine_installs i JOIN engine_versions v ON v.id = i.id
         WHERE i.org IS NOT DISTINCT FROM $1 ORDER BY i.id DESC",
    )
    .bind(&ctx.org)
    .fetch_all(service.db.pool())
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let (name, version): (String, String) = (row.try_get("name")?, row.try_get("version")?);
        out.push(EngineInstallReceipt {
            id: format!("{name}@{version}"),
            name,
            version,
            status: row.try_get("status")?,
        });
    }
    Ok(Json(out))
}

#[utoipa::path(post,path="/engines",tag="engines",operation_id="install_signed_engine",
    request_body=EngineInstallRequest,responses((status=200,description="The registered version, PENDING_APPROVAL until approved.",body=EngineInstallReceipt)))]
async fn install(
    State(state): State<AppState>,
    Extension(service): Extension<Installs>,
    ctx: RequestContext,
    Json(req): Json<EngineInstallRequest>,
) -> Reply {
    authorize(&state, &ctx, false).await?;
    let (bundle, lock) = verify(&req, &service.settings)?;
    let mut tx = service.db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('mrl.engines.register'))")
        .execute(&mut *tx)
        .await?;
    let id = store::register_one(&mut tx, &bundle, false)
        .await
        .map_err(from_registry)?;
    let created = sqlx::query(
        "INSERT INTO engine_installs(id,name,version,digest,document,signature,lock_hash,org)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT DO NOTHING",
    )
    .bind(id)
    .bind(&bundle.name)
    .bind(&bundle.version)
    .bind(&req.digest)
    .bind(&req.bundle)
    .bind(&req.signature)
    .bind(lock)
    .bind(&ctx.org)
    .execute(&mut *tx)
    .await?;
    let same: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM engine_installs WHERE id=$1 AND digest=$2 AND org IS NOT DISTINCT FROM $3)",
    )
    .bind(id)
    .bind(&req.digest)
    .bind(&ctx.org)
    .fetch_one(&mut *tx)
    .await?;
    if !same {
        return Err(JobsError::illegal(
            "This version already has a different signed bundle.",
        ));
    }
    if created.rows_affected() == 1 {
        audit(
            &mut tx,
            &state,
            &ctx,
            "engines.install",
            &format!("{}@{}", bundle.name, bundle.version),
        )
        .await?;
    }
    let out = receipt(&mut tx, id).await?;
    tx.commit().await?;
    Ok(out)
}

#[utoipa::path(post,path="/engine-versions/{ev}:approve",tag="engines",operation_id="approve_engine_version",
    params(("ev"=String,Path,description="`<engine>@<version>` of an installed adapter.")),
    responses((status=200,description="Machine checks requested (PROBING), or a checked version enabled again.",body=EngineInstallReceipt),
              (status=404,description="No installed version with this name.",body=crate::error::Problem),
              (status=409,description="The version was revoked, or it never passed its check after being disabled.",body=crate::error::Problem)))]
async fn approve(state: &AppState, service: &Installs, ctx: &RequestContext, ev: &str) -> Reply {
    change(state, service, ctx, ev, true).await
}

#[utoipa::path(post,path="/engine-versions/{ev}:disable",tag="engines",operation_id="disable_engine_version",
    params(("ev"=String,Path,description="`<engine>@<version>` of an installed adapter.")),
    responses((status=200,description="New launches blocked: DISABLED, or REVOKED for a version never approved.",body=EngineInstallReceipt),
              (status=404,description="No installed version with this name.",body=crate::error::Problem)))]
async fn disable(state: &AppState, service: &Installs, ctx: &RequestContext, ev: &str) -> Reply {
    change(state, service, ctx, ev, false).await
}

/// `POST /engine-versions/{ev}:approve|:disable` (axum sees the action in the segment).
async fn action(
    State(state): State<AppState>,
    Extension(service): Extension<Installs>,
    ctx: RequestContext,
    Path(segment): Path<String>,
) -> Reply {
    match segment.rsplit_once(':') {
        Some((ev, "approve")) => approve(&state, &service, &ctx, ev).await,
        Some((ev, "disable")) => disable(&state, &service, &ctx, ev).await,
        _ => Err(ApiError::new(ErrorCode::RouteNotFound, "No endpoint has this path.").into()),
    }
}

async fn change(
    state: &AppState,
    service: &Installs,
    ctx: &RequestContext,
    ev: &str,
    approval: bool,
) -> Reply {
    use mrl_domain::state::{EngineVersionEvent as E, EngineVersionState as S};
    authorize(state, ctx, approval).await?;
    let mut tx = service.db.begin().await?;
    let row = installed(&mut tx, ctx, ev).await?;
    let id: Uuid = row.try_get("id")?;
    let (status, seq, probes) = store::lock_version(&mut tx, id)
        .await
        .map_err(from_registry)?
        .ok_or_else(|| JobsError::not_found("engine version"))?;
    let detail = serde_json::json!({ "by": ctx.principal.id });
    let (event, action) = match (approval, status) {
        (true, S::PendingApproval) => {
            verify(&request(&row)?, &service.settings)?;
            sqlx::query("UPDATE engine_versions SET approved_by=$2 WHERE id=$1")
                .bind(id)
                .bind(&ctx.principal.id)
                .execute(&mut *tx)
                .await?;
            (E::Approve, "engines.approve")
        }
        (true, S::Disabled) if !store::enabled_classes(&probes).is_empty() => {
            verify(&request(&row)?, &service.settings)?;
            (E::Enable, "engines.enable")
        }
        (true, S::Disabled) => {
            return Err(JobsError::illegal(
                "This version never passed its machine check. Install a new signed version.",
            ))
        }
        (true, S::Revoked) => {
            return Err(JobsError::illegal(
                "This version was revoked. Install a new signed version.",
            ))
        }
        // Never approved: refusing it is final.
        (false, S::PendingApproval) => (E::Revoke, "engines.revoke"),
        (false, S::Probing | S::Enabled) => (E::Disable, "engines.disable"),
        // Already where the caller wants it.
        _ => return receipt(&mut tx, id).await,
    };
    store::transition(&mut tx, id, (status, seq), event, detail)
        .await
        .map_err(from_registry)?;
    audit(&mut tx, state, ctx, action, ev).await?;
    let out = receipt(&mut tx, id).await?;
    tx.commit().await?;
    Ok(out)
}

fn request(row: &sqlx::postgres::PgRow) -> Result<EngineInstallRequest, sqlx::Error> {
    Ok(EngineInstallRequest {
        bundle: row.try_get("document")?,
        digest: row.try_get("digest")?,
        signature: row.try_get("signature")?,
    })
}

#[derive(OpenApi)]
#[openapi(
    paths(list, install, approve, disable),
    components(schemas(EngineInstallRequest, EngineInstallReceipt))
)]
struct Doc;

impl ServerModule for Installs {
    fn name(&self) -> &'static str {
        "engine_install"
    }
    fn routes(&self) -> Router<AppState> {
        Router::new()
            .route("/engine-installs", get(list))
            .route("/engines", post(install))
            .route("/engine-versions/{ev}", post(action))
            .layer(Extension(self.clone()))
            .layer(axum::middleware::from_fn(render))
    }
    fn openapi(&self) -> utoipa::openapi::OpenApi {
        // The server nests whole path items. Keep the catalog GET beside our POST.
        let mut doc = Doc::openapi();
        if let Some(path) = doc.paths.paths.get_mut("/engines") {
            path.get = crate::modules::engines::api::openapi()
                .paths
                .paths
                .remove("/engines")
                .and_then(|item| item.get);
        }
        doc
    }
    fn background_tasks(&self) -> Vec<Task> {
        let service = self.clone();
        vec![Task::new(
            "engine_install.probes",
            Role::Background,
            move |cancel| async move {
                loop {
                    if let Err(error) = service.tick().await {
                        tracing::warn!(%error,"adapter probe pass failed");
                    }
                    tokio::select! {
                        ()=cancel.cancelled()=>return Ok(()),
                        ()=tokio::time::sleep(Duration::from_secs(5))=>{}
                    }
                }
            },
        )]
    }
}
