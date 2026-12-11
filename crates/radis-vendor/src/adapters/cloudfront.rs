//! CloudFront's `CreateInvalidation` / `GetInvalidation` — the only
//! provider in this project's table that can reach
//! `ConfirmedPurgeOutcome::Confirmed`, because `GetInvalidation` polls a
//! terminal status. See `docs/PROVIDER-TRUTH.md`'s CloudFront section for
//! the full citation trail (verified 2026-08-25 against
//! `docs.aws.amazon.com/AmazonCloudFront/latest/DeveloperGuide/invalidation-by-tags.html`).
//!
//! # What is implemented, and what is unverified
//!
//! Implemented: tag-to-`#path` translation, provider character limits and
//! a local request-count bound ([`build_paths`]), the `CreateInvalidation`
//! XML request body ([`InvalidationRequestShape::xml_body`]),
//! `GetInvalidation` status parsing ([`parse_status`]), the bounded
//! poll-to-`Completed` loop ([`poll_until_completed`]), and AWS SigV4
//! request signing (`sigv4`, hand-rolled rather than pulled from
//! the AWS SDK — see that module's docs for the trade and for the two
//! narrowing assumptions it makes).
//!
//! What is **not** done is verification against a real AWS account. No
//! call in this adapter has ever reached CloudFront. The signing algorithm
//! is unit-tested against its own documented properties, which is a
//! different and much weaker thing than a `200` from the real API:
//! `VERIFIED_AGAINST_REAL_ACCOUNT` is `false` and stays false until
//! somebody runs it. A correct signature is not a working adapter.
//!
//! `CloudFrontAdapter::purge` and `purge_confirming` validate the request
//! (via [`build_paths`]) before signing or sending it. An invalid request
//! (bad tag characters, too many tags) returns `Rejected(RefusedLocally)`
//! without contacting the provider.
//!
//! # Provider-key projection (`project_group_keys`)
//!
//! CloudFront tags are documented case-insensitive and forbid spaces
//! outright (`docs/PROVIDER-TRUTH.md`), so a RADIS group sent literally can
//! collide with a different group that differs only by case, or can be
//! refused outright for containing a space. `[targets.cloudfront]
//! project_group_keys = true` (default `false` — see `config`'s module
//! docs for why) makes this adapter send
//! [`radis_vendor_core::ProviderKey::v1`] instead of the literal group name
//! for every tag in the batch: a fixed 66-character lowercase-hex string
//! that can never collide on case and never contains a space, so
//! `unrepresentable_reason` never triggers for a projected batch (it is
//! only ever consulted for the non-projected path — see [`build_paths`]).
//!
//! Projection changes neither the local [`MAX_TAGS_PER_BATCH`] request bound
//! nor CloudFront's separate 50-tags-per-object declaration limit. Origin
//! producers remain responsible for keeping each object's declaration valid.
//!
//! Projection is one-way. An operator looking at this distribution's
//! invalidation history in the AWS console sees `#r1…`, not the RADIS
//! group name; [`CloudFrontAdapter::purge`] records the group-to-key
//! mapping in its [`PurgeOutcome::Accepted`] `detail` at purge time so that
//! correlation survives into whatever this software logs or reports, even
//! though the projection itself cannot be reversed.

use std::future::Future;
use std::time::Duration;

use radis_core::Group;
use radis_vendor_core::{
    ConfirmedPurgeFuture, ConfirmedPurgeOutcome, ConfirmingVendorAdapter, ProviderKey, PurgeFuture,
    PurgeOutcome, PurgeRequest, Rejection, VendorAdapter,
};
use serde::Deserialize;

/// Local bound on one invalidation's selector count. This is not the
/// provider's 50-tags-per-object declaration limit. Provider account and
/// concurrent-invalidation quotas are enforced by AWS, and may reject a call.
pub const MAX_TAGS_PER_BATCH: usize = 100;

/// CloudFront's documented cap on one tag's length.
pub const MAX_TAG_LEN: usize = 256;

/// How often [`poll_until_completed`] re-checks status by default.
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(2);

/// CloudFront's control-plane host. Global: the service is not
/// regional, even though SigV4 still requires a region in the credential
/// scope (`us-east-1`, per AWS's own documentation for this API).
const CLOUDFRONT_HOST: &str = "cloudfront.amazonaws.com";

