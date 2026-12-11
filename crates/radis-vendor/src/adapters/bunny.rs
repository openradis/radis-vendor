//! Experimental bunny Pull Zone tag purging. Uses origin-scoped ProviderKey v1
//! tags, exact selectors and provider acceptance only. No live account verified.
//! Origin responses must carry the same tag in `CDN-Tag`; this initial mapping
//! supports exactly one dependency per representation. Perma-Cache must be off.
use super::scoped;
use radis_core::Group;
use radis_vendor_core::{ProviderKey, PurgeFuture, PurgeRequest, VendorAdapter};
use reqwest::{
    Client, Method, StatusCode,
    header::{HeaderMap, HeaderValue},
};
use serde::Deserialize;
use tokio::sync::Semaphore;

/// Settings for a bunny target. No whole-zone purge option exists.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BunnyConfig {
    /// Positive Pull Zone ID.
    pub pull_zone_id: u64,
    /// Environment variable holding an API AccessKey authorized for this zone.
    pub api_token_env: String,
    /// Public application origin to which this target is pinned.
    pub origin: String,
    /// Explicit operator assertion; startup refuses false. Not a live API check.
    pub perma_cache_disabled: bool,
}

/// Construct the exact origin-scoped tag used for both declaration and purge.
///
/// # Errors
/// Rejects invalid origins/groups or a key exceeding bunny's 1024-byte limit.
/// Use one dependency per response; do not select one from a larger group set.
pub fn response_tag(origin: &str, group: &Group) -> Result<String, String> {
    let origin = scoped::origin(origin)?;
    Group::new(group.as_str()).map_err(|_| "invalid group".to_string())?;
    let key = ProviderKey::v1(&origin, group).as_str().to_owned();
    if key.is_empty() || key.len() > 1024 || key.contains('*') {
        return Err("unrepresentable bunny tag".into());
    }
    Ok(key)
}

