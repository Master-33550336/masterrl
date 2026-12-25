//! In-memory token buckets per principal and per org (per replica), plus stricter
//! per-principal buckets for job submission and upload creation (Doc 09 §6.1). Over the
//! limit → 429 MRL-QUOTA-003 with `Retry-After`.

use crate::app::AppState;
use crate::config::{BucketConfig, RateLimitConfig};
use crate::error::{ApiError, ErrorCode};
use crate::seams::RequestContext;
use axum::extract::{Request, State};
use axum::http::Method;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;

const PRUNE_AT: usize = 10_000;

/// Routes with their own stricter bucket.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteClass {
    /// `POST /projects/{prj}/runs`, `POST /projects/{prj}/evaluations`, `POST /runs/{run}:branch`.
    Submit,
    /// `POST /uploads`.
    Upload,
}

/// The class of a request by method and path (with or without the `/api/v1` prefix).
pub fn route_class(method: &Method, path: &str) -> Option<RouteClass> {
    if method != Method::POST {
        return None;
    }
    let path = path.strip_prefix(super::API_PREFIX).unwrap_or(path);
    // `%3A` decodes to `:` before routing, so it must not hide the action here either.
    let path = path.replace("%3A", ":").replace("%3a", ":");
    let parts: Vec<&str> = path.trim_end_matches('/').split('/').collect();
    match parts.as_slice() {
        ["", "uploads"] => Some(RouteClass::Upload),
        // Every POST that starts a job (openapi/mrl-api-v1.yaml).
        ["", "projects", _, "runs" | "evaluations" | "models:import" | "weight-lab"]
        | ["", "projects", _, "feedback", "rounds"]
        | ["", "datasets", _, "versions"] => Some(RouteClass::Submit),
        ["", "runs", run] if run.ends_with(":branch") || run.ends_with(":resume") => {
            Some(RouteClass::Submit)
        }
        ["", "model-versions", mv] if mv.ends_with(":export") || mv.ends_with(":merge-adapter") => {
            Some(RouteClass::Submit)
        }
        ["", "dataset-versions", dsv] if dsv.ends_with(":export") => Some(RouteClass::Submit),
        ["", "checkpoints", ckpt] if ckpt.ends_with(":consolidate") => Some(RouteClass::Submit),
        _ => None,
    }
}

#[derive(Clone, Copy)]
struct Bucket {
    tokens: f64,
    last: Instant,
}

/// Token buckets keyed by principal and org.
pub struct RateLimiter {
    config: RateLimitConfig,
    buckets: Mutex<HashMap<String, Bucket>>,
}

impl RateLimiter {
    /// Limiter with these bucket sizes.
    pub fn new(config: RateLimitConfig) -> Self {
        Self {
            config,
            buckets: Mutex::new(HashMap::new()),
        }
    }

    /// Takes one token from the principal's bucket and the org's bucket.
    /// `Err(seconds)` when either is empty; then neither bucket is charged.
    pub fn check(&self, principal: &str, org: Option<&str>, now: Instant) -> Result<(), u64> {
        self.check_route(principal, org, None, now)
    }

    /// [`Self::check`], plus the principal's bucket for this route class, if any.
    pub fn check_route(
        &self,
        principal: &str,
        org: Option<&str>,
        class: Option<RouteClass>,
        now: Instant,
    ) -> Result<(), u64> {
        let Ok(mut map) = self.buckets.lock() else {
            // A poisoned lock means a panic mid-update; failing open keeps the server usable.
            return Ok(());
        };
        if map.len() > PRUNE_AT {
            // ponytail: full sweep when large; drop buckets that have refilled completely.
            let c = &self.config;
            let all = [c.principal, c.org, c.submit, c.upload];
            let burst = f64::from(all.iter().map(|b| b.burst).max().unwrap_or(1));
            let rate = f64::from(all.iter().map(|b| b.per_second).min().unwrap_or(1));
            map.retain(|_, b| b.tokens + now.duration_since(b.last).as_secs_f64() * rate < burst);
        }
        let mut keys = vec![(format!("p:{principal}"), self.config.principal)];
        if let Some(org) = org {
            keys.push((format!("o:{org}"), self.config.org));
        }
        match class {
            Some(RouteClass::Submit) => keys.push((format!("s:{principal}"), self.config.submit)),
            Some(RouteClass::Upload) => keys.push((format!("u:{principal}"), self.config.upload)),
            None => {}
        }
        let mut wait = 0.0f64;
        let mut refilled = Vec::with_capacity(keys.len());
        for (key, cfg) in &keys {
            let b = refill(map.get(key).copied(), *cfg, now);
            if b.tokens < 1.0 {
                wait = wait.max((1.0 - b.tokens) / f64::from(cfg.per_second));
            }
            refilled.push(b);
        }
        if wait > 0.0 {
            return Err(wait.ceil().max(1.0) as u64);
        }
        for ((key, _), mut b) in keys.into_iter().zip(refilled) {
            b.tokens -= 1.0;
            map.insert(key, b);
        }
        Ok(())
    }
}

fn refill(bucket: Option<Bucket>, cfg: BucketConfig, now: Instant) -> Bucket {
    let burst = f64::from(cfg.burst);
    match bucket {
        None => Bucket {
            tokens: burst,
            last: now,
        },
        Some(b) => Bucket {
            tokens: (b.tokens
                + now.duration_since(b.last).as_secs_f64() * f64::from(cfg.per_second))
            .min(burst),
            last: now,
        },
    }
}

