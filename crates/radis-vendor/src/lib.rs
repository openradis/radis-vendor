//! `radis-vendor`: translates the RADIS delivery profile's out-of-band
//! invalidation intent into vendor CDN purge calls — fanned out,
//! concurrently, to every configured target.
//!
//! # Not a conformant implementation, on purpose
//!
//! Delivery-profile §9 says "no compliant implementation bundles a client
//! for any vendor's control-plane API." This crate is exactly that client,
//! for five providers, and therefore cannot be part of a conformant RADIS
//! implementation. It lives in its own repository for that reason, and
//! the dependency arrow only ever points one way:
//!
//! ```text
//! radis-vendor ──depends on──▶ radis-core / radis-http     ✅
//! radis-edge / radis-sync / radis-check ──▶ radis-vendor    ❌ never
//! ```
//!
//! # One process, many targets
//!
//! A `radis-vendor` process is configured with a list of **targets**
//! (`[[targets]]` — see [`config`]), each a name plus one adapter kind and
//! its settings. An operator running both Cloudflare and Fastly configures
//! two targets; a single-CDN deployment configures one, which stays the
//! common case. Every HTTP endpoint below acts on the *whole* target list
//! at once, via [`fanout`] — see that module for the all-or-nothing law and
//! why retries can repeat invalidation, including of intervening refills.
//! Retrying can also repeat provider charges and origin work.
//!
//! # One HTTP contract, deliberately not the delivery profile's own
//!
//! `radis-vendor` exposes exactly **one** endpoint to producers:
//! `POST /vendor/invalidate`. It is this crate's own contract, not spec
//! §5's out-of-band invalidation endpoint, and an earlier version of this
//! crate is the reason that distinction is called out explicitly here
//! rather than left implicit.
//!
//! ## `POST /vendor/invalidate` — always available, `202`-shaped
//!
//! It dispatches the named groups to **every** configured target,
//! concurrently ([`fanout::fan_out_purge`]), waits for all of them, and
//! answers `202 Accepted` — this crate's own success status — only when
//! **every** target accepted. The response body names every target's own
//! outcome (the body never blends them into one summary — see [`fanout`]'s
//! module docs). Any target rejecting, failing, or timing out yields `503
//! Service Unavailable` with `Retry-After: 1`, naming which targets did not
//! accept, so the caller's transactional outbox retains the intent and
//! retries the whole batch. **`202` is never a claim that the purge has
//! been applied anywhere** — only that every target's vendor accepted
//! responsibility for it eventually being applied, on its own schedule,
//! which is all most CDN purge APIs offer.
//!
//! A target configured for CloudFront's bounded completion poll
//! (`AdapterHandle::Confirming`, `[targets.cloudfront] completion_await_secs`)
//! is the one case where a target's own outcome can be stronger than a
//! bare receipt: when that target's `GetInvalidation` poll actually
//! observes `Completed` within its bound, the response names that target
//! `provider_completed` rather than `accepted` — see
//! [`fanout::TargetPurgeOutcome::provider_completed`]. This still costs
//! nothing to the endpoint's own `202`/`503` decision (a `provider_completed`
//! target still counts as accepted), but it does mean `/vendor/invalidate`
//! blocks, for *that* target only, up to its configured bound — an
//! operator opts into that added latency deliberately, in exchange for the
//! strongest per-target assurance any provider in this workspace offers.
//!
//! An earlier, single-target version of this endpoint distinguished `400`
//! (this adapter refused locally), `502` (the vendor rejected it), and
//! `503` (unreachable). That distinction does not compose across multiple
//! targets — there is no single HTTP status for "target A refused locally
//! while target B's transport failed" — and the only distinction that is
//! actually load-bearing for an outbox is binary: did every target accept,
//! or not? `radis-sync`'s fan-out makes the identical call for the
//! identical reason (see that crate's `fanout` module docs): collapse the
//! *why* into the response body, where a human or an evidence recorder can
//! still read it per target, and keep the HTTP status itself a clean
//! retry/don't-retry signal.
//!
//! # Why there is no `§5` endpoint here anymore
//!
//! An earlier version of this crate additionally exposed
//! `POST /.well-known/radis/invalidate` — the delivery profile's own §5
//! out-of-band endpoint — whenever every configured target could back a
//! `204` (CloudFront with a bounded `GetInvalidation` poll to `Completed`,
//! or `custom` with an operator's own synchronous declaration). That was a
//! defect, not a feature, and it is gone.
//!
//! §5.3.1 defines `204` precisely: no stored response in the named RADIS
//! group may be served without successful revalidation. CloudFront's
//! `GetInvalidation: Completed` does not mean that. It means the
//! `CreateInvalidation` *batch* finished processing — and whether that
//! batch matched anything at all depends on facts this adapter cannot see
//! from `GetInvalidation` alone: whether the distribution even carries a
//! `CacheTagConfig` (without one, CloudFront silently ignores the origin's
//! tag header, and `Completed` still gets returned for a batch that
//! matched nothing), and whether any cached object already held 50 tags
//! before this purge (CloudFront silently drops tags past that count,
//! per-object, at the declaration side — a fact `GetInvalidation` never
//! reports). A `204` built on `Completed` alone is a claim this software
//! cannot actually back, no matter how faithfully it polls.
//!
//! The evidence that settled this: `radis-evidence`, the sibling project
//! that turns outcomes like these into a receipt, already maps a
//! `radis-vendor` `Confirmed` outcome to `provider_completed` and
//! explicitly refuses to let anything reported by `radis-vendor` reach
//! `fence_acknowledged` — the vocabulary `radis-evidence` reserves for a
//! genuine §5.3.1 fence. Two components of the same ecosystem disagreed
//! about the same fact — whether `radis-vendor` could honestly impersonate
//! a RADIS consumer — and the stricter one was right. This crate no longer
//! disagrees with it.
//!
//! **What is kept, deliberately:** [`radis_vendor_core::ConfirmingVendorAdapter`],
//! [`radis_vendor_core::ConfirmedPurgeOutcome::Confirmed`], and CloudFront's
//! bounded poll to `Completed` are all still here, unchanged in mechanism
//! — see [`AdapterHandle::Confirming`]. That evidence is real and useful:
//! it is `provider_completed`, the strongest signal any CDN in this
//! workspace's table offers, and `/vendor/invalidate` still surfaces it
//! per target. Only the *impersonation of a RADIS consumer* — presenting
//! that signal as if it were spec §5's own `204` — is gone.
//! [`radis_vendor_core::PurgeOutcome::AcceptedOperatorClaimedSynchronous`]
//! survives for the identical reason: an operator's claim about their own
//! `custom` endpoint is still worth recording (`radis-evidence` maps it
//! deliberately, as an operator claim, distinct from a software
//! observation), it simply no longer produces a §5 endpoint either.
//!
//! `docs/PROVIDER-TRUTH.md` records the one condition under which a future
//! `radis-vendor` deployment could honestly reopen a real §5 endpoint: not
//! by inferring more from `GetInvalidation`, but by `radis-check` proving
//! the claim against the whole configured deployment, end to end.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod adapters;
pub mod auth;
pub mod config;
pub mod fanout;
#[cfg(feature = "mtls")]
pub mod mtls;
pub mod origin;

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use radis_core::Group;
use radis_vendor_core::{PurgeOutcome, Rejection, VendorAdapter};
use serde::Serialize;
use tokio::sync::Semaphore;

