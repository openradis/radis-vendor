//! Cloudflare tag purge adapter. All names are validated before one API call.
//!
//! Each literal tag is checked using the shared SDK compatibility rules.
//! The 16 KB response-header limit describes a single cached object's tag
//! declaration; an invalidation can name tags spread across many objects.
//! It therefore does not impose that aggregate header limit on this batch.
//! The purge API permits up to 100 tag operations per request. Larger events
//! are refused locally for the caller to partition; there are no hidden retries
//! or partial sends. Account rate limits may still cause provider rejection.
//!
//! With `project_group_keys`, origin-scoped ProviderKey::v1 values replace
//! literal names on the wire. The origin must declare those same keys. This
//! does not change declaration limits, purge quotas, or acceptance semantics.
//! Success is acceptance only; no real-account verification is claimed.

use radis_core::Group;
use radis_http::Compatibility;
use radis_vendor_core::{
    ProviderKey, PurgeFuture, PurgeOutcome, PurgeRequest, Rejection, VendorAdapter,
};
use serde::{Deserialize, Serialize};

/// `[adapter.cloudflare]` settings.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CloudflareConfig {
    /// The Cloudflare zone ID to purge within.
    pub zone_id: String,
    /// Name of the environment variable holding a Cloudflare API token
    /// authorized to purge this zone's cache.
    pub api_token_env: String,
    /// See this module's "Provider-key projection" docs. Default `false`
    /// — see `config`'s module docs for why projection is opt-in.
    #[serde(default)]
    pub project_group_keys: bool,
}

/// The Cloudflare `purge_cache` adapter.
pub struct CloudflareAdapter {
    client: reqwest::Client,
    zone_id: String,
    api_token: String,
    project_group_keys: bool,
}

impl std::fmt::Debug for CloudflareAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CloudflareAdapter")
            .field("zone_id", &self.zone_id)
            .field("api_token", &"[REDACTED]")
            .field("project_group_keys", &self.project_group_keys)
            .finish_non_exhaustive()
    }
}

impl CloudflareAdapter {
    /// Per `docs/PROVIDER-TRUTH.md`'s verification table: not yet verified
    /// against a real Cloudflare account.
    pub const VERIFIED_AGAINST_REAL_ACCOUNT: bool = false;

    /// Build a `CloudflareAdapter`, resolving `api_token_env` against the
    /// process environment immediately.
    ///
    /// # Errors
    ///
    /// A message naming `api_token_env` if it is unset.
    pub fn new(config: &CloudflareConfig, client: reqwest::Client) -> Result<Self, String> {
        let api_token = std::env::var(&config.api_token_env).map_err(|_| {
            format!(
                "[adapter.cloudflare] api_token_env names {:?}, which is unset in this \
                 process's environment",
                config.api_token_env
            )
        })?;
        Ok(Self {
            client,
            zone_id: config.zone_id.clone(),
            api_token,
            project_group_keys: config.project_group_keys,
        })
    }

    fn purge_url(&self) -> String {
        format!(
            "https://api.cloudflare.com/client/v4/zones/{}/purge_cache",
            self.zone_id
        )
    }
}

#[derive(Serialize)]
struct PurgeCacheBody<'a> {
    tags: Vec<&'a str>,
}

impl VendorAdapter for CloudflareAdapter {
    fn name(&self) -> &'static str {
        "cloudflare"
    }

    fn verified_against_real_account(&self) -> bool {
        Self::VERIFIED_AGAINST_REAL_ACCOUNT
    }

    fn purge<'a>(&'a self, request: PurgeRequest<'a>) -> PurgeFuture<'a> {
        Box::pin(async move {
            let tags = match build_tags(request.groups, request.origin, self.project_group_keys) {
                Ok(tags) => tags,
                Err(reason) => return PurgeOutcome::Rejected(Rejection::RefusedLocally { reason }),
            };
            let detail = purge_detail(request.groups, &tags, self.project_group_keys);
            let tag_refs: Vec<&str> = tags.iter().map(String::as_str).collect();
            let outbound = self
                .client
                .post(self.purge_url())
                .bearer_auth(&self.api_token)
                .json(&PurgeCacheBody { tags: tag_refs });
            let response = super::send_direct(outbound).await;
            match response {
                Ok(response) if response.status().is_success() => {
                    match super::bounded_response_text(response).await {
                        Ok(body) => acceptance(&body, detail),
                        Err(reason) => PurgeOutcome::TransportFailed { reason },
                    }
                }
                Ok(response) => {
                    let status = response.status();
                    let body = super::bounded_response_text(response)
                        .await
                        .unwrap_or_else(|e| format!("<unreadable provider response: {e}>"));
                    PurgeOutcome::Rejected(Rejection::RefusedByProvider {
                        reason: format!(
                            "Cloudflare answered {status}: {}",
                            super::response_excerpt(&body)
                        ),
                    })
                }
                Err(e) => PurgeOutcome::TransportFailed {
                    reason: e.to_string(),
                },
            }
        })
    }
}