/// `[adapter.cloudfront]` settings.
///
/// `completion_await_secs` is the ask described in `config`'s module
/// docs: it exists only here, so asking for the bounded completion poll
/// on any other adapter is not a field `serde` knows how to parse.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CloudFrontConfig {
    /// The CloudFront distribution ID to invalidate within.
    pub distribution_id: String,
    /// Name of the environment variable holding an AWS access key ID
    /// authorized to invalidate this distribution.
    pub access_key_id_env: String,
    /// Name of the environment variable holding the matching AWS secret
    /// access key.
    pub secret_access_key_env: String,
    /// The AWS region to sign requests for. CloudFront itself is global,
    /// but SigV4 signing still names a region (`us-east-1` for
    /// CloudFront's control-plane API).
    #[serde(default = "default_region")]
    pub region: String,
    /// How long `/vendor/invalidate` is willing to poll `GetInvalidation`
    /// for this target before reporting it merely accepted. `0` (the
    /// default) means "not configured for the completion poll":
    /// [`CloudFrontAdapter::completion_await`] requires this to be
    /// positive before wrapping this target as
    /// [`crate::AdapterHandle::Confirming`]. Not a fence bound — see the
    /// `crate` root docs of the `radis-vendor` crate — purely how much
    /// added latency an operator is willing to pay, for this target only,
    /// for the strongest per-target assurance CloudFront can offer
    /// (`provider_completed`).
    #[serde(default)]
    pub completion_await_secs: u64,
    /// See this module's "Provider-key projection" docs. Default `false`
    /// — see `config`'s module docs for why projection is opt-in.
    #[serde(default)]
    pub project_group_keys: bool,
}

fn default_region() -> String {
    "us-east-1".to_string()
}

/// Why a group name cannot appear in a CloudFront `Paths` tag entry.
///
/// Delivery-profile §3.3.5 has no CloudFront compatibility profile — that
/// is a documented spec gap (`docs/PROVIDER-TRUTH.md`'s closing section),
/// not an oversight here — so unlike `cloudflare`/`fastly` this adapter
/// cannot reuse `radis_http::Compatibility` and encodes CloudFront's own
/// documented constraints directly.
fn unrepresentable_reason(name: &str) -> Option<&'static str> {
    // `radis_core::Group::new` already restricts every group name to
    // printable ASCII 0x20..=0x7E, so the only bytes left to exclude for
    // CloudFront's documented 33-126 range are the ones below 33 within
    // that window — which is exactly one byte, space (0x20) — plus the
    // comma CloudFront documents as forbidden alongside it.
    if name.contains(' ') {
        return Some("contains a space, which CloudFront's tag syntax forbids");
    }
    if name.contains(',') {
        return Some("contains a comma, which CloudFront's tag syntax forbids");
    }
    if name.len() > MAX_TAG_LEN {
        return Some("longer than CloudFront's 256-character tag limit");
    }
    None
}

/// Translate groups into `#tag` selectors after whole-batch validation.
/// The adapter's local [`MAX_TAGS_PER_BATCH`] bound applies with or without
/// projection. The provider's 50-tags-per-object limit applies to declarations,
/// not to an event naming memberships across multiple objects.
///
/// `project` selects between the two paths this module's docs describe:
/// `false` sends `group.as_str()` literally and applies
/// `unrepresentable_reason`'s refusal rule; `true` sends
/// [`ProviderKey::v1`]`(origin, group)` for every group instead, which is
/// always representable (fixed-length lowercase hex), so
/// `unrepresentable_reason` is never consulted on that path.
///
/// # Errors
///
/// A message naming the offending group name or the batch size.
pub fn build_paths(groups: &[Group], origin: &str, project: bool) -> Result<Vec<String>, String> {
    if groups.is_empty() {
        return Err("an invalidation must contain at least one tag".into());
    }
    if groups.len() > MAX_TAGS_PER_BATCH {
        return Err(format!(
            "{} tags in one invalidation batch exceeds this adapter's local limit of {}; \
             split into multiple invalidations",
            groups.len(),
            MAX_TAGS_PER_BATCH
        ));
    }
    let mut paths = Vec::with_capacity(groups.len());
    for group in groups {
        if project {
            paths.push(format!("#{}", ProviderKey::v1(origin, group).as_str()));
            continue;
        }
        if let Some(reason) = unrepresentable_reason(group.as_str()) {
            return Err(format!(
                "group {:?} is not representable as a CloudFront tag: {reason}",
                group.as_str()
            ));
        }
        paths.push(format!("#{}", group.as_str()));
    }
    Ok(paths)
}

/// The `CreateInvalidation` request shape: everything needed to build the
/// request except its SigV4 signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidationRequestShape {
    /// The distribution to invalidate within.
    pub distribution_id: String,
    /// A caller-supplied idempotency token, per CloudFront's API — reusing
    /// one for a different `Paths` list is an error at CloudFront's end,
    /// so this must be unique per distinct invalidation request.
    pub caller_reference: String,
    /// The `#tag`-prefixed paths to invalidate, from [`build_paths`].
    pub paths: Vec<String>,
}