use fanout::{TargetPurgeOutcome, fan_out_purge};

/// `radis-vendor`'s own contract (see module docs): always available,
/// `202`-shaped, never a claim of application.
pub const VENDOR_INVALIDATE_PATH: &str = "/vendor/invalidate";

/// `GET /healthz` — operator liveness only, no JSON contract, matching
/// `radis-sync`'s identical endpoint for the same reason: neither process
/// stores anything a status contract could report on.
pub const HEALTHZ_PATH: &str = "/healthz";

/// The active adapter for one target.
///
/// Two cases, corresponding to whether this target's provider can
/// synchronously confirm a purge — `docs/PROVIDER-TRUTH.md`'s central
/// question — not to any endpoint this crate exposes on the strength of
/// that answer (see the crate root docs, "Why there is no `§5` endpoint
/// here anymore," for why that used to be true and no longer is):
///
/// - No provider that can ever confirm, or `custom` regardless of
///   `operator_declares_synchronous` → [`AdapterHandle::Plain`]. An
///   operator's synchronous claim about a `custom` endpoint is still
///   carried through to
///   [`radis_vendor_core::PurgeOutcome::AcceptedOperatorClaimedSynchronous`]
///   by the adapter itself; it does not change which `AdapterHandle`
///   variant wraps it.
/// - `cloudfront`, configured with a positive completion-poll bound →
///   [`AdapterHandle::Confirming`].
pub enum AdapterHandle {
    /// Every non-confirming case, including `custom` with
    /// `operator_declares_synchronous = true` (see the type's own docs).
    Plain(Box<dyn VendorAdapter>),
    /// `cloudfront`, configured with a positive `completion_await`.
    /// [`fanout::fan_out_purge`] calls
    /// [`purge_confirming`](radis_vendor_core::ConfirmingVendorAdapter::purge_confirming)
    /// for this variant, bounded by `completion_await`, rather than the
    /// plain, non-blocking `purge` every other variant gets.
    Confirming {
        /// The confirming adapter.
        adapter: Box<dyn radis_vendor_core::ConfirmingVendorAdapter>,
        /// How long `/vendor/invalidate` is willing to wait for *this
        /// target's* [`radis_vendor_core::ConfirmedPurgeOutcome::Confirmed`]
        /// before treating it as merely accepted. Not a fence bound — see
        /// the crate root docs — purely a completion-poll bound: how much
        /// added latency, for this one target, an operator has decided is
        /// worth paying for the strongest per-target assurance CloudFront
        /// can offer.
        completion_await: Duration,
    },
}

impl AdapterHandle {
    /// The active adapter's stable identifier — see
    /// [`VendorAdapter::name`].
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Plain(adapter) => adapter.name(),
            Self::Confirming { adapter, .. } => adapter.name(),
        }
    }

    /// Whether the active adapter has been run against a real vendor
    /// account — see [`VendorAdapter::verified_against_real_account`].
    #[must_use]
    pub fn verified_against_real_account(&self) -> bool {
        match self {
            Self::Plain(adapter) => adapter.verified_against_real_account(),
            Self::Confirming { adapter, .. } => adapter.verified_against_real_account(),
        }
    }
}