// HTTP success alone does not establish application-level acceptance.
fn acceptance(body: &str, detail: String) -> PurgeOutcome {
    #[derive(Deserialize)]
    struct Envelope {
        success: bool,
        result: Option<Receipt>,
    }
    #[derive(Deserialize)]
    struct Receipt {
        id: Option<String>,
    }
    match serde_json::from_str::<Envelope>(body) {
        Ok(Envelope {
            success: true,
            result,
        }) => PurgeOutcome::Accepted {
            detail: Some(detail),
            provider_reference: result.and_then(|r| r.id),
        },
        Ok(_) => PurgeOutcome::Rejected(Rejection::RefusedByProvider {
            reason: "Cloudflare purge response declares success=false".into(),
        }),
        Err(_) => PurgeOutcome::TransportFailed {
            reason: "Cloudflare returned an unrecognizable purge receipt; acceptance is unknown"
                .into(),
        },
    }
}

/// Translate `groups` into Cloudflare cache-tag strings, or refuse the
/// whole batch when `project` is `false` and the batch is not fully
/// representable as literal Cloudflare tags — see this module's own docs
/// for why a whole-batch refusal, not a per-name skip.
///
/// `project` selects between the two paths this module's "Provider-key
/// projection" docs describe: `false` sends every `group.as_str()`
/// literally, gated by [`Compatibility::CloudflareCacheTag`]; `true` sends
/// [`ProviderKey::v1`]`(origin, group)` for every group instead, which is
/// always representable, so `Compatibility::CloudflareCacheTag` is never
/// consulted on that path.
///
/// # Errors
///
/// Empty or over-100-tag requests are refused in both modes. When projection
/// is disabled, any name failing [`Compatibility::CloudflareCacheTag`] is also
/// refused before dispatch.
pub fn build_tags(groups: &[Group], origin: &str, project: bool) -> Result<Vec<String>, String> {
    // https://developers.cloudflare.com/cache/how-to/purge-cache/
    // This is an API operation limit, independent of one object's tag header.
    if groups.is_empty() || groups.len() > 100 {
        return Err("Cloudflare purge requires 1..=100 tags per request; split larger events before dispatch".into());
    }
    if project {
        return Ok(groups
            .iter()
            .map(|group| ProviderKey::v1(origin, group).as_str().to_string())
            .collect());
    }
    if groups.iter().any(|group| {
        !Compatibility::CloudflareCacheTag
            .check(std::slice::from_ref(group))
            .is_fully_compatible()
    }) {
        return Err(
            "group list is not fully representable as Cloudflare cache tags (a comma, a space, \
             an entry over the per-tag length limit, or an uppercase letter that would collide \
             case-insensitively with another group elsewhere — see delivery-profile §3.3.5 \
             rules 3/3a); refusing to purge a partial, silently-incomplete set instead, or set \
             project_group_keys = true to send a projected key that can never collide"
                .to_string(),
        );
    }
    Ok(groups
        .iter()
        .map(|group| group.as_str().to_string())
        .collect())
}