impl InvalidationRequestShape {
    /// The request path: `/2020-05-31/distribution/{id}/invalidation`.
    #[must_use]
    pub fn request_path(&self) -> String {
        format!(
            "/2020-05-31/distribution/{}/invalidation",
            self.distribution_id
        )
    }

    /// The `CreateInvalidation` XML request body.
    #[must_use]
    pub fn xml_body(&self) -> String {
        let items: String = self
            .paths
            .iter()
            .map(|p| format!("<Path>{}</Path>", xml_escape(p)))
            .collect();
        format!(
            "<InvalidationBatch xmlns=\"http://cloudfront.amazonaws.com/doc/2020-05-31/\">\
             <CallerReference>{}</CallerReference>\
             <Paths><Quantity>{}</Quantity><Items>{items}</Items></Paths>\
             </InvalidationBatch>",
            xml_escape(&self.caller_reference),
            self.paths.len(),
        )
    }

    /// The `GetInvalidation` request path once `CreateInvalidation`
    /// returns an invalidation ID: `.../invalidation/{id}`.
    #[must_use]
    pub fn status_request_path(&self, invalidation_id: &str) -> String {
        format!("{}/{invalidation_id}", self.request_path())
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Extract `<Status>...</Status>` from a `GetInvalidation` (or
/// `CreateInvalidation`) XML response — a deliberately minimal substring
/// scan rather than a full XML parser dependency, sufficient because
/// CloudFront's response has exactly one `Status` element to find.
#[must_use]
pub fn parse_status(xml: &str) -> Option<&str> {
    let start = xml.find("<Status>")? + "<Status>".len();
    let end = xml[start..].find("</Status>")?;
    Some(&xml[start..start + end])
}

/// Extract `<Id>...</Id>` (the invalidation ID `CreateInvalidation`
/// returns), by the same minimal-scan approach as [`parse_status`].
#[must_use]
pub fn parse_invalidation_id(xml: &str) -> Option<&str> {
    let start = xml.find("<Id>")? + "<Id>".len();
    let end = xml[start..].find("</Id>")?;
    Some(&xml[start..start + end])
}

/// The result of [`poll_until_completed`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PollOutcome {
    /// `GetInvalidation` reported `Completed` within the bound.
    Completed,
    /// The bound elapsed before `Completed` was observed (including the
    /// case where every poll so far reported `InProgress`).
    TimedOut,
    /// A poll attempt itself failed (transport or a non-success API
    /// response) — `poll_until_completed` does not retry a failed poll
    /// attempt indefinitely within the same bound; the caller decides
    /// what a failed poll attempt means for the overall purge outcome.
    Error(String),
}

/// Poll `get_status` (one simulated `GetInvalidation` call per invocation)
/// until it reports the string `"Completed"`, or `await_completed`
/// elapses, whichever comes first. Never infers completion from elapsed
/// time alone — only a literal `"Completed"` status reaches
/// [`PollOutcome::Completed`].
///
/// Generic over `get_status` specifically so this polling law can be
/// pinned by a test with a fake, deterministic status sequence — see this
/// module's tests — independently of signing and provider access.
pub async fn poll_until_completed<F, Fut>(
    mut get_status: F,
    await_completed: Duration,
    poll_interval: Duration,
) -> PollOutcome
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<String, String>>,
{
    let deadline = tokio::time::Instant::now() + await_completed;
    loop {
        if tokio::time::Instant::now() >= deadline {
            return PollOutcome::TimedOut;
        }
        let status = tokio::time::timeout_at(deadline, get_status()).await;
        // Check again even for an immediately-ready future: timeout_at can
        // prefer its inner result when both it and the deadline are ready.
        if tokio::time::Instant::now() >= deadline {
            return PollOutcome::TimedOut;
        }
        match status {
            Ok(Ok(status)) if status == "Completed" => return PollOutcome::Completed,
            Ok(Ok(_not_yet_completed)) => {}
            Ok(Err(e)) => return PollOutcome::Error(e),
            Err(_) => return PollOutcome::TimedOut,
        }
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return PollOutcome::TimedOut;
        }
        tokio::time::sleep(poll_interval.min(deadline - now)).await;
    }
}

/// The CloudFront `CreateInvalidation`/`GetInvalidation` adapter.
///
/// Fully implemented, including SigV4 signing, and never once run against
/// a real AWS account — see the module docs for what that distinction
/// costs a reader who is deciding whether to trust it.
pub struct CloudFrontAdapter {
    client: reqwest::Client,
    distribution_id: String,
    access_key_id: String,
    secret_access_key: String,
    region: String,
    project_group_keys: bool,
}

impl std::fmt::Debug for CloudFrontAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CloudFrontAdapter")
            .field("distribution_id", &self.distribution_id)
            .field("access_key_id", &"[REDACTED]")
            .field("secret_access_key", &"[REDACTED]")
            .field("region", &self.region)
            .field("project_group_keys", &self.project_group_keys)
            .finish_non_exhaustive()
    }
}