/// Exact tag adapter. Build supplied clients with `adapters::build_http_client`
/// to disable redirects and bound each exchange. Batch duration is also bounded.
#[derive(Debug)]
pub struct BunnyAdapter {
    client: Client,
    origin: String,
    url: String,
    headers: HeaderMap,
    slots: Semaphore,
}
impl BunnyAdapter {
    /// This implementation has not been exercised against a real bunny account.
    pub const VERIFIED_AGAINST_REAL_ACCOUNT: bool = false;
    /// Resolve credentials and validate settings before dispatch.
    /// # Errors
    /// Rejects missing/invalid credentials, zero/oversized IDs, invalid origin,
    /// or absent confirmation that Perma-Cache is disabled.
    pub fn new(config: &BunnyConfig, client: Client) -> Result<Self, String> {
        Self::with_token(config, client, &scoped::secret(&config.api_token_env)?)
    }
    fn with_token(config: &BunnyConfig, client: Client, token: &str) -> Result<Self, String> {
        if config.pull_zone_id == 0
            || config.pull_zone_id > i64::MAX as u64
            || !config.perma_cache_disabled
        {
            return Err(
                "bunny requires a positive int64 Pull Zone ID and perma_cache_disabled=true".into(),
            );
        }
        let mut key =
            HeaderValue::from_str(token).map_err(|_| "invalid bunny credential".to_string())?;
        if token.is_empty() {
            return Err("empty bunny credential".into());
        }
        key.set_sensitive(true);
        let mut headers = HeaderMap::new();
        headers.insert("accesskey", key);
        Ok(Self {
            client,
            origin: scoped::origin(&config.origin)?,
            url: format!(
                "https://api.bunny.net/pullzone/{}/purgeCache",
                config.pull_zone_id
            ),
            headers,
            slots: Semaphore::new(1),
        })
    }
}
impl VendorAdapter for BunnyAdapter {
    fn name(&self) -> &'static str {
        "bunny"
    }
    fn verified_against_real_account(&self) -> bool {
        Self::VERIFIED_AGAINST_REAL_ACCOUNT
    }
    fn purge<'a>(&'a self, request: PurgeRequest<'a>) -> PurgeFuture<'a> {
        Box::pin(async move {
            let requests = (|| {
                scoped::groups(request, &self.origin)?
                    .into_iter()
                    .map(|g| {
                        let tag = response_tag(&self.origin, g)?;
                        Ok((tag.clone(), serde_json::json!({"CacheTag": tag})))
                    })
                    .collect::<Result<Vec<_>, String>>()
            })();
            let requests = match requests {
                Ok(v) => v,
                Err(e) => return scoped::refused(e),
            };
            scoped::Batch {
                client: &self.client,
                slots: &self.slots,
                url: &self.url,
                method: Method::POST,
                headers: self.headers.clone(),
                requests,
                success: StatusCode::NO_CONTENT,
                myra_envelope: false,
            }
            .dispatch()
            .await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::scoped_tests::{Stub, reply};
    use radis_vendor_core::{PurgeOutcome, Rejection};
    use std::time::Duration;
    fn config() -> BunnyConfig {
        BunnyConfig {
            pull_zone_id: 123,
            api_token_env: "UNUSED".into(),
            origin: "https://docs.example".into(),
            perma_cache_disabled: true,
        }
    }
    fn adapter(stub: &Stub) -> BunnyAdapter {
        let mut a = BunnyAdapter::with_token(
            &config(),
            crate::adapters::build_http_client(None).unwrap(),
            "fixture-secret",
        )
        .unwrap();
        assert_eq!(a.url, "https://api.bunny.net/pullzone/123/purgeCache");
        a.url = stub.url.clone();
        a
    }
    #[tokio::test]
    async fn wire_shape_projection_and_acceptance_are_exact() {
        let stub = Stub::start(vec![reply(StatusCode::NO_CONTENT, "")], Duration::ZERO).await;
        let adapter = adapter(&stub);
        let groups = [Group::new("Article:42").unwrap()];
        assert!(!format!("{adapter:?}").contains("fixture-secret"));
        assert!(!adapter.verified_against_real_account());
        let result = adapter
            .purge(PurgeRequest {
                origin: "https://DOCS.example:443",
                groups: &groups,
            })
            .await;
        assert!(matches!(result, PurgeOutcome::Accepted { .. }));
        let requests = stub.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].0, Method::POST);
        assert_eq!(requests[0].1["accesskey"], "fixture-secret");
        assert_eq!(
            requests[0].2,
            serde_json::json!({"CacheTag":response_tag("https://docs.example",&groups[0]).unwrap()})
        );
        assert_ne!(
            response_tag("https://docs.example", &groups[0]).unwrap(),
            response_tag("https://other.example", &groups[0]).unwrap()
        );
        assert_ne!(
            response_tag("https://docs.example", &groups[0]).unwrap(),
            response_tag("https://docs.example", &Group::new("article:42").unwrap()).unwrap()
        );
    }
    #[tokio::test]
    async fn refuse_scope_empty_batch_and_perma_cache_before_dispatch() {
        let stub = Stub::start(vec![], Duration::ZERO).await;
        let a = adapter(&stub);
        let groups = [Group::new("a").unwrap()];
        for request in [
            PurgeRequest {
                origin: "https://other.example",
                groups: &groups,
            },
            PurgeRequest {
                origin: "https://docs.example",
                groups: &[],
            },
        ] {
            assert!(matches!(
                a.purge(request).await,
                PurgeOutcome::Rejected(Rejection::RefusedLocally { .. })
            ));
        }
        assert!(stub.requests.lock().unwrap().is_empty());
        let mut c = config();
        c.perma_cache_disabled = false;
        assert!(
            BunnyAdapter::with_token(
                &c,
                crate::adapters::build_http_client(None).unwrap(),
                "token"
            )
            .is_err()
        );
        c.perma_cache_disabled = true;
        c.pull_zone_id = 0;
        assert!(
            BunnyAdapter::with_token(
                &c,
                crate::adapters::build_http_client(None).unwrap(),
                "token"
            )
            .is_err()
        );
        assert!(response_tag("https://docs.example/path", &groups[0]).is_err());
    }
    #[tokio::test]
    async fn throttled_partial_batch_stops_and_reports_accepted_prefix_without_retry() {
        let mut headers = HeaderMap::new();
        headers.insert("retry-after", HeaderValue::from_static("12"));
        let stub = Stub::start(
            vec![
                reply(StatusCode::NO_CONTENT, ""),
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    "fixture-secret".into(),
                    headers,
                ),
            ],
            Duration::ZERO,
        )
        .await;
        let a = adapter(&stub);
        let groups = [
            Group::new("a").unwrap(),
            Group::new("b").unwrap(),
            Group::new("c").unwrap(),
        ];
        let result = a
            .purge(PurgeRequest {
                origin: &config().origin,
                groups: &groups,
            })
            .await;
        let PurgeOutcome::Rejected(Rejection::RefusedByProvider { reason }) = result else {
            panic!("expected partial rejection")
        };
        assert!(
            reason.contains("429") && reason.contains("12") && reason.contains("not_attempted\":1")
        );
        assert!(reason.contains(&response_tag(&config().origin, &groups[0]).unwrap()));
        assert!(reason.contains(&response_tag(&config().origin, &groups[1]).unwrap()));
        assert!(!reason.contains("fixture-secret"));
        assert_eq!(stub.requests.lock().unwrap().len(), 2);
    }
    #[tokio::test]
    async fn unexpected_success_and_redirect_cannot_become_acceptance() {
        let other = Stub::start(vec![], Duration::ZERO).await;
        let mut redirect = HeaderMap::new();
        redirect.insert("location", other.url.parse().unwrap());
        for reply in [
            reply(StatusCode::OK, "{}"),
            (StatusCode::TEMPORARY_REDIRECT, String::new(), redirect),
        ] {
            let stub = Stub::start(vec![reply], Duration::ZERO).await;
            let a = adapter(&stub);
            let groups = [Group::new("a").unwrap()];
            assert!(matches!(
                a.purge(PurgeRequest {
                    origin: &config().origin,
                    groups: &groups
                })
                .await,
                PurgeOutcome::Rejected(_)
            ));
        }
        assert!(other.requests.lock().unwrap().is_empty());
    }
    #[tokio::test]
    async fn adapter_serializes_concurrent_batches() {
        let stub = Stub::start(
            vec![
                reply(StatusCode::NO_CONTENT, ""),
                reply(StatusCode::NO_CONTENT, ""),
            ],
            Duration::from_millis(20),
        )
        .await;
        let a = adapter(&stub);
        let groups = [Group::new("a").unwrap()];
        let request = PurgeRequest {
            origin: "https://docs.example",
            groups: &groups,
        };
        let (one, two) = tokio::join!(a.purge(request), a.purge(request));
        assert!(matches!(one, PurgeOutcome::Accepted { .. }));
        assert!(matches!(two, PurgeOutcome::Accepted { .. }));
        assert_eq!(stub.maximum.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
    #[tokio::test]
    async fn typed_event_crosses_authenticated_bridge_and_matches_origin_declaration() {
        use crate::adapters::scoped_tests::{bridge, dispatch};
        let stub = Stub::start(vec![reply(StatusCode::NO_CONTENT, ""); 2], Duration::ZERO).await;
        let a = adapter(&stub);
        let router = bridge(a);
        let groups = [
            Group::new("docs-example-article-42").unwrap(),
            Group::new("docs-example-articles-index").unwrap(),
        ];
        for (token, origin, expected) in [
            ("wrong", "https://docs.example", StatusCode::UNAUTHORIZED),
            (
                "bridge-secret",
                "https://other.example",
                StatusCode::FORBIDDEN,
            ),
        ] {
            let (status, _, _) = dispatch(router.clone(), token, origin, &groups).await;
            assert_eq!(status, expected);
            assert!(stub.requests.lock().unwrap().is_empty());
        }
        let (status, _, body) =
            dispatch(router, "bridge-secret", "https://DOCS.example:443", &groups).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["status"], "accepted");
        assert_eq!(body["targets"][0]["status"], "accepted");
        assert!(body["targets"][0]["provider_reference"].is_null());
        let receipt: serde_json::Value =
            serde_json::from_str(body["targets"][0]["detail"].as_str().unwrap()).unwrap();
        assert_eq!(receipt["assurance"], "provider_acceptance_only");
        assert_eq!(receipt["not_attempted"], 0);
        let calls = stub.requests.lock().unwrap();
        assert_eq!(calls.len(), 2);
        for (i, group) in groups.iter().enumerate() {
            let tag = response_tag("https://DOCS.example:443", group).unwrap();
            assert_eq!(calls[i].2["CacheTag"], tag);
            assert_eq!(receipt["accepted_selectors"][i], tag);
            assert_eq!(calls[i].1["accesskey"], "fixture-secret");
            assert!(!calls[i].1.contains_key("authorization"));
        }
    }

    #[tokio::test]
    async fn exact_batch_boundary_and_duplicate_groups_do_not_widen_a_purge() {
        let stub = Stub::start(vec![reply(StatusCode::NO_CONTENT, ""); 33], Duration::ZERO).await;
        let a = adapter(&stub);
        let groups: Vec<_> = (0..33)
            .map(|i| Group::new(format!("group-{i}")).unwrap())
            .collect();
        assert!(matches!(
            a.purge(PurgeRequest {
                origin: "https://docs.example",
                groups: &groups
            })
            .await,
            PurgeOutcome::Rejected(Rejection::RefusedLocally { .. })
        ));
        assert!(stub.requests.lock().unwrap().is_empty());
        assert!(matches!(
            a.purge(PurgeRequest {
                origin: "https://docs.example",
                groups: &groups[..32]
            })
            .await,
            PurgeOutcome::Accepted { .. }
        ));
        assert_eq!(stub.requests.lock().unwrap().len(), 32);
        let duplicate = [groups[0].clone(), groups[0].clone()];
        assert!(matches!(
            a.purge(PurgeRequest {
                origin: "https://docs.example",
                groups: &duplicate
            })
            .await,
            PurgeOutcome::Accepted { .. }
        ));
        assert_eq!(stub.requests.lock().unwrap().len(), 33);
    }
}