/// One configured target: an operator-chosen name (`[[targets]].name`,
/// unique among the configured targets — see [`AppState::try_new`]) and
/// the [`AdapterHandle`] built from that target's `kind` and settings.
///
/// `adapter` is an [`Arc`], not a [`Box`]: [`fanout::fan_out_purge`] spawns
/// one Tokio task per target, and a spawned task needs `'static` ownership
/// of whatever it touches — cloning an `Arc` handle into each task is the
/// cheap way to get that without requiring [`AdapterHandle`] (or the trait
/// objects it holds) to be [`Clone`] themselves.
#[derive(Clone)]
pub struct TargetHandle {
    /// This target's operator-chosen name.
    pub name: String,
    /// This target's adapter.
    pub adapter: Arc<AdapterHandle>,
}

struct Inner {
    auth_token: String,
    invalidate_origins: Vec<String>,
    targets: Vec<TargetHandle>,
    max_target_concurrency: usize,
    max_header_bytes: usize,
    max_header_members: usize,
}

/// Everything one running `radis-vendor` process needs to answer a
/// request. Cheap to clone: the expensive parts live behind an [`Arc`].
#[derive(Clone)]
pub struct AppState(Arc<Inner>);

impl AppState {
    /// Build the running state for a fleet of targets, failing instead of
    /// panicking on a configuration this crate can detect is wrong before
    /// serving any traffic. Authorization origins are normalized to the same
    /// URI-origin representation used for incoming invalidation requests.
    ///
    /// # Errors
    ///
    /// - `invalidate_origins` is empty or contains an invalid URI origin.
    /// - `targets` is empty — a purge fans out to every configured target
    ///   and requires every one of them to accept, so there must be at
    ///   least one (`config::Config::load` already rejects this for
    ///   file-loaded configuration; this re-check exists for a direct
    ///   library caller who built `targets` by hand).
    /// - two targets share a `name` (same rationale as above: `Config::load`
    ///   already rejects this for file-loaded configuration).
    /// - `max_target_concurrency` is `0` or exceeds
    ///   [`Semaphore::MAX_PERMITS`] (`config::Config::load` already rejects
    ///   this for file-loaded configuration; same SYNC-PUBLIC-API-style
    ///   re-check as above).
    pub fn try_new(
        auth_token: String,
        invalidate_origins: Vec<String>,
        targets: Vec<TargetHandle>,
        max_target_concurrency: usize,
        max_header_bytes: usize,
        max_header_members: usize,
    ) -> Result<Self, String> {
        validate_inbound_token(&auth_token).map_err(|e| format!("auth_token {e}"))?;
        let invalidate_origins = normalize_origins(&invalidate_origins)?;
        if targets.is_empty() {
            return Err(
                "at least one target must be configured — a purge fans out to every configured \
                 target and requires every one of them to accept"
                    .to_string(),
            );
        }

        let mut seen_names = std::collections::HashSet::with_capacity(targets.len());
        for target in &targets {
            if !seen_names.insert(target.name.as_str()) {
                return Err(format!(
                    "duplicate target name {:?}: every target's name must be unique",
                    target.name
                ));
            }
        }

        if max_target_concurrency == 0 || max_target_concurrency > Semaphore::MAX_PERMITS {
            return Err(format!(
                "max_target_concurrency must be between 1 and {} (Tokio's semaphore permit \
                 ceiling), got {}",
                Semaphore::MAX_PERMITS,
                max_target_concurrency
            ));
        }

        Ok(Self(Arc::new(Inner {
            auth_token,
            invalidate_origins,
            targets,
            max_target_concurrency,
            max_header_bytes,
            max_header_members,
        })))
    }

    /// Every configured target, in configuration order.
    #[must_use]
    pub fn targets(&self) -> &[TargetHandle] {
        &self.0.targets
    }
}

pub(crate) fn normalize_origins(origins: &[String]) -> Result<Vec<String>, String> {
    if origins.is_empty() {
        return Err("invalidate_origins must name at least one origin".into());
    }
    origins
        .iter()
        .map(|origin| {
            radis_http::UriOrigin::parse(origin)
                .map(|parsed| parsed.to_string())
                .map_err(|_| {
                    format!("invalidate_origins entry {origin:?} is not a valid URI origin")
                })
        })
        .collect()
}

/// Reject an inbound credential `auth::authenticate` could never match
/// safely, without ever including it in the error (mirrors radis-sync's
/// `config::validate_inbound_token`).
fn validate_inbound_token(token: &str) -> Result<(), &'static str> {
    if token.is_empty() {
        return Err("must not be empty");
    }
    if token.trim() != token {
        return Err("must not have leading or trailing whitespace");
    }
    if !token.is_ascii() || token.bytes().any(|byte| byte.is_ascii_control()) {
        return Err("cannot be used as an HTTP bearer credential: only visible ASCII is supported");
    }
    Ok(())
}

/// Build the axum router for one `radis-vendor` process.
/// [`VENDOR_INVALIDATE_PATH`] and [`HEALTHZ_PATH`] are the only routes —
/// see the crate root docs for why there is no third, conditional one.
pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route(VENDOR_INVALIDATE_PATH, post(vendor_invalidate))
        .route(HEALTHZ_PATH, get(healthz))
        .with_state(state)
}

/// `GET /healthz`: liveness only.
async fn healthz() -> &'static str {
    "ok"
}

/// `RADIS-Invalidation-Origin`, spec §5.2.1 — the event names its own
/// scope even though this process answers its own contract, not spec
/// §5's, on the strength of it (see the crate root docs).
const RADIS_INVALIDATION_ORIGIN: &str = "radis-invalidation-origin";