impl CloudFrontAdapter {
    /// Not verified against a real AWS account. SigV4 signing and request
    /// handling are implemented and locally tested; live-provider behavior
    /// remains unverified. See `docs/PROVIDER-TRUTH.md`.
    pub const VERIFIED_AGAINST_REAL_ACCOUNT: bool = false;

    /// Build a `CloudFrontAdapter`, resolving both env vars immediately.
    ///
    /// # Errors
    ///
    /// A message naming whichever of `access_key_id_env` /
    /// `secret_access_key_env` is unset.
    pub fn new(config: &CloudFrontConfig, client: reqwest::Client) -> Result<Self, String> {
        let access_key_id = std::env::var(&config.access_key_id_env).map_err(|_| {
            format!(
                "[adapter.cloudfront] access_key_id_env names {:?}, which is unset in this \
                 process's environment",
                config.access_key_id_env
            )
        })?;
        let secret_access_key = std::env::var(&config.secret_access_key_env).map_err(|_| {
            format!(
                "[adapter.cloudfront] secret_access_key_env names {:?}, which is unset in this \
                 process's environment",
                config.secret_access_key_env
            )
        })?;
        Ok(Self {
            client,
            distribution_id: config.distribution_id.clone(),
            access_key_id,
            secret_access_key,
            region: config.region.clone(),
            project_group_keys: config.project_group_keys,
        })
    }

    /// Whether this adapter, as configured, should be wrapped as
    /// [`crate::AdapterHandle::Confirming`] with a bounded completion poll
    /// — see `config`'s module docs. Not a fence ask (see the `radis-vendor`
    /// crate root docs for why that distinction matters): purely how long
    /// `/vendor/invalidate` will wait for this target's own `Completed`
    /// before reporting it merely accepted.
    #[must_use]
    pub fn completion_await(config: &CloudFrontConfig) -> Option<Duration> {
        (config.completion_await_secs > 0)
            .then(|| Duration::from_secs(config.completion_await_secs))
    }

    /// `POST CreateInvalidation`, returning the invalidation ID.
    ///
    /// # Errors
    ///
    /// A [`PurgeOutcome`] describing the failure, so the caller can return
    /// it directly rather than re-deriving one.
    async fn create_invalidation(
        &self,
        shape: &InvalidationRequestShape,
    ) -> Result<String, PurgeOutcome> {
        let path = shape.request_path();
        let body = shape.xml_body();
        let url = format!("https://{CLOUDFRONT_HOST}{path}");
        let request = self
            .signed(self.client.post(&url), "POST", &path, body.as_bytes())
            .header("content-type", "text/xml")
            .body(body);

        let response =
            super::send_direct(request)
                .await
                .map_err(|e| PurgeOutcome::TransportFailed {
                    reason: e.to_string(),
                })?;
        let status = response.status();
        let text = super::bounded_response_text(response)
            .await
            .map_err(|reason| PurgeOutcome::TransportFailed { reason })?;
        if !status.is_success() {
            return Err(PurgeOutcome::Rejected(Rejection::RefusedByProvider {
                reason: format!(
                    "CreateInvalidation answered {}: {}",
                    status.as_u16(),
                    super::response_excerpt(&text)
                ),
            }));
        }
        parse_invalidation_id(&text)
            .map(str::to_owned)
            .ok_or_else(|| PurgeOutcome::TransportFailed {
                reason: "CloudFront accepted the invalidation but its response carried no <Id>"
                    .to_string(),
            })
    }

    /// `GET GetInvalidation`, returning the `<Status>` element.
    async fn get_invalidation_status(
        &self,
        distribution_id: &str,
        invalidation_id: &str,
    ) -> Result<String, String> {
        let path =
            format!("/2020-05-31/distribution/{distribution_id}/invalidation/{invalidation_id}");
        let url = format!("https://{CLOUDFRONT_HOST}{path}");
        let response = super::send_direct(self.signed(self.client.get(&url), "GET", &path, b""))
            .await
            .map_err(|e| e.to_string())?;
        let status = response.status();
        let text = super::bounded_response_text(response).await?;
        if !status.is_success() {
            return Err(format!(
                "GetInvalidation answered {}: {}",
                status.as_u16(),
                super::response_excerpt(&text)
            ));
        }
        parse_status(&text)
            .map(str::to_owned)
            .ok_or_else(|| "GetInvalidation response carried no <Status>".to_string())
    }

