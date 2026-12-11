//! Experimental Myra App cache clearing using its documented bearer tokens.
//! Every group maps explicitly to nonrecursive literal resource paths for one
//! HTTPS origin. No implicit group-to-URL conversion or broad purge fallback.
use super::scoped;
use radis_core::Group;
use radis_vendor_core::{PurgeFuture, PurgeRequest, VendorAdapter};
use reqwest::{
    Client, Method, StatusCode,
    header::{HeaderMap, HeaderValue},
};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use tokio::sync::Semaphore;

/// Configuration for one Myra domain and HTTPS origin.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MyraConfig {
    /// Positive Myra domain ID.
    pub domain_id: u64,
    /// Environment variable holding a bearer API token with cache-clear access.
    pub api_token_env: String,
    /// Public HTTPS origin; nondefault ports are not supported by this mapping.
    /// An explicit `:443` normalizes to the default HTTPS origin.
    pub origin: String,
    /// Complete mapping of each supported group to all affected literal paths.
    /// Unmapped groups fail before dispatch; queries/patterns are unsupported.
    pub resources: BTreeMap<String, Vec<String>>,
}

/// Myra cache-clear adapter. Use `adapters::build_http_client` for supplied
/// clients so credentials cannot follow redirects. No live account verified.
#[derive(Debug)]
pub struct MyraAdapter {
    client: Client,
    origin: String,
    fqdn: String,
    url: String,
    headers: HeaderMap,
    resources: BTreeMap<String, Vec<String>>,
    slots: Semaphore,
}
impl MyraAdapter {
    /// This implementation has not been exercised against a real Myra account.
    pub const VERIFIED_AGAINST_REAL_ACCOUNT: bool = false;
    /// Validate the complete resource mapping and resolve bearer credentials.
    /// # Errors
    /// Rejects invalid origin/ID, empty credentials/maps or ambiguous resource
    /// selectors. A path is literal ASCII, begins with `/`, and names a file.
    pub fn new(config: &MyraConfig, client: Client) -> Result<Self, String> {
        Self::with_token(config, client, &scoped::secret(&config.api_token_env)?)
    }
    fn with_token(config: &MyraConfig, client: Client, token: &str) -> Result<Self, String> {
        let origin = scoped::origin(&config.origin)?;
        let url = reqwest::Url::parse(&origin).map_err(|_| "invalid Myra origin".to_string())?;
        if url.scheme() != "https"
            || url.port().is_some()
            || config.domain_id == 0
            || config.domain_id > i64::MAX as u64
        {
            return Err(
                "Myra requires a positive int64 domain ID and a default-port HTTPS origin".into(),
            );
        }
        let fqdn = url
            .domain()
            .ok_or_else(|| "Myra requires a DNS hostname".to_string())?
            .to_owned();
        if config.resources.is_empty() {
            return Err("Myra resource map is empty".into());
        }
        for (group, paths) in &config.resources {
            Group::new(group).map_err(|_| "invalid mapped group".to_string())?;
            if paths.is_empty() || paths.len() > scoped::MAX_SELECTORS {
                return Err("Myra group requires 1..=32 paths".into());
            }
            for path in paths {
                validate_resource(path)?;
            }
        }
        if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("invalid Myra credential".into());
        }
        let mut key = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| "invalid Myra credential".to_string())?;
        key.set_sensitive(true);
        let mut headers = HeaderMap::new();
        headers.insert("authorization", key);
        Ok(Self {
            client,
            origin,
            fqdn,
            url: format!(
                "https://apiv2.myracloud.com/domain/{}/cache-clear",
                config.domain_id
            ),
            headers,
            resources: config.resources.clone(),
            slots: Semaphore::new(1),
        })
    }
}
fn validate_resource(path: &str) -> Result<(), String> {
    if !path.starts_with('/')
        || path.ends_with('/')
        || path.len() > 512
        || !path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/-._~".contains(&b))
        || path[1..]
            .split('/')
            .any(|s| s.is_empty() || s == "." || s == "..")
    {
        return Err("Myra requires literal absolute file paths (no wildcard, query, encoding or dot segments)".into());
    }
    Ok(())
}
impl VendorAdapter for MyraAdapter {
    fn name(&self) -> &'static str {
        "myra"
    }
    fn verified_against_real_account(&self) -> bool {
        Self::VERIFIED_AGAINST_REAL_ACCOUNT
    }
    fn purge<'a>(&'a self, request: PurgeRequest<'a>) -> PurgeFuture<'a> {
        Box::pin(async move {
            let requests = (|| {
                let mut paths = BTreeSet::new();
                for group in scoped::groups(request, &self.origin)? {
                    let mapped = self
                        .resources
                        .get(group.as_str())
                        .ok_or_else(|| "unmapped Myra group; no purge sent".to_string())?;
                    paths.extend(mapped.iter().cloned());
                }
                if paths.len() > scoped::MAX_SELECTORS {
                    return Err("Myra batch exceeds 32 distinct paths".into());
                }
                Ok(paths
                    .into_iter()
                    .map(|path| {
                        (
                            path.clone(),
                            serde_json::json!({"fqdn":self.fqdn,"resource":path,"recursive":false}),
                        )
                    })
                    .collect())
            })();
            let requests = match requests {
                Ok(v) => v,
                Err(e) => return scoped::refused(e),
            };
            scoped::Batch {
                client: &self.client,
                slots: &self.slots,
                url: &self.url,
                method: Method::PUT,
                headers: self.headers.clone(),
                requests,
                success: StatusCode::OK,
                myra_envelope: true,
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
    fn config() -> MyraConfig {
        MyraConfig {
            domain_id: 123,
            api_token_env: "UNUSED".into(),
            origin: "https://docs.example".into(),
            resources: BTreeMap::from([(
                "article:42".into(),
                vec!["/article/42".into(), "/articles.html".into()],
            )]),
        }
    }
    fn adapter(stub: &Stub) -> MyraAdapter {
        let mut a = MyraAdapter::with_token(
            &config(),
            crate::adapters::build_http_client(None).unwrap(),
            "fixture-secret",
        )
        .unwrap();
        assert_eq!(a.url, "https://apiv2.myracloud.com/domain/123/cache-clear");
        a.url = stub.url.clone();
        a
    }
    #[tokio::test]
    async fn emits_explicit_nonrecursive_resources_with_bearer_credentials() {
        let stub = Stub::start(
            vec![
                reply(StatusCode::OK, ""),
                reply(StatusCode::OK, "{\"error\":false}"),
            ],
            Duration::ZERO,
        )
        .await;
        let a = adapter(&stub);
        let groups = [Group::new("article:42").unwrap()];
        assert!(!format!("{a:?}").contains("fixture-secret"));
        assert!(!a.verified_against_real_account());
        assert!(matches!(
            a.purge(PurgeRequest {
                origin: "https://docs.example",
                groups: &groups
            })
            .await,
            PurgeOutcome::Accepted { .. }
        ));
        assert_eq!(stub.maximum.load(std::sync::atomic::Ordering::SeqCst), 1);
        let calls = stub.requests.lock().unwrap();
        assert_eq!(calls.len(), 2);
        for (i, path) in ["/article/42", "/articles.html"].iter().enumerate() {
            assert_eq!(calls[i].0, Method::PUT);
            assert_eq!(calls[i].1["authorization"], "Bearer fixture-secret");
            assert_eq!(
                calls[i].2,
                serde_json::json!({"fqdn":"docs.example","resource":path,"recursive":false})
            );
        }
    }
    #[test]
    fn rejects_every_ambiguous_or_broad_resource() {
        for path in [
            "", "/", "/*", "/a?x=1", "/a%2fb", "//a", "/a/../b", "/a/", "/a\\b", "/a[b]", "/a#b",
        ] {
            assert!(validate_resource(path).is_err(), "{path}");
        }
        for path in ["/index.html", "/article/42", "/assets/main-v1.js"] {
            assert!(validate_resource(path).is_ok());
        }
        let mut c = config();
        c.origin = "http://docs.example".into();
        assert!(
            MyraAdapter::with_token(
                &c,
                crate::adapters::build_http_client(None).unwrap(),
                "token"
            )
            .is_err()
        );
        c = config();
        c.resources.clear();
        assert!(
            MyraAdapter::with_token(
                &c,
                crate::adapters::build_http_client(None).unwrap(),
                "token"
            )
            .is_err()
        );
    }
    #[tokio::test]
    async fn unmapped_group_and_wrong_origin_refuse_the_entire_batch() {
        let stub = Stub::start(vec![], Duration::ZERO).await;
        let a = adapter(&stub);
        let groups = [
            Group::new("article:42").unwrap(),
            Group::new("missing").unwrap(),
        ];
        for request in [
            PurgeRequest {
                origin: "https://docs.example",
                groups: &groups,
            },
            PurgeRequest {
                origin: "https://other.example",
                groups: &groups[..1],
            },
        ] {
            assert!(matches!(
                a.purge(request).await,
                PurgeOutcome::Rejected(Rejection::RefusedLocally { .. })
            ));
        }
        assert!(stub.requests.lock().unwrap().is_empty());
    }
    #[tokio::test]
    async fn error_envelope_malformed_success_and_http_errors_are_not_acceptance() {
        for (status, body) in [
            (StatusCode::OK, "{\"error\":true}"),
            (StatusCode::OK, "{\"error\":\"false\"}"),
            (StatusCode::OK, "[]"),
            (StatusCode::OK, "not JSON"),
            (StatusCode::FORBIDDEN, "fixture-secret"),
            (StatusCode::NO_CONTENT, ""),
        ] {
            let stub = Stub::start(vec![reply(status, body)], Duration::ZERO).await;
            let a = adapter(&stub);
            let groups = [Group::new("article:42").unwrap()];
            let result = a
                .purge(PurgeRequest {
                    origin: "https://docs.example",
                    groups: &groups,
                })
                .await;
            assert!(
                !matches!(result, PurgeOutcome::Accepted { .. }),
                "{status} {body}"
            );
            assert!(!format!("{result:?}").contains("fixture-secret"));
            assert_eq!(stub.requests.lock().unwrap().len(), 1);
        }
    }
    #[tokio::test]
    async fn typed_event_crosses_bridge_and_partial_throttle_remains_a_failure() {
        use crate::adapters::scoped_tests::{bridge, dispatch};
        let mut throttle = HeaderMap::new();
        throttle.insert("retry-after", "12".parse().unwrap());
        let stub = Stub::start(
            vec![
                reply(StatusCode::OK, ""),
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    "fixture-secret".into(),
                    throttle,
                ),
            ],
            Duration::ZERO,
        )
        .await;
        let router = bridge(adapter(&stub));
        let groups = [Group::new("article:42").unwrap()];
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
        let missing = [groups[0].clone(), Group::new("unmapped").unwrap()];
        let (status, headers, body) = dispatch(
            router.clone(),
            "bridge-secret",
            "https://docs.example",
            &missing,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(!headers.contains_key("retry-after"));
        assert!(body.contains("permanently_refused"));
        assert!(stub.requests.lock().unwrap().is_empty());
        let (status, headers, body) =
            dispatch(router, "bridge-secret", "https://DOCS.example:443", &groups).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        // The bridge's retry hint is NOT the provider's 12-second cooldown.
        assert_eq!(headers["retry-after"], "1");
        assert!(!body.contains("fixture-secret"));
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["targets"][0]["status"], "refused_by_provider");
        let detail = body["targets"][0]["detail"].as_str().unwrap();
        assert!(detail.contains("429") && detail.contains("Some(12)"));
        let receipt: serde_json::Value =
            serde_json::from_str(&detail[detail.find('{').unwrap()..]).unwrap();
        assert_eq!(
            receipt["accepted_selectors"],
            serde_json::json!(["/article/42"])
        );
        assert_eq!(receipt["unconfirmed_selector"], "/articles.html");
        assert_eq!(receipt["assurance"], "provider_acceptance_only");
        assert_eq!(stub.requests.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn union_is_prevalidated_deduplicated_and_bounded_before_any_call() {
        let stub = Stub::start(vec![reply(StatusCode::OK, ""); 32], Duration::ZERO).await;
        let mut c = config();
        c.resources = BTreeMap::from([
            (
                "first".into(),
                (0..32).map(|i| format!("/article/{i}")).collect(),
            ),
            (
                "overlap".into(),
                vec!["/article/0".into(), "/article/1".into()],
            ),
            ("excess".into(), vec!["/article/32".into()]),
        ]);
        let mut a = MyraAdapter::with_token(
            &c,
            crate::adapters::build_http_client(None).unwrap(),
            "fixture-secret",
        )
        .unwrap();
        a.url = stub.url.clone();
        let groups = [Group::new("first").unwrap(), Group::new("excess").unwrap()];
        assert!(matches!(
            a.purge(PurgeRequest {
                origin: "https://docs.example",
                groups: &groups
            })
            .await,
            PurgeOutcome::Rejected(Rejection::RefusedLocally { .. })
        ));
        assert!(stub.requests.lock().unwrap().is_empty());
        let groups = [groups[0].clone(), Group::new("overlap").unwrap()];
        let (status, _, body) = crate::adapters::scoped_tests::dispatch(
            crate::adapters::scoped_tests::bridge(a),
            "bridge-secret",
            "https://docs.example",
            &groups,
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["targets"][0]["status"], "accepted");
        let calls = stub.requests.lock().unwrap();
        assert_eq!(calls.len(), 32);
        for call in calls.iter() {
            assert_eq!(call.2["fqdn"], "docs.example");
            assert_eq!(call.2["recursive"], false);
            assert!(!call.2["resource"].as_str().unwrap().contains('*'));
            assert!(call.2.get("bulk").is_none());
            assert_eq!(call.1["authorization"], "Bearer fixture-secret");
        }
    }

    #[tokio::test]
    async fn redirect_cannot_forward_bearer_token_or_become_acceptance() {
        let other = Stub::start(vec![], Duration::ZERO).await;
        let mut headers = HeaderMap::new();
        headers.insert("location", other.url.parse().unwrap());
        let stub = Stub::start(
            vec![(StatusCode::TEMPORARY_REDIRECT, String::new(), headers)],
            Duration::ZERO,
        )
        .await;
        let groups = [Group::new("article:42").unwrap()];
        assert!(matches!(
            adapter(&stub)
                .purge(PurgeRequest {
                    origin: "https://docs.example",
                    groups: &groups
                })
                .await,
            PurgeOutcome::Rejected(Rejection::RefusedByProvider { .. })
        ));
        assert_eq!(stub.requests.lock().unwrap().len(), 1);
        assert!(other.requests.lock().unwrap().is_empty());
    }
}