/// The middleware. Runs after authentication.
pub async fn middleware(State(state): State<AppState>, req: Request, next: Next) -> Response {
    if let Some(ctx) = req.extensions().get::<RequestContext>() {
        let class = route_class(req.method(), req.uri().path());
        if let Err(secs) = state.limiter().check_route(
            &ctx.principal.id,
            ctx.org.as_deref(),
            class,
            Instant::now(),
        ) {
            return ApiError::new(
                ErrorCode::RateLimited,
                "Too many requests for this account or org.",
            )
            .retry_after(secs)
            .into_response();
        }
    }
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn limiter(p: (u32, u32), o: (u32, u32)) -> RateLimiter {
        RateLimiter::new(RateLimitConfig {
            principal: BucketConfig {
                per_second: p.0,
                burst: p.1,
            },
            org: BucketConfig {
                per_second: o.0,
                burst: o.1,
            },
            ..RateLimitConfig::default()
        })
    }

    #[test]
    fn submissions_and_uploads_have_stricter_buckets() {
        let l = RateLimiter::new(RateLimitConfig {
            submit: BucketConfig {
                per_second: 1,
                burst: 2,
            },
            upload: BucketConfig {
                per_second: 1,
                burst: 1,
            },
            ..RateLimitConfig::default()
        });
        let t0 = Instant::now();
        let submit = Some(RouteClass::Submit);
        assert!(l.check_route("a", Some("o"), submit, t0).is_ok());
        assert!(l.check_route("a", Some("o"), submit, t0).is_ok());
        assert_eq!(l.check_route("a", Some("o"), submit, t0), Err(1));
        assert!(
            l.check("a", Some("o"), t0).is_ok(),
            "other routes keep the wide bucket"
        );
        assert!(
            l.check_route("b", Some("o"), submit, t0).is_ok(),
            "per principal"
        );
        let upload = Some(RouteClass::Upload);
        assert!(l.check_route("a", None, upload, t0).is_ok());
        assert_eq!(l.check_route("a", None, upload, t0), Err(1));
        assert!(l
            .check_route("a", None, submit, t0 + Duration::from_secs(1))
            .is_ok());
    }

    #[test]
    fn route_classes() {
        let post = Method::POST;
        for (path, class) in [
            ("/api/v1/uploads", Some(RouteClass::Upload)),
            ("/uploads", Some(RouteClass::Upload)),
            ("/api/v1/uploads/up_1:complete", None),
            ("/api/v1/projects/prj_1/runs", Some(RouteClass::Submit)),
            ("/api/v1/projects/prj_1/runs:validate", None),
            (
                "/api/v1/projects/prj_1/evaluations",
                Some(RouteClass::Submit),
            ),
            ("/api/v1/runs/run_1:branch", Some(RouteClass::Submit)),
            ("/api/v1/runs/run_1%3Abranch", Some(RouteClass::Submit)),
            ("/api/v1/runs/run_1:resume", Some(RouteClass::Submit)),
            (
                "/api/v1/projects/prj_1/models:import",
                Some(RouteClass::Submit),
            ),
            (
                "/api/v1/projects/prj_1/models%3Aimport",
                Some(RouteClass::Submit),
            ),
            (
                "/api/v1/projects/prj_1/weight-lab",
                Some(RouteClass::Submit),
            ),
            (
                "/api/v1/projects/prj_1/feedback/rounds",
                Some(RouteClass::Submit),
            ),
            ("/api/v1/datasets/ds_1/versions", Some(RouteClass::Submit)),
            (
                "/api/v1/model-versions/mv_1:export",
                Some(RouteClass::Submit),
            ),
            (
                "/api/v1/model-versions/mv_1:merge-adapter",
                Some(RouteClass::Submit),
            ),
            (
                "/api/v1/dataset-versions/dsv_1:export",
                Some(RouteClass::Submit),
            ),
            (
                "/api/v1/checkpoints/ck_1:consolidate",
                Some(RouteClass::Submit),
            ),
            ("/api/v1/model-versions/mv_1:acknowledge-license", None),
            ("/api/v1/runs/run_1:cancel", None),
        ] {
            assert_eq!(route_class(&post, path), class, "{path}");
        }
        assert_eq!(route_class(&Method::GET, "/api/v1/projects/p/runs"), None);
    }

    #[test]
    fn burst_then_refill() {
        let l = limiter((1, 2), (100, 100));
        let t0 = Instant::now();
        assert!(l.check("a", None, t0).is_ok());
        assert!(l.check("a", None, t0).is_ok());
        assert_eq!(l.check("a", None, t0), Err(1));
        assert!(l.check("b", None, t0).is_ok(), "buckets are per principal");
        assert!(l.check("a", None, t0 + Duration::from_secs(1)).is_ok());
    }

    #[test]
    fn org_bucket_is_shared_and_denials_cost_nothing() {
        let l = limiter((100, 100), (1, 2));
        let t0 = Instant::now();
        assert!(l.check("a", Some("acme"), t0).is_ok());
        assert!(l.check("b", Some("acme"), t0).is_ok());
        assert_eq!(l.check("c", Some("acme"), t0), Err(1));
        assert!(l.check("c", Some("other"), t0).is_ok());
        // "c" was denied above, so its own bucket is still full.
        let l2 = limiter((1, 1), (1, 1));
        assert!(l2.check("x", Some("o"), t0).is_ok());
        assert!(l2.check("x", Some("o"), t0).is_err());
    }

    #[test]
    fn retry_after_rounds_up() {
        let l = limiter((1, 1), (100, 100));
        let t0 = Instant::now();
        assert!(l.check("a", None, t0).is_ok());
        assert_eq!(l.check("a", None, t0 + Duration::from_millis(100)), Err(1));
        let slow = limiter((1, 1), (100, 100));
        assert!(slow.check("a", None, t0).is_ok());
        assert_eq!(slow.check("a", None, t0), Err(1));
    }
}