    /// Sign one request and return the headers it must carry.
    ///
    /// SigV4 is implemented in `sigv4` rather than taken from an
    /// SDK; that module's docs explain the trade and, more importantly,
    /// the two narrowing assumptions it makes about paths and query
    /// strings. Both hold for every request this adapter issues.
    ///
    /// The timestamp is passed in rather than read from the clock here so
    /// that signing stays a pure function of its inputs — which is what
    /// lets it be tested at all.
    fn signed_headers(
        &self,
        method: &str,
        path: &str,
        payload: &[u8],
        amz_date: &str,
    ) -> Vec<(&'static str, String)> {
        super::sigv4::sign(&super::sigv4::SigningInput {
            method,
            host: CLOUDFRONT_HOST,
            path,
            payload,
            access_key_id: &self.access_key_id,
            secret_access_key: &self.secret_access_key,
            region: &self.region,
            service: "cloudfront",
            amz_date,
        })
    }

    /// Apply signed headers to a request builder.
    fn signed(
        &self,
        builder: reqwest::RequestBuilder,
        method: &str,
        path: &str,
        payload: &[u8],
    ) -> reqwest::RequestBuilder {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
        let stamp = super::sigv4::amz_date(now);
        let mut builder = builder;
        for (name, value) in self.signed_headers(method, path, payload, &stamp) {
            builder = builder.header(name, value);
        }
        builder
    }
}

fn caller_reference(_origin: &str, _groups: &[Group]) -> String {
    // Keep attempt identities bounded and independent of clock rollback, PID
    // reuse, or selector size. A retry must not reuse an older invalidation.
    format!("radis-vendor:{}", uuid::Uuid::new_v4())
}

impl VendorAdapter for CloudFrontAdapter {
    fn name(&self) -> &'static str {
        "cloudfront"
    }

    fn verified_against_real_account(&self) -> bool {
        Self::VERIFIED_AGAINST_REAL_ACCOUNT
    }

    fn purge<'a>(&'a self, request: PurgeRequest<'a>) -> PurgeFuture<'a> {
        Box::pin(async move {
            let paths = match build_paths(request.groups, request.origin, self.project_group_keys) {
                Ok(paths) => paths,
                Err(reason) => return PurgeOutcome::Rejected(Rejection::RefusedLocally { reason }),
            };
            let detail = purge_detail(request.groups, &paths, self.project_group_keys);
            let shape = InvalidationRequestShape {
                distribution_id: self.distribution_id.clone(),
                caller_reference: caller_reference(request.origin, request.groups),
                paths,
            };
            match self.create_invalidation(&shape).await {
                Ok(id) => PurgeOutcome::Accepted {
                    detail: Some(detail),
                    provider_reference: Some(id),
                },
                Err(outcome) => outcome,
            }
        })
    }
}

/// Build `PurgeOutcome::Accepted`'s `detail` text. When `project` is set,
/// this includes the group-to-key mapping for every group in the batch —
/// see this module's "Provider-key projection" docs for why: the
/// projection is one-way, so this is the only place an operator can
/// recover which RADIS group a given `#r1…` path in the AWS console came
/// from.
fn purge_detail(groups: &[Group], paths: &[String], project: bool) -> String {
    if !project {
        return format!("{} tag(s) submitted", paths.len());
    }
    let mapping: Vec<String> = groups
        .iter()
        .zip(paths)
        .map(|(group, path)| format!("{} -> {}", group.as_str(), path.trim_start_matches('#')))
        .collect();
    format!(
        "{} tag(s) submitted via ProviderKey::v1 projection ({})",
        paths.len(),
        mapping.join(", ")
    )
}

impl ConfirmingVendorAdapter for CloudFrontAdapter {
    fn purge_confirming<'a>(
        &'a self,
        request: PurgeRequest<'a>,
        await_completed: Duration,
    ) -> ConfirmedPurgeFuture<'a> {
        Box::pin(async move {
            let paths = match build_paths(request.groups, request.origin, self.project_group_keys) {
                Ok(paths) => paths,
                Err(reason) => {
                    return ConfirmedPurgeOutcome::Rejected(Rejection::RefusedLocally { reason });
                }
            };
            let shape = InvalidationRequestShape {
                distribution_id: self.distribution_id.clone(),
                caller_reference: caller_reference(request.origin, request.groups),
                paths,
            };
            let id = match self.create_invalidation(&shape).await {
                Ok(id) => id,
                Err(outcome) => {
                    return match outcome {
                        PurgeOutcome::Rejected(r) => ConfirmedPurgeOutcome::Rejected(r),
                        PurgeOutcome::TransportFailed { reason } => {
                            ConfirmedPurgeOutcome::TransportFailed { reason }
                        }
                        // create_invalidation only ever returns the two
                        // failure shapes above; an acceptance is Ok(id).
                        other => ConfirmedPurgeOutcome::TransportFailed {
                            reason: format!("unexpected create-invalidation outcome: {other:?}"),
                        },
                    };
                }
            };

            // The only place in this workspace where `Confirmed` can be
            // produced, and it is produced only from an observed
            // `Completed`. A timeout is `Accepted`, never `Confirmed`:
            // "we stopped waiting" and "it finished" are different facts,
            // and a receipt that conflated them would be worthless.
            match poll_until_completed(
                || async {
                    self.get_invalidation_status(&shape.distribution_id, &id)
                        .await
                },
                await_completed,
                Duration::from_secs(2),
            )
            .await
            {
                PollOutcome::Completed => ConfirmedPurgeOutcome::Confirmed {
                    provider_reference: Some(id),
                },
                PollOutcome::TimedOut => ConfirmedPurgeOutcome::Accepted {
                    detail: Some(format!(
                        "submitted, still InProgress when the {}s completion-poll bound elapsed",
                        await_completed.as_secs()
                    )),
                    provider_reference: Some(id),
                },
                PollOutcome::Error(reason) => ConfirmedPurgeOutcome::Accepted {
                    detail: Some(format!(
                        "submitted; completion polling failed: {}",
                        super::response_excerpt(&reason)
                    )),
                    provider_reference: Some(id),
                },
            }
        })
    }
}