/// Read a field that must never be combined across repeated lines (mirrors
/// `radis-sync`'s identical helper, for the identical reason: `Authorization`
/// and `RADIS-Invalidation-Origin` are both single Structured Fields
/// *Items*, not list-valued fields, so two or more lines is ambiguous
/// rather than additive).
fn single_header_value<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    match (values.next(), values.next()) {
        (Some(value), None) => value.to_str().ok(),
        (None, _) | (Some(_), Some(_)) => None,
    }
}

/// Authenticate, parse `Cache-Group-Invalidation`, and authorize
/// `RADIS-Invalidation-Origin` for [`vendor_invalidate`] — kept as its own
/// function (rather than inlined) because the ordering rule below is
/// exactly spec §5.3's, even though this endpoint is this crate's own
/// contract, not spec §5's: reusing the identical request vocabulary and
/// the identical ordering rule is what lets a producer that already speaks
/// the delivery profile's own out-of-band request shape point it at this
/// endpoint unchanged.
///
/// Order matters (spec §5.3's "Authentication precedes parsing" and
/// §5.2.1/§5.2.2's field-then-origin ordering): an unauthenticated caller
/// must learn nothing about whether either header would have parsed, and a
/// malformed or unauthorized-origin request must never reach a single
/// target.
async fn authenticate_and_parse(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<(Vec<Group>, String), Box<Response>> {
    let authorization = single_header_value(headers, header::AUTHORIZATION.as_str());
    if let auth::AuthDecision::Unauthorized(challenge) =
        auth::authenticate(&state.0.auth_token, authorization)
    {
        let mut response = StatusCode::UNAUTHORIZED.into_response();
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static(challenge),
        );
        return Err(Box::new(response));
    }

    let mut values = headers.get_all("cache-group-invalidation").iter();
    let Some(first) = values.next() else {
        return Err((
            StatusCode::BAD_REQUEST,
            "missing Cache-Group-Invalidation header\n",
        )
            .into_response()
            .into());
    };
    let Ok(first) = first.to_str() else {
        return Err((
            StatusCode::BAD_REQUEST,
            "malformed Cache-Group-Invalidation header\n",
        )
            .into_response()
            .into());
    };
    if first.len() > state.0.max_header_bytes {
        return Err((
            StatusCode::BAD_REQUEST,
            format!(
                "Cache-Group-Invalidation is {} bytes, exceeding the configured maximum of {} bytes\n",
                first.len(), state.0.max_header_bytes
            ),
        )
            .into_response()
            .into());
    }

    // Keep a single field borrowed from the already parsed header block.
    // For repeated lines, check the prospective length before allocating
    // or copying the next value, so the configured cap also bounds this
    // component's extra parsing allocation.
    let mut combined = None;
    let mut running_len = first.len();
    for value in values {
        let Ok(value) = value.to_str() else {
            return Err((
                StatusCode::BAD_REQUEST,
                "malformed Cache-Group-Invalidation header\n",
            )
                .into_response()
                .into());
        };
        let Some(next_len) = running_len
            .checked_add(2)
            .and_then(|n| n.checked_add(value.len()))
        else {
            return Err((
                StatusCode::BAD_REQUEST,
                "Cache-Group-Invalidation combined length overflowed\n",
            )
                .into_response()
                .into());
        };
        if next_len > state.0.max_header_bytes {
            return Err((
                StatusCode::BAD_REQUEST,
                format!(
                    "Cache-Group-Invalidation is {} bytes, exceeding the configured \
                     maximum of {} bytes\n",
                    next_len, state.0.max_header_bytes
                ),
            )
                .into_response()
                .into());
        }
        let combined = combined.get_or_insert_with(|| first.to_owned());
        combined.reserve(2 + value.len());
        combined.push_str(", ");
        combined.push_str(value);
        running_len = next_len;
    }
    let raw = combined.as_deref().unwrap_or(first);

    let groups = match radis_http::parse_cache_group_invalidation(raw) {
        Ok(groups) => groups,
        Err(_parse_error) => {
            return Err((
                StatusCode::BAD_REQUEST,
                "malformed Cache-Group-Invalidation header\n",
            )
                .into_response()
                .into());
        }
    };
    if groups.len() > state.0.max_header_members {
        return Err((
            StatusCode::BAD_REQUEST,
            format!(
                "Cache-Group-Invalidation names {} groups, exceeding the configured maximum of \
                 {}\n",
                groups.len(),
                state.0.max_header_members
            ),
        )
            .into_response()
            .into());
    }

    let Some(raw_origin) = single_header_value(headers, RADIS_INVALIDATION_ORIGIN) else {
        return Err((
            StatusCode::BAD_REQUEST,
            "missing RADIS-Invalidation-Origin header\n",
        )
            .into_response()
            .into());
    };
    let Some(normalized_origin) = origin::parse_invalidation_origin_field(raw_origin) else {
        return Err((
            StatusCode::BAD_REQUEST,
            "malformed RADIS-Invalidation-Origin header\n",
        )
            .into_response()
            .into());
    };
    if !state
        .0
        .invalidate_origins
        .iter()
        .any(|o| o == &normalized_origin)
    {
        return Err(StatusCode::FORBIDDEN.into_response().into());
    }

    Ok((groups, normalized_origin))
}

/// `POST /vendor/invalidate`: fan out to every configured target and
/// report exactly what each one reported. See the module docs for the
/// full status-code contract.
async fn vendor_invalidate(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let (groups, origin) = match authenticate_and_parse(&state, &headers).await {
        Ok(v) => v,
        Err(response) => return *response,
    };
    let outcome = fan_out_purge(
        &state.0.targets,
        &groups,
        &origin,
        state.0.max_target_concurrency,
    )
    .await;
    vendor_response(outcome)
}