/// Build `PurgeOutcome::Accepted`'s `detail` text: always notes that
/// Cloudflare's API acknowledges receipt only, and — when `project` is set
/// — also names the group-to-key mapping for this batch, since projection
/// is one-way and this is the only place an operator can recover which
/// RADIS group a given `r1…` tag in Cloudflare's dashboard or audit log
/// came from.
fn purge_detail(groups: &[Group], tags: &[String], project: bool) -> String {
    const RECEIPT_ONLY: &str = "Cloudflare's purge_cache API acknowledges receipt only; it does \
                                 not document a way to observe application";
    if !project {
        return RECEIPT_ONLY.to_string();
    }
    let mapping: Vec<String> = groups
        .iter()
        .zip(tags)
        .map(|(group, tag)| format!("{} -> {tag}", group.as_str()))
        .collect();
    format!(
        "{RECEIPT_ONLY} (tags projected via ProviderKey::v1: {})",
        mapping.join(", ")
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn acceptance_requires_a_recognizable_positive_envelope() {
        use super::*;
        assert!(
            matches!(acceptance(r#"{"success":true,"result":{"id":"receipt-42"}}"#, String::new()),
            PurgeOutcome::Accepted { provider_reference: Some(id), .. } if id == "receipt-42")
        );
        assert!(matches!(
            acceptance(r#"{"success":false}"#, String::new()),
            PurgeOutcome::Rejected(_)
        ));
        for body in [
            "not JSON",
            "{}",
            r#"{"success":"true"}"#,
            r#"{"success":true,"result":{"id":42}}"#,
        ] {
            assert!(
                matches!(
                    acceptance(body, String::new()),
                    PurgeOutcome::TransportFailed { .. }
                ),
                "{body}"
            );
        }
    }

    /// Regression: Debug must never print the API token.
    #[test]
    fn debug_never_prints_the_api_token() {
        let adapter = CloudflareAdapter {
            client: reqwest::Client::new(),
            zone_id: "zone123".to_string(),
            api_token: "synthetic-secret-sentinel-XYZ".to_string(),
            project_group_keys: false,
        };
        let rendered = format!("{adapter:?}");
        assert!(rendered.contains("zone123"), "{rendered}");
        assert!(
            !rendered.contains("synthetic-secret-sentinel-XYZ"),
            "{rendered}"
        );
    }
    use super::*;

    fn group(name: &str) -> Group {
        Group::new(name).unwrap()
    }

    fn adapter() -> CloudflareAdapter {
        CloudflareAdapter {
            client: reqwest::Client::new(),
            zone_id: "zone123".to_string(),
            api_token: "tok".to_string(),
            project_group_keys: false,
        }
    }

    #[test]
    fn purge_url_names_the_configured_zone() {
        assert_eq!(
            adapter().purge_url(),
            "https://api.cloudflare.com/client/v4/zones/zone123/purge_cache"
        );
    }

    // ---- the law this adapter exists to enforce: never send what
    // Cloudflare would mangle -------------------------------------------

    #[tokio::test]
    async fn a_group_name_containing_a_comma_is_refused_locally_without_any_http_call() {
        let adapter = adapter();
        let groups = [group("a,b")];
        let outcome = adapter
            .purge(PurgeRequest {
                groups: &groups,
                origin: "https://shop.example",
            })
            .await;
        assert!(
            matches!(
                outcome,
                PurgeOutcome::Rejected(Rejection::RefusedLocally { .. })
            ),
            "{outcome:?}"
        );
    }

    #[tokio::test]
    async fn a_group_name_containing_a_space_is_refused_locally() {
        let adapter = adapter();
        let groups = [group("a b")];
        let outcome = adapter
            .purge(PurgeRequest {
                groups: &groups,
                origin: "https://shop.example",
            })
            .await;
        assert!(
            matches!(
                outcome,
                PurgeOutcome::Rejected(Rejection::RefusedLocally { .. })
            ),
            "{outcome:?}"
        );
    }

    #[tokio::test]
    async fn an_uppercase_group_name_is_refused_locally_for_the_case_insensitive_namespace_rule() {
        // Delivery-profile §3.3.5 rule 3a: Cloudflare folds case, so an
        // uppercase name could collide with a lowercase one on another
        // response. `Compatibility::check` catches this even though there
        // is no collision *in this one call* — that is the whole point of
        // reusing it rather than a local per-name syntax check.
        let adapter = adapter();
        let groups = [group("Product:42")];
        let outcome = adapter
            .purge(PurgeRequest {
                groups: &groups,
                origin: "https://shop.example",
            })
            .await;
        assert!(
            matches!(
                outcome,
                PurgeOutcome::Rejected(Rejection::RefusedLocally { .. })
            ),
            "{outcome:?}"
        );
    }

    #[tokio::test]
    async fn a_partially_incompatible_batch_refuses_the_whole_batch_not_just_the_bad_name() {
        // The all-or-nothing policy this module's docs explain: even
        // though "ok" alone would be fine, the batch is refused as a
        // whole rather than silently dropping "a,b" and purging only
        // "ok".
        let adapter = adapter();
        let groups = [group("ok"), group("a,b")];
        let outcome = adapter
            .purge(PurgeRequest {
                groups: &groups,
                origin: "https://shop.example",
            })
            .await;
        assert!(
            matches!(
                outcome,
                PurgeOutcome::Rejected(Rejection::RefusedLocally { .. })
            ),
            "{outcome:?}"
        );
    }

    // ---- build_tags with projection: the law project_group_keys exists
    // ---- to enforce, tested without any network call ---------------------

    const ORIGIN: &str = "https://shop.example";

    #[test]
    fn projection_turns_an_otherwise_refused_space_bearing_group_into_a_valid_tag() {
        let groups = [group("a b")];
        let tags = build_tags(&groups, ORIGIN, true).expect("projection is always representable");
        assert_eq!(tags.len(), 1);
        assert!(tags[0].starts_with("r1"), "{}", tags[0]);
        assert_eq!(tags[0].len(), 66);
    }

    #[test]
    fn projection_turns_an_otherwise_refused_case_collision_into_two_distinct_tags() {
        let upper = build_tags(&[group("Product:42")], ORIGIN, true).unwrap();
        let lower = build_tags(&[group("product:42")], ORIGIN, true).unwrap();
        assert_ne!(upper, lower, "RADIS treats these as distinct groups");
    }

    #[test]
    fn without_projection_build_tags_still_refuses_the_same_batches_purge_does() {
        for bad in [[group("a,b")], [group("a b")], [group("Product:42")]] {
            assert!(
                build_tags(&bad, ORIGIN, false).is_err(),
                "{:?} should still be refused when projection is off",
                bad[0].as_str()
            );
        }
    }

    #[test]
    fn purge_detail_without_projection_is_the_plain_receipt_only_note() {
        let groups = [group("article:42")];
        let tags = vec!["article:42".to_string()];
        let detail = purge_detail(&groups, &tags, false);
        assert!(detail.starts_with("Cloudflare's purge_cache API acknowledges receipt only"));
        assert!(!detail.contains("->"));
    }

    #[test]
    fn purge_detail_with_projection_names_the_group_to_tag_mapping() {
        let groups = [group("article:42")];
        let tags = build_tags(&groups, ORIGIN, true).unwrap();
        let detail = purge_detail(&groups, &tags, true);
        assert!(detail.contains("article:42 -> r1"), "{detail}");
    }
    #[test]
    fn seventy_individually_valid_tags_are_not_subject_to_a_response_header_cap() {
        let groups: Vec<_> = (0..70)
            .map(|i| Group::new(format!("{i:03}{}", "a".repeat(253))).unwrap())
            .collect();
        for g in &groups {
            assert!(build_tags(std::slice::from_ref(g), "https://shop.example", false).is_ok());
        }
        let result = build_tags(&groups, "https://shop.example", false);
        println!("bulk={result:?}");
        assert!(build_tags(&[Group::new("a b").unwrap()], "https://shop.example", false).is_err());
        assert!(result.is_ok());
    }
    #[test]
    fn api_request_limit_applies_to_literal_and_projected_tags() {
        let groups: Vec<_> = (0..101)
            .map(|i| Group::new(format!("g{i}")).unwrap())
            .collect();
        for project in [false, true] {
            assert_eq!(
                build_tags(&groups[..100], "https://shop.example", project)
                    .unwrap()
                    .len(),
                100
            );
            assert!(build_tags(&groups, "https://shop.example", project).is_err());
            assert!(build_tags(&[], "https://shop.example", project).is_err());
        }
    }
}