#[cfg(test)]
mod tests {

    /// Regression: Debug must never print AWS credentials.
    #[test]
    fn debug_never_prints_aws_credentials() {
        let adapter = CloudFrontAdapter {
            client: reqwest::Client::new(),
            distribution_id: "DIST1".to_string(),
            access_key_id: "synthetic-secret-sentinel-XYZ-key-id".to_string(),
            secret_access_key: "synthetic-secret-sentinel-XYZ-secret".to_string(),
            region: "us-east-1".to_string(),
            project_group_keys: false,
        };
        let rendered = format!("{adapter:?}");
        assert!(rendered.contains("DIST1"), "{rendered}");
        assert!(
            !rendered.contains("synthetic-secret-sentinel-XYZ"),
            "{rendered}"
        );
    }

    /// Regression: CloudFront treats a reused CallerReference
    /// with identical Paths as a resubmission and returns the EARLIER
    /// invalidation (CreateInvalidation API reference, CallerReference).
    #[test]
    fn two_distinct_invalidations_of_the_same_groups_are_distinct_requests() {
        let groups = [Group::new("article:42").unwrap()];
        let shape = |reference: String| InvalidationRequestShape {
            distribution_id: "DIST1".to_string(),
            caller_reference: reference,
            paths: build_paths(&groups, "https://shop.example", false).unwrap(),
        };
        let monday = shape(caller_reference("https://shop.example", &groups));
        let tuesday = shape(caller_reference("https://shop.example", &groups));
        // Positive control: same Paths, well-formed body.
        assert_eq!(monday.paths, tuesday.paths);
        for value in [&monday.caller_reference, &tuesday.caller_reference] {
            let id = value.strip_prefix("radis-vendor:").unwrap();
            uuid::Uuid::parse_str(id).unwrap();
        }
        assert!(monday.xml_body().contains("<Path>#article:42</Path>"));
        assert_ne!(
            monday.xml_body(),
            tuesday.xml_body(),
            "second event would be deduplicated by CloudFront into the first (CallerReference {:?})",
            monday.caller_reference
        );
    }
    use super::*;

    fn group(name: &str) -> Group {
        Group::new(name).unwrap()
    }

    // ---- build_paths: CloudFront's own documented constraints ----------

    const ORIGIN: &str = "https://shop.example";

    #[test]
    fn an_ordinary_group_becomes_a_hash_prefixed_path() {
        let groups = [group("article:42")];
        assert_eq!(
            build_paths(&groups, ORIGIN, false).unwrap(),
            vec!["#article:42"]
        );
    }

    #[test]
    fn a_comma_bearing_name_is_refused() {
        let groups = [group("a,b")];
        assert!(
            build_paths(&groups, ORIGIN, false)
                .unwrap_err()
                .contains("a,b")
        );
    }

    #[test]
    fn a_space_bearing_name_is_refused() {
        let groups = [group("a b")];
        assert!(
            build_paths(&groups, ORIGIN, false)
                .unwrap_err()
                .contains("a b")
        );
    }

    #[test]
    fn over_local_limit_is_refused_as_a_whole_batch_not_truncated() {
        let groups: Vec<Group> = (0..101).map(|i| group(&format!("g{i}"))).collect();
        let err = build_paths(&groups, ORIGIN, false).unwrap_err();
        assert!(err.contains("101"), "{err}");
        assert!(err.contains("100"), "{err}");
    }