#[derive(Serialize)]
struct TargetResultBody {
    name: String,
    status: &'static str,
    detail: Option<String>,
    provider_reference: Option<String>,
}

#[derive(Serialize)]
struct VendorInvalidateBody {
    /// `"accepted"` only when every target's own `status` is itself an
    /// acceptance — see [`fanout::FanoutOutcome::all_accepted`].
    status: &'static str,
    targets: Vec<TargetResultBody>,
}

fn target_result_body(target: &TargetPurgeOutcome) -> TargetResultBody {
    let (status, detail, provider_reference) = match &target.outcome {
        // `provider_completed` overrides the plain "accepted" label only
        // when this target's adapter directly observed the vendor's own
        // completion signal within its configured completion-poll bound
        // (`AdapterHandle::Confirming`, CloudFront only, as of this
        // writing) — see `TargetPurgeOutcome::provider_completed`'s docs.
        // This is the strongest per-target assurance this crate reports,
        // and it is still not a claim that every representation in the
        // named RADIS group is fenced against being served stale (see the
        // crate root docs).
        PurgeOutcome::Accepted {
            detail,
            provider_reference,
        } if target.provider_completed => (
            "provider_completed",
            detail.clone(),
            provider_reference.clone(),
        ),
        PurgeOutcome::Accepted {
            detail,
            provider_reference,
        } => ("accepted", detail.clone(), provider_reference.clone()),
        PurgeOutcome::AcceptedOperatorClaimedSynchronous { detail } => (
            "accepted_operator_claimed_synchronous",
            detail.clone(),
            None,
        ),
        PurgeOutcome::Rejected(rejection) => {
            let status = match rejection {
                Rejection::RefusedLocally { .. } => "refused_locally",
                Rejection::RefusedByProvider { .. } => "refused_by_provider",
                // `Rejection` is `#[non_exhaustive]`: fail safe rather than
                // guess at a status this crate has never seen.
                _other => "refused",
            };
            (status, Some(rejection.to_string()), None)
        }
        PurgeOutcome::TransportFailed { reason } => {
            ("transport_failed", Some(reason.clone()), None)
        }
        // `PurgeOutcome` is `#[non_exhaustive]`: a future variant this
        // crate has never seen must not silently become a compile-time
        // success here.
        other => ("unrecognized_outcome", Some(format!("{other:?}")), None),
    };
    TargetResultBody {
        name: target.name.clone(),
        status,
        detail,
        provider_reference,
    }
}