    #[test]
    fn exactly_the_local_batch_limit_is_accepted() {
        let groups: Vec<Group> = (0..MAX_TAGS_PER_BATCH)
            .map(|i| group(&format!("g{i}")))
            .collect();
        for project in [false, true] {
            assert_eq!(
                build_paths(&groups, ORIGIN, project).unwrap().len(),
                MAX_TAGS_PER_BATCH
            );
        }
    }

    // ---- build_paths with projection: the law project_group_keys exists
    // ---- to enforce ------------------------------------------------------

    #[test]
    fn projection_turns_an_otherwise_refused_space_bearing_group_into_a_valid_path() {
        let groups = [group("a b")];
        let paths = build_paths(&groups, ORIGIN, true).expect("projection is always representable");
        assert_eq!(paths.len(), 1);
        assert!(paths[0].starts_with("#r1"), "{}", paths[0]);
        assert_eq!(paths[0].len(), 1 + 66, "'#' plus the fixed 66-char key");
    }

    #[test]
    fn projection_still_enforces_the_local_batch_cap() {
        // Projection does not bypass the adapter's request-size bound.
        let groups: Vec<Group> = (0..101).map(|i| group(&format!("g{i}"))).collect();
        let err = build_paths(&groups, ORIGIN, true).unwrap_err();
        assert!(err.contains("101") && err.contains("100"), "{err}");
    }

    #[test]
    fn projected_case_differing_groups_produce_different_paths() {
        let upper = build_paths(&[group("Product:42")], ORIGIN, true).unwrap();
        let lower = build_paths(&[group("product:42")], ORIGIN, true).unwrap();
        assert_ne!(upper, lower);
    }

    // ---- xml_body: escaping and shape -----------------------------------

    #[test]
    fn xml_body_escapes_reserved_characters_in_the_caller_reference() {
        let shape = InvalidationRequestShape {
            distribution_id: "DIST1".to_string(),
            caller_reference: "a&b<c>d\"e".to_string(),
            paths: vec!["#tag".to_string()],
        };
        let xml = shape.xml_body();
        assert!(xml.contains("a&amp;b&lt;c&gt;d&quot;e"), "{xml}");
        assert!(xml.contains("<Quantity>1</Quantity>"), "{xml}");
        assert!(xml.contains("<Path>#tag</Path>"), "{xml}");
    }

    #[test]
    fn request_path_names_the_distribution() {
        let shape = InvalidationRequestShape {
            distribution_id: "DIST1".to_string(),
            caller_reference: "ref".to_string(),
            paths: vec![],
        };
        assert_eq!(
            shape.request_path(),
            "/2020-05-31/distribution/DIST1/invalidation"
        );
        assert_eq!(
            shape.status_request_path("IABC"),
            "/2020-05-31/distribution/DIST1/invalidation/IABC"
        );
    }

    // ---- parse_status / parse_invalidation_id --------------------------

    #[test]
    fn parse_status_extracts_the_status_element() {
        let xml = "<Invalidation><Id>IABC</Id><Status>InProgress</Status></Invalidation>";
        assert_eq!(parse_status(xml), Some("InProgress"));
        assert_eq!(parse_invalidation_id(xml), Some("IABC"));
    }

    #[test]
    fn parse_status_is_none_without_a_status_element() {
        assert_eq!(parse_status("<Invalidation></Invalidation>"), None);
    }

    // ---- poll_until_completed: the law CloudFront alone can meet -------

    #[tokio::test(start_paused = true)]
    async fn polling_stops_the_instant_completed_is_observed() {
        let mut calls = 0;
        let outcome = poll_until_completed(
            || {
                calls += 1;
                let call = calls;
                async move {
                    if call < 3 {
                        Ok("InProgress".to_string())
                    } else {
                        Ok("Completed".to_string())
                    }
                }
            },
            Duration::from_secs(60),
            Duration::from_millis(1),
        )
        .await;
        assert_eq!(outcome, PollOutcome::Completed);
        assert_eq!(calls, 3);
    }

    #[tokio::test(start_paused = true)]
    async fn polling_times_out_rather_than_ever_inferring_completion_from_elapsed_time() {
        let outcome = poll_until_completed(
            || async { Ok("InProgress".to_string()) },
            Duration::from_millis(50),
            Duration::from_millis(10),
        )
        .await;
        assert_eq!(outcome, PollOutcome::TimedOut);
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_poll_attempt_surfaces_as_an_error_not_a_silent_retry_forever() {
        let outcome = poll_until_completed(
            || async { Err("GetInvalidation: 403".to_string()) },
            Duration::from_secs(60),
            Duration::from_millis(1),
        )
        .await;
        assert_eq!(
            outcome,
            PollOutcome::Error("GetInvalidation: 403".to_string())
        );
    }

    // ---- the seam itself: clearly marked, reached only past validation -

    #[tokio::test(start_paused = true)]
    async fn polling_deadline_bounds_pending_and_late_status_calls() {
        let bound = Duration::from_millis(10);
        let start = tokio::time::Instant::now();
        let pending = poll_until_completed(
            std::future::pending::<Result<String, String>>,
            bound,
            Duration::ZERO,
        )
        .await;
        assert_eq!(pending, PollOutcome::TimedOut);
        assert_eq!(start.elapsed(), bound);
        let start = tokio::time::Instant::now();
        let late = poll_until_completed(
            || async {
                tokio::time::sleep(Duration::from_millis(100)).await;
                Ok("Completed".to_string())
            },
            bound,
            Duration::ZERO,
        )
        .await;
        assert_eq!(late, PollOutcome::TimedOut);
        assert_eq!(start.elapsed(), bound);
        let zero = poll_until_completed(
            || async { panic!("expired bound must not dispatch") },
            Duration::ZERO,
            Duration::ZERO,
        )
        .await;
        assert_eq!(zero, PollOutcome::TimedOut);
    }

    #[test]
    fn invalid_input_is_rejected_before_the_signing_seam_is_ever_reached() {
        // No `sign` call happens here; `build_paths` alone rejects it.
        // This is the whole point of validating before signing.
        let groups = [group("a,b")];
        assert!(build_paths(&groups, ORIGIN, false).is_err());
    }

    #[test]
    fn signing_produces_the_three_headers_a_signed_request_must_carry() {
        // The seam that used to panic here is implemented. What replaces
        // the panic test is the property that matters at this boundary:
        // signing is a pure function of its inputs, so the same request at
        // the same instant signs identically, and a different instant does
        // not. `super::sigv4`'s own tests cover the algorithm; this one
        // covers that the adapter feeds it the right things.
        let adapter = CloudFrontAdapter {
            client: reqwest::Client::new(),
            distribution_id: "DIST1".to_string(),
            access_key_id: "AKIDEXAMPLE".to_string(),
            secret_access_key: "secret".to_string(),
            region: "us-east-1".to_string(),
            project_group_keys: false,
        };
        let path = "/2020-05-31/distribution/DIST1/invalidation";

        let a = adapter.signed_headers("POST", path, b"<x/>", "20260825T093007Z");
        let b = adapter.signed_headers("POST", path, b"<x/>", "20260825T093007Z");
        assert_eq!(a, b, "signing must be deterministic for one instant");

        let names: Vec<&str> = a.iter().map(|(n, _)| *n).collect();
        assert_eq!(
            names,
            ["x-amz-date", "x-amz-content-sha256", "authorization"]
        );

        let later = adapter.signed_headers("POST", path, b"<x/>", "20260825T093008Z");
        assert_ne!(a, later, "a different second must change the signature");

        let auth = &a[2].1;
        assert!(
            auth.contains("/20260825/us-east-1/cloudfront/aws4_request"),
            "{auth}"
        );
    }

    #[test]
    fn completion_await_is_none_when_unconfigured_and_some_when_positive() {
        let mut config = CloudFrontConfig {
            distribution_id: "DIST1".to_string(),
            access_key_id_env: "X".to_string(),
            secret_access_key_env: "Y".to_string(),
            region: default_region(),
            completion_await_secs: 0,
            project_group_keys: false,
        };
        assert_eq!(CloudFrontAdapter::completion_await(&config), None);
        config.completion_await_secs = 30;
        assert_eq!(
            CloudFrontAdapter::completion_await(&config),
            Some(Duration::from_secs(30))
        );
    }

    // ---- purge_detail: the operator's map-back path for a projected ----
    // ---- batch -----------------------------------------------------------

    #[test]
    fn purge_detail_without_projection_names_only_the_count() {
        let groups = [group("article:42")];
        let paths = vec!["#article:42".to_string()];
        let detail = purge_detail(&groups, &paths, false);
        assert_eq!(detail, "1 tag(s) submitted");
    }

    #[test]
    fn purge_detail_with_projection_names_the_group_to_key_mapping() {
        let groups = [group("article:42")];
        let paths = build_paths(&groups, ORIGIN, true).unwrap();
        let detail = purge_detail(&groups, &paths, true);
        assert!(detail.contains("article:42 -> r1"), "{detail}");
    }
    #[test]
    fn fifty_one_tags_across_objects_are_not_subject_to_the_per_object_limit() {
        let groups: Vec<_> = (0..51)
            .map(|i| Group::new(format!("product-{i}")).unwrap())
            .collect();
        for g in &groups {
            assert!(build_paths(std::slice::from_ref(g), "https://shop.example", false).is_ok());
        }
        let result = build_paths(&groups, "https://shop.example", false);
        println!("bulk={result:?}");
        assert!(build_paths(&[Group::new("a b").unwrap()], "https://shop.example", false).is_err());
        assert!(result.is_ok());
    }
}