fn vendor_response(outcome: fanout::FanoutOutcome) -> Response {
    let all_accepted = outcome.all_accepted();
    let targets: Vec<TargetResultBody> = outcome.targets.iter().map(target_result_body).collect();
    if all_accepted {
        (
            StatusCode::ACCEPTED,
            axum::Json(VendorInvalidateBody {
                status: "accepted",
                targets,
            }),
        )
            .into_response()
    } else if outcome.any_permanent_refusal() {
        // Deterministic refusal: retrying cannot change the answer, and
        // fan-out is all-or-nothing, so one permanently refusing target
        // means this batch can never be accepted. Telling the caller to
        // retry would put its outbox in a hot loop against a request that
        // cannot succeed. `400` with no `Retry-After` says the thing that
        // is actually true: change the request.
        (
            StatusCode::BAD_REQUEST,
            axum::Json(VendorInvalidateBody {
                status: "permanently_refused",
                targets,
            }),
        )
            .into_response()
    } else {
        let mut response = (
            StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(VendorInvalidateBody {
                status: "not_accepted_by_all_targets",
                targets,
            }),
        )
            .into_response();
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
        response
    }
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::Request;
    use radis_vendor_core::{
        ConfirmedPurgeFuture, ConfirmedPurgeOutcome, PurgeFuture, PurgeRequest,
    };
    use tower::ServiceExt;

    use super::*;

    struct AlwaysAccepts;
    impl VendorAdapter for AlwaysAccepts {
        fn name(&self) -> &'static str {
            "always-accepts"
        }
        fn verified_against_real_account(&self) -> bool {
            true
        }
        fn purge<'a>(&'a self, _request: PurgeRequest<'a>) -> PurgeFuture<'a> {
            Box::pin(async {
                PurgeOutcome::Accepted {
                    detail: None,
                    provider_reference: Some("ref-1".to_string()),
                }
            })
        }
    }

    struct AlwaysRefusesLocally;
    impl VendorAdapter for AlwaysRefusesLocally {
        fn name(&self) -> &'static str {
            "always-refuses"
        }
        fn verified_against_real_account(&self) -> bool {
            true
        }
        fn purge<'a>(&'a self, _request: PurgeRequest<'a>) -> PurgeFuture<'a> {
            Box::pin(async {
                PurgeOutcome::Rejected(Rejection::RefusedLocally {
                    reason: "deliberately refused for a test".to_string(),
                })
            })
        }
    }

    /// Fails the way a network does: transiently, so a retry might work.
    /// The counterpart to [`AlwaysRefusesLocally`], and the pair is what
    /// distinguishes the two response rules.
    struct AlwaysTransportFails;
    impl VendorAdapter for AlwaysTransportFails {
        fn name(&self) -> &'static str {
            "always-transport-fails"
        }
        fn verified_against_real_account(&self) -> bool {
            false
        }
        fn purge<'a>(&'a self, _request: PurgeRequest<'a>) -> radis_vendor_core::PurgeFuture<'a> {
            Box::pin(async {
                PurgeOutcome::TransportFailed {
                    reason: "connection reset".to_string(),
                }
            })
        }
    }

    struct AlwaysDeclaresSynchronous;
    impl VendorAdapter for AlwaysDeclaresSynchronous {
        fn name(&self) -> &'static str {
            "always-declares-synchronous"
        }
        fn verified_against_real_account(&self) -> bool {
            true
        }
        fn purge<'a>(&'a self, _request: PurgeRequest<'a>) -> PurgeFuture<'a> {
            Box::pin(async { PurgeOutcome::AcceptedOperatorClaimedSynchronous { detail: None } })
        }
    }

    struct AlwaysConfirms;
    impl VendorAdapter for AlwaysConfirms {
        fn name(&self) -> &'static str {
            "always-confirms"
        }
        fn verified_against_real_account(&self) -> bool {
            true
        }
        fn purge<'a>(&'a self, _request: PurgeRequest<'a>) -> PurgeFuture<'a> {
            Box::pin(async {
                PurgeOutcome::Accepted {
                    detail: None,
                    provider_reference: None,
                }
            })
        }
    }
    impl radis_vendor_core::ConfirmingVendorAdapter for AlwaysConfirms {
        fn purge_confirming<'a>(
            &'a self,
            _request: PurgeRequest<'a>,
            _await_completed: Duration,
        ) -> ConfirmedPurgeFuture<'a> {
            Box::pin(async {
                ConfirmedPurgeOutcome::Confirmed {
                    provider_reference: None,
                }
            })
        }
    }

    fn plain(name: &str, adapter: impl VendorAdapter + 'static) -> TargetHandle {
        TargetHandle {
            name: name.to_string(),
            adapter: Arc::new(AdapterHandle::Plain(Box::new(adapter))),
        }
    }

    fn confirming(
        name: &str,
        adapter: impl radis_vendor_core::ConfirmingVendorAdapter + 'static,
        completion_await: Duration,
    ) -> TargetHandle {
        TargetHandle {
            name: name.to_string(),
            adapter: Arc::new(AdapterHandle::Confirming {
                adapter: Box::new(adapter),
                completion_await,
            }),
        }
    }

    fn state_with(targets: Vec<TargetHandle>) -> AppState {
        AppState::try_new(
            "tok".to_string(),
            vec!["https://shop.example".to_string()],
            targets,
            8,
            config::DEFAULT_MAX_HEADER_BYTES,
            config::DEFAULT_MAX_HEADER_MEMBERS,
        )
        .expect("valid test state")
    }

    fn request(path: &str) -> Request<Body> {
        Request::builder()
            .method("POST")
            .uri(path)
            .header("authorization", "Bearer tok")
            .header("cache-group-invalidation", "\"article:42\"")
            .header("radis-invalidation-origin", "\"https://shop.example\"")
            .body(Body::empty())
            .unwrap()
    }

    // ---- /vendor/invalidate is always present -----------------------

    #[tokio::test]
    async fn vendor_invalidate_exists_for_a_plain_non_confirming_target() {
        let state = state_with(vec![plain("alpha", AlwaysAccepts)]);
        let router = build_router(state);
        let response = router
            .oneshot(request(VENDOR_INVALIDATE_PATH))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::ACCEPTED);
    }

    // ---- law: two targets, both accept -> success, both named --------

    #[tokio::test]
    async fn two_accepting_targets_yield_202_naming_both_as_accepted() {
        let state = state_with(vec![
            plain("alpha", AlwaysAccepts),
            plain("bravo", AlwaysAccepts),
        ]);
        let router = build_router(state);
        let response = router
            .oneshot(request(VENDOR_INVALIDATE_PATH))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(text.contains("\"status\":\"accepted\""), "{text}");
        assert!(text.contains("alpha"), "{text}");
        assert!(text.contains("bravo"), "{text}");
    }

    // ---- law: one failing target among two -> non-success, failing ---
    // ---- named, succeeding one still reported as having succeeded ----

    #[tokio::test]
    async fn one_permanently_refusing_target_yields_400_and_no_retry_after() {
        let state = state_with(vec![
            plain("alpha", AlwaysAccepts),
            plain("bravo", AlwaysRefusesLocally),
        ]);
        let router = build_router(state);
        let response = router
            .oneshot(request(VENDOR_INVALIDATE_PATH))
            .await
            .unwrap();
        // A local refusal is deterministic: the same request will be
        // refused identically forever, and fan-out is all-or-nothing, so
        // this batch can never be accepted. Telling the caller to retry
        // would be a hot loop against something that cannot succeed.
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert!(
            response.headers().get(header::RETRY_AFTER).is_none(),
            "a permanent refusal must not invite a retry"
        );
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(
            text.contains("\"status\":\"permanently_refused\""),
            "{text}"
        );
        assert!(text.contains("\"name\":\"bravo\""), "{text}");
        assert!(text.contains("\"status\":\"refused_locally\""), "{text}");
        assert!(
            text.contains("\"name\":\"alpha\"") && text.contains("\"status\":\"accepted\""),
            "the succeeding target must still be reported as accepted: {text}"
        );
    }

    #[tokio::test]
    async fn one_transiently_failing_target_yields_503_and_invites_a_retry() {
        // The counterpart to the test above, and the reason the two rules
        // exist: a transport failure may well succeed next time, so the
        // caller's outbox should keep the intent and try again. Getting
        // this pair backwards is how a component becomes either a hot loop
        // or a silent data-loss path.
        let state = state_with(vec![
            plain("alpha", AlwaysAccepts),
            plain("bravo", AlwaysTransportFails),
        ]);
        let router = build_router(state);
        let response = router
            .oneshot(request(VENDOR_INVALIDATE_PATH))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            response
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok()),
            Some("1")
        );
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(
            text.contains("\"status\":\"not_accepted_by_all_targets\""),
            "{text}"
        );
        assert!(text.contains("\"name\":\"alpha\""), "{text}");
        assert!(text.contains("\"name\":\"bravo\""), "{text}");
    }

    // ---- law: the §5 path does not exist on this server at all, for --
    // ---- any target shape — there is no conditional third route ------

    #[tokio::test]
    async fn the_delivery_profile_fence_path_is_an_ordinary_404_for_a_plain_target() {
        let state = state_with(vec![plain("alpha", AlwaysAccepts)]);
        let router = build_router(state);
        let response = router
            .oneshot(request("/.well-known/radis/invalidate"))
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::NOT_FOUND,
            "this process never routes the delivery profile's own §5 endpoint at all"
        );
    }

    #[tokio::test]
    async fn the_delivery_profile_fence_path_is_an_ordinary_404_even_for_a_confirming_target() {
        // The law this test exists to pin: a target that CAN confirm
        // (CloudFront's bounded completion poll) still does not cause this
        // process to impersonate the delivery profile's own §5 endpoint —
        // see the crate root docs, "Why there is no §5 endpoint here
        // anymore."
        let state = state_with(vec![confirming(
            "cloudfront-us",
            AlwaysConfirms,
            Duration::from_secs(1),
        )]);
        let router = build_router(state);
        let response = router
            .oneshot(request("/.well-known/radis/invalidate"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    // ---- law: an operator's synchronous claim about a custom endpoint --
    // ---- is still reported, distinctly, on /vendor/invalidate ----------

    #[tokio::test]
    async fn an_operator_claimed_synchronous_target_is_reported_distinctly_and_still_counts_as_accepted()
     {
        let state = state_with(vec![plain("custom-main", AlwaysDeclaresSynchronous)]);
        let router = build_router(state);
        let response = router
            .oneshot(request(VENDOR_INVALIDATE_PATH))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(
            text.contains("\"status\":\"accepted_operator_claimed_synchronous\""),
            "{text}"
        );
    }

    // ---- law: a target that actually observes the vendor's own --------
    // ---- completion signal is reported provider_completed, and that ----
    // ---- still counts as accepted for the overall 202 decision ---------

    #[tokio::test]
    async fn a_confirming_target_that_reaches_completed_is_reported_provider_completed() {
        let state = state_with(vec![confirming(
            "cloudfront-us",
            AlwaysConfirms,
            Duration::from_secs(1),
        )]);
        let router = build_router(state);
        let response = router
            .oneshot(request(VENDOR_INVALIDATE_PATH))
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::ACCEPTED,
            "provider_completed is stronger than accepted, so it must still count as acceptance"
        );
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(text.contains("\"status\":\"provider_completed\""), "{text}");
    }

    // ---- law: duplicate target names -> startup error ------------------

    #[test]
    fn duplicate_target_names_are_a_specific_startup_error() {
        let err = AppState::try_new(
            "tok".to_string(),
            vec!["https://shop.example".to_string()],
            vec![plain("alpha", AlwaysAccepts), plain("alpha", AlwaysAccepts)],
            8,
            config::DEFAULT_MAX_HEADER_BYTES,
            config::DEFAULT_MAX_HEADER_MEMBERS,
        )
        .map(|_state| ())
        .expect_err("duplicate target names must be a startup error");
        assert!(err.contains("duplicate"), "{err}");
        assert!(err.contains("alpha"), "{err}");
    }

    #[test]
    fn zero_targets_is_a_specific_startup_error() {
        let err = AppState::try_new(
            "tok".to_string(),
            vec!["https://shop.example".to_string()],
            vec![],
            8,
            config::DEFAULT_MAX_HEADER_BYTES,
            config::DEFAULT_MAX_HEADER_MEMBERS,
        )
        .map(|_state| ())
        .expect_err("an empty target list must be a startup error");
        assert!(err.contains("target"), "{err}");
    }

    #[test]
    fn max_target_concurrency_above_the_semaphore_ceiling_is_an_error_not_a_panic() {
        let err = AppState::try_new(
            "tok".to_string(),
            vec!["https://shop.example".to_string()],
            vec![plain("alpha", AlwaysAccepts)],
            Semaphore::MAX_PERMITS + 1,
            config::DEFAULT_MAX_HEADER_BYTES,
            config::DEFAULT_MAX_HEADER_MEMBERS,
        )
        .map(|_state| ())
        .expect_err("above the ceiling must be rejected");
        assert!(err.contains("max_target_concurrency"), "{err}");
    }

    /// Regression: the public embedding constructor must not build an
    /// endpoint around an unusable inbound credential (an empty token used
    /// to accept `Authorization: Bearer `), and must not echo the value.
    #[test]
    fn an_unusable_inbound_token_is_a_startup_error() {
        for token in ["", " synthetic-secret-sentinel-XYZ", "synthetic\tsecret"] {
            let err = AppState::try_new(
                token.to_string(),
                vec!["https://shop.example".to_string()],
                vec![plain("alpha", AlwaysAccepts)],
                8,
                config::DEFAULT_MAX_HEADER_BYTES,
                config::DEFAULT_MAX_HEADER_MEMBERS,
            )
            .map(|_state| ())
            .expect_err("an unusable inbound token must be a startup error");
            assert!(err.starts_with("auth_token "), "{err}");
            assert!(
                !err.contains("sentinel") && !err.contains("secret"),
                "{err}"
            );
        }
    }

    /// Positive control for the startup check above: a real token still
    /// opens the endpoint.
    #[tokio::test]
    async fn a_configured_token_still_authenticates() {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let state = state_with(vec![plain("alpha", CountingAccepts(Arc::clone(&calls)))]);
        let response = build_router(state)
            .oneshot(request(VENDOR_INVALIDATE_PATH))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    /// README's `400` row: there is no preflight. A local refusal is decided
    /// inside one target's dispatch, so every attempt still reaches the
    /// other targets.
    #[tokio::test]
    async fn a_permanently_refused_batch_does_not_stop_other_targets() {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let state = state_with(vec![
            plain("alpha", CountingAccepts(Arc::clone(&calls))),
            plain("bravo", AlwaysRefusesLocally),
        ]);
        let router = build_router(state);
        for attempt in 1..=2 {
            let response = router
                .clone()
                .oneshot(request(VENDOR_INVALIDATE_PATH))
                .await
                .unwrap();
            // Positive control: the documented status.
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            assert_eq!(
                calls.load(std::sync::atomic::Ordering::SeqCst),
                attempt,
                "there is no preflight: every attempt reaches the other targets (README)"
            );
        }
    }

    struct CountingAccepts(Arc<std::sync::atomic::AtomicUsize>);
    impl VendorAdapter for CountingAccepts {
        fn name(&self) -> &'static str {
            "counting-accepts"
        }
        fn verified_against_real_account(&self) -> bool {
            true
        }
        fn purge<'a>(&'a self, _request: PurgeRequest<'a>) -> PurgeFuture<'a> {
            Box::pin(async move {
                self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                PurgeOutcome::Accepted {
                    detail: None,
                    provider_reference: None,
                }
            })
        }
    }

    #[tokio::test]
    async fn an_unauthenticated_request_is_rejected_before_any_target_is_ever_called() {
        let state = state_with(vec![plain("alpha", AlwaysAccepts)]);
        let router = build_router(state);
        let mut req = request(VENDOR_INVALIDATE_PATH);
        req.headers_mut().remove("authorization");
        let response = router.oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn an_origin_outside_the_allowlist_is_forbidden() {
        let state = state_with(vec![plain("alpha", AlwaysAccepts)]);
        let router = build_router(state);
        let mut req = request(VENDOR_INVALIDATE_PATH);
        req.headers_mut().insert(
            "radis-invalidation-origin",
            HeaderValue::from_static("\"https://other.example\""),
        );
        let response = router.oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
    #[tokio::test]
    async fn configured_origin_spellings_are_equivalent() {
        let mut statuses = Vec::new();
        for configured in [
            "https://shop.example",
            "HTTPS://Shop.Example:443/",
            "https://shop.example/",
        ] {
            let path = std::env::temp_dir()
                .join(format!("radis-vendor-origin-{}.toml", std::process::id()));
            std::fs::write(
                &path,
                format!(
                    r#"[listen]
address = "127.0.0.1:0"
[auth]
token_env = "PATH"
invalidate_origins = ["{configured}"]
[[targets]]
name = "main"
kind = "custom"
[targets.custom]
url = "https://internal-cache.example/purge"
"#
                ),
            )
            .unwrap();
            let config = config::Config::load(&path).unwrap();
            std::fs::remove_file(&path).unwrap();
            assert_eq!(
                config.auth.invalidate_origins,
                vec!["https://shop.example".to_owned()]
            );
            let state = AppState::try_new(
                "tok".into(),
                config.auth.invalidate_origins,
                vec![plain("alpha", AlwaysAccepts)],
                8,
                65536,
                4096,
            )
            .unwrap();
            let router = build_router(state);
            let good = router
                .clone()
                .oneshot(request(VENDOR_INVALIDATE_PATH))
                .await
                .unwrap()
                .status();
            let mut other = request(VENDOR_INVALIDATE_PATH);
            other.headers_mut().insert(
                "radis-invalidation-origin",
                "\"https://other.example\"".parse().unwrap(),
            );
            let denied = router.oneshot(other).await.unwrap().status();
            assert_eq!(denied, StatusCode::FORBIDDEN);
            println!("configured={configured:?} canonical_request={good} unrelated={denied}");
            statuses.push(good);
        }
        assert_eq!(statuses, vec![StatusCode::ACCEPTED; 3]);
    }

    #[test]
    fn library_origin_configuration_is_normalized_and_validated() {
        let state = AppState::try_new(
            "tok".into(),
            vec!["HTTPS://Shop.Example:443/".into()],
            vec![plain("alpha", AlwaysAccepts)],
            8,
            65536,
            4096,
        )
        .unwrap();
        assert_eq!(state.0.invalidate_origins, ["https://shop.example"]);
        for origins in [vec![], vec!["https://shop.example/path".into()]] {
            assert!(
                AppState::try_new(
                    "tok".into(),
                    origins,
                    vec![plain("alpha", AlwaysAccepts)],
                    8,
                    65536,
                    4096
                )
                .is_err()
            );
        }
    }
}
