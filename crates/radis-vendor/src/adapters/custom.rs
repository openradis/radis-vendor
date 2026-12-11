//! The operator-configured HTTP endpoint adapter — the **reference
//! implementation** of `radis_vendor_core::VendorAdapter`, not a special
//! case. It exists so an internal cache, or any CDN this repository does
//! not bundle an adapter for, works with `radis-vendor` without anyone
//! needing a pull request against this repository — the same reason
//! delivery-profile §8.6 says implementing the profile requires no
//! permission.
//!
//! Purges by POSTing a small JSON body naming the groups and origin to an
//! operator-defined URL, with optional bearer auth. There is no vendor
//! tag syntax to respect here (`docs/PROVIDER-TRUTH.md`: "Operator-defined
//! HTTP endpoint... Operator-declared"), so unlike `cloudflare` and
//! `fastly` this adapter never refuses a group name locally — the operator
//! owns both ends of this contract.
//!
//! # `operator_declares_synchronous`: an operator claim, never an
//! observation
//!
//! `radis-vendor` cannot verify that an arbitrary operator endpoint
//! applies purges synchronously — it can only observe whether the HTTP
//! call succeeded. If `operator_declares_synchronous = true`, a successful
//! response is reported as
//! [`PurgeOutcome::AcceptedOperatorClaimedSynchronous`], a variant that
//! exists specifically so this claim can never be confused with
//! [`ConfirmedPurgeOutcome::Confirmed`][cpo] — the type this software
//! reserves for a provider it directly watched complete. `radis-vendor`'s
//! `/vendor/invalidate` response body labels this target's status
//! `"accepted_operator_claimed_synchronous"`, distinct from both
//! `"accepted"` and `"provider_completed"`, so the distinction survives
//! into whatever evidence record a caller builds from the response. This
//! claim no longer opens a second HTTP endpoint on the strength of it — see
//! `crate` root docs, "Why there is no `§5` endpoint here anymore," for
//! why an earlier version of this crate did that and why it stopped.
//!
//! [cpo]: radis_vendor_core::ConfirmedPurgeOutcome::Confirmed

use radis_core::Group;
use radis_vendor_core::{PurgeFuture, PurgeOutcome, PurgeRequest, Rejection, VendorAdapter};
use serde::{Deserialize, Serialize};

/// `[adapter.custom]` settings.
///
/// `deny_unknown_fields`: a stray field here — most importantly, a typo'd
/// attempt to set another adapter's field on this table — is a config-load
/// error naming the field, not a silently ignored no-op.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomConfig {
    /// The operator-defined purge endpoint.
    pub url: String,
    /// Name of the environment variable holding a bearer token to present
    /// with each purge call, if any.
    #[serde(default)]
    pub token_env: Option<String>,
    /// See module docs: an operator's own claim about their endpoint's
    /// behavior, never verified by this software. Defaults to `false`
    /// (the honest default: "accepted", nothing stronger).
    #[serde(default)]
    pub operator_declares_synchronous: bool,
}

impl std::fmt::Debug for CustomConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CustomConfig")
            .field("url", &"[REDACTED endpoint]")
            .field("token_env", &self.token_env)
            .field(
                "operator_declares_synchronous",
                &self.operator_declares_synchronous,
            )
            .finish()
    }
}

/// The reference `VendorAdapter` implementation.
pub struct CustomAdapter {
    client: reqwest::Client,
    url: String,
    token: Option<String>,
    operator_declares_synchronous: bool,
}

impl std::fmt::Debug for CustomAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CustomAdapter")
            .field("url", &"[REDACTED endpoint]")
            .field("token", &self.token.as_ref().map(|_| "[REDACTED]"))
            .field(
                "operator_declares_synchronous",
                &self.operator_declares_synchronous,
            )
            .finish_non_exhaustive()
    }
}

impl CustomAdapter {
    /// The generic endpoint has local protocol tests. Any live observation
    /// belongs to a particular operator endpoint and deployment.
    pub const VERIFIED_AGAINST_REAL_ACCOUNT: bool = false;

    /// Build a `CustomAdapter`, resolving `token_env` against the process
    /// environment immediately so a missing token fails at startup, not
    /// on the first purge attempt.
    ///
    /// # Errors
    ///
    /// A message naming `token_env` if it is configured but unset.
    pub fn new(config: &CustomConfig, client: reqwest::Client) -> Result<Self, String> {
        let token = match &config.token_env {
            Some(name) => Some(std::env::var(name).map_err(|_| {
                format!(
                    "[adapter.custom] token_env names {name:?}, which is unset in this \
                     process's environment"
                )
            })?),
            None => None,
        };
        Ok(Self {
            client,
            url: config.url.clone(),
            token,
            operator_declares_synchronous: config.operator_declares_synchronous,
        })
    }
}

#[derive(Serialize)]
struct PurgeBody<'a> {
    tags: Vec<&'a str>,
    origin: &'a str,
}

impl VendorAdapter for CustomAdapter {
    fn name(&self) -> &'static str {
        "custom"
    }

    fn verified_against_real_account(&self) -> bool {
        Self::VERIFIED_AGAINST_REAL_ACCOUNT
    }

    fn purge<'a>(&'a self, request: PurgeRequest<'a>) -> PurgeFuture<'a> {
        Box::pin(async move {
            let tags: Vec<&str> = request.groups.iter().map(Group::as_str).collect();
            let mut outbound = self.client.post(&self.url).json(&PurgeBody {
                tags,
                origin: request.origin,
            });
            if let Some(token) = &self.token {
                outbound = outbound.bearer_auth(token);
            }
            match super::send_direct(outbound).await {
                Ok(response) if response.status().is_success() => {
                    if self.operator_declares_synchronous {
                        PurgeOutcome::AcceptedOperatorClaimedSynchronous { detail: None }
                    } else {
                        PurgeOutcome::Accepted {
                            detail: None,
                            provider_reference: None,
                        }
                    }
                }
                Ok(response) => {
                    let status = response.status();
                    let body = super::bounded_response_text(response)
                        .await
                        .unwrap_or_else(|e| format!("<unreadable provider response: {e}>"));
                    PurgeOutcome::Rejected(Rejection::RefusedByProvider {
                        reason: format!(
                            "custom endpoint answered {status}: {}",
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

#[cfg(test)]
mod tests {
    #[test]
    fn debug_omits_endpoint_credentials_in_adapter_and_config() {
        let config = super::CustomConfig {
            url: "https://user:sentinel-password@example.test/path?api_key=sentinel-query".into(),
            token_env: None,
            operator_declares_synchronous: false,
        };
        let adapter = super::CustomAdapter::new(&config, reqwest::Client::new()).unwrap();
        for debug in [format!("{config:?}"), format!("{adapter:?}")] {
            assert!(!debug.contains("sentinel"), "{debug}");
        }
    }

    /// Regression: a transport failure's text reaches the
    /// `/vendor/invalidate` response body and, via radis-evidence's vendor
    /// adapter, a durable evidence record. It must not carry URL secrets
    /// (the custom endpoint URL is not validated for query/userinfo).
    #[tokio::test]
    async fn a_transport_failure_never_echoes_url_secrets() {
        let dead = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let adapter = CustomAdapter::new(
            &CustomConfig {
                url: format!("http://{dead}/purge?api_key=synthetic-secret-sentinel-XYZ"),
                token_env: None,
                operator_declares_synchronous: false,
            },
            super::super::build_http_client(None).unwrap(),
        )
        .unwrap();
        let groups = [Group::new("article:1").unwrap()];
        let outcome = adapter
            .purge(PurgeRequest {
                groups: &groups,
                origin: "https://shop.example",
            })
            .await;
        // Positive control: this really is the transport-failure path.
        let PurgeOutcome::TransportFailed { reason } = &outcome else {
            panic!("expected a transport failure, got {outcome:?}");
        };
        assert!(
            !reason.contains("synthetic-secret-sentinel-XYZ"),
            "transport failure reason echoes the URL secret: {reason}"
        );
    }

    /// Regression: Debug must never print the bearer token.
    #[test]
    fn debug_never_prints_the_bearer_token() {
        let adapter = CustomAdapter {
            client: reqwest::Client::new(),
            url: "https://purge.example/purge".to_string(),
            token: Some("synthetic-secret-sentinel-XYZ".to_string()),
            operator_declares_synchronous: false,
        };
        let rendered = format!("{adapter:?}");
        assert!(rendered.contains("CustomAdapter"), "{rendered}");
        assert!(
            !rendered.contains("synthetic-secret-sentinel-XYZ"),
            "{rendered}"
        );
    }
    use axum::Router;
    use axum::extract::State;
    use axum::http::StatusCode;
    use axum::routing::post;
    use tokio::net::TcpListener;

    use super::*;

    /// Status returned by the local HTTP receiver in round-trip tests.
    #[derive(Clone, Copy)]
    struct StubBehavior {
        status: StatusCode,
    }

    async fn stub_handler(State(behavior): State<StubBehavior>) -> StatusCode {
        behavior.status
    }

    async fn spawn_stub(status: StatusCode) -> (String, tokio::task::JoinHandle<()>) {
        let app = Router::new()
            .route("/purge", post(stub_handler))
            .with_state(StubBehavior { status });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            axum::serve(listener, app).await.ok();
        });
        (format!("http://{addr}/purge"), handle)
    }

    async fn spawn_redirecting_stub() -> (String, tokio::task::JoinHandle<()>) {
        async fn redirect() -> (StatusCode, [(axum::http::HeaderName, &'static str); 1]) {
            (
                StatusCode::TEMPORARY_REDIRECT,
                [(axum::http::header::LOCATION, "/accepted")],
            )
        }

        let app = Router::new()
            .route("/purge", post(redirect))
            .route("/accepted", post(|| async { StatusCode::NO_CONTENT }));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            axum::serve(listener, app).await.ok();
        });
        (format!("http://{addr}/purge"), handle)
    }

    async fn spawn_stalled_stub() -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let (_stream, _) = listener.accept().await.unwrap();
            std::future::pending::<()>().await;
        });
        (format!("http://{addr}/purge"), handle)
    }

    async fn spawn_oversized_error_stub() -> (String, tokio::task::JoinHandle<()>) {
        let app = Router::new().route(
            "/purge",
            post(|| async {
                (
                    StatusCode::BAD_GATEWAY,
                    vec![b'x'; crate::adapters::MAX_RESPONSE_BODY_BYTES + 1],
                )
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            axum::serve(listener, app).await.ok();
        });
        (format!("http://{addr}/purge"), handle)
    }

    fn group(name: &str) -> Group {
        Group::new(name).unwrap()
    }

    #[tokio::test]
    async fn redirects_cannot_turn_a_landing_page_into_purge_acceptance() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        for code in [301, 302, 303, 307, 308] {
            for caller_default_client in [false, true] {
                let landings = Arc::new(AtomicUsize::new(0));
                let count = Arc::clone(&landings);
                let app = Router::new()
                    .route(
                        "/purge",
                        post(move || async move {
                            (
                                StatusCode::from_u16(code).unwrap(),
                                [("location", "/landing")],
                            )
                        }),
                    )
                    .route(
                        "/landing",
                        axum::routing::any(move || {
                            let count = Arc::clone(&count);
                            async move {
                                count.fetch_add(1, Ordering::SeqCst);
                                StatusCode::OK
                            }
                        }),
                    );
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let url = format!("http://{}/purge", listener.local_addr().unwrap());
                let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
                let client = if caller_default_client {
                    reqwest::Client::new()
                } else {
                    crate::adapters::build_http_client(None).unwrap()
                };
                let adapter = CustomAdapter::new(
                    &CustomConfig {
                        url,
                        token_env: None,
                        operator_declares_synchronous: false,
                    },
                    client,
                )
                .unwrap();
                let outcome = adapter
                    .purge(PurgeRequest {
                        groups: &[group("article:42")],
                        origin: "https://app.example",
                    })
                    .await;
                assert!(
                    matches!(
                        outcome,
                        PurgeOutcome::Rejected(_) | PurgeOutcome::TransportFailed { .. }
                    ),
                    "{code}: {outcome:?}"
                );
                assert_eq!(
                    landings.load(Ordering::SeqCst),
                    usize::from(caller_default_client),
                    "the production client must make no redirected request; a caller default is detected after following"
                );
                server.abort();
            }
        }
    }

    #[tokio::test]
    async fn a_2xx_from_the_local_stub_is_accepted() {
        let (url, _server) = spawn_stub(StatusCode::OK).await;
        let adapter = CustomAdapter::new(
            &CustomConfig {
                url,
                token_env: None,
                operator_declares_synchronous: false,
            },
            reqwest::Client::new(),
        )
        .unwrap();
        let g = group("article:42");
        let outcome = adapter
            .purge(PurgeRequest {
                groups: &[g],
                origin: "https://shop.example",
            })
            .await;
        assert!(
            matches!(outcome, PurgeOutcome::Accepted { .. }),
            "{outcome:?}"
        );
    }

    #[tokio::test]
    async fn operator_declares_synchronous_is_labeled_distinctly_from_a_plain_accept() {
        let (url, _server) = spawn_stub(StatusCode::NO_CONTENT).await;
        let adapter = CustomAdapter::new(
            &CustomConfig {
                url,
                token_env: None,
                operator_declares_synchronous: true,
            },
            reqwest::Client::new(),
        )
        .unwrap();
        let g = group("article:42");
        let outcome = adapter
            .purge(PurgeRequest {
                groups: &[g],
                origin: "https://shop.example",
            })
            .await;
        assert!(
            matches!(
                outcome,
                PurgeOutcome::AcceptedOperatorClaimedSynchronous { .. }
            ),
            "{outcome:?}"
        );
    }

    #[tokio::test]
    async fn a_non_2xx_from_the_local_stub_is_refused_by_provider_not_refused_locally() {
        let (url, _server) = spawn_stub(StatusCode::FORBIDDEN).await;
        let adapter = CustomAdapter::new(
            &CustomConfig {
                url,
                token_env: None,
                operator_declares_synchronous: false,
            },
            reqwest::Client::new(),
        )
        .unwrap();
        let g = group("article:42");
        let outcome = adapter
            .purge(PurgeRequest {
                groups: &[g],
                origin: "https://shop.example",
            })
            .await;
        assert!(
            matches!(
                outcome,
                PurgeOutcome::Rejected(Rejection::RefusedByProvider { .. })
            ),
            "{outcome:?}"
        );
    }

    #[tokio::test]
    async fn the_process_client_does_not_turn_a_redirect_target_into_an_acceptance() {
        let (url, _server) = spawn_redirecting_stub().await;
        let adapter = CustomAdapter::new(
            &CustomConfig {
                url,
                token_env: None,
                operator_declares_synchronous: false,
            },
            crate::adapters::build_http_client(None).unwrap(),
        )
        .unwrap();
        let g = group("article:42");
        let outcome = adapter
            .purge(PurgeRequest {
                groups: &[g],
                origin: "https://shop.example",
            })
            .await;
        assert!(
            matches!(
                outcome,
                PurgeOutcome::Rejected(Rejection::RefusedByProvider { .. })
            ),
            "the configured endpoint's redirect must remain observable, got {outcome:?}"
        );
    }

    #[tokio::test]
    async fn the_shared_client_bounds_a_provider_that_never_answers() {
        let (url, _server) = spawn_stalled_stub().await;
        let adapter = CustomAdapter::new(
            &CustomConfig {
                url,
                token_env: None,
                operator_declares_synchronous: false,
            },
            crate::adapters::build_http_client_with_timeout(
                None,
                std::time::Duration::from_millis(75),
            )
            .unwrap(),
        )
        .unwrap();
        let g = group("article:42");
        let outcome = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            adapter.purge(PurgeRequest {
                groups: &[g],
                origin: "https://shop.example",
            }),
        )
        .await
        .expect("the adapter outlived its client timeout");
        assert!(
            matches!(outcome, PurgeOutcome::TransportFailed { .. }),
            "{outcome:?}"
        );
    }

    #[tokio::test]
    async fn an_oversized_provider_error_is_not_buffered_or_reflected() {
        let (url, _server) = spawn_oversized_error_stub().await;
        let adapter = CustomAdapter::new(
            &CustomConfig {
                url,
                token_env: None,
                operator_declares_synchronous: false,
            },
            crate::adapters::build_http_client(None).unwrap(),
        )
        .unwrap();
        let g = group("article:42");
        let outcome = adapter
            .purge(PurgeRequest {
                groups: &[g],
                origin: "https://shop.example",
            })
            .await;
        let PurgeOutcome::Rejected(Rejection::RefusedByProvider { reason }) = outcome else {
            panic!("expected bounded provider refusal, got {outcome:?}");
        };
        assert!(reason.contains("exceeds 65536 bytes"), "{reason}");
        assert!(
            reason.len() < 500,
            "remote body was reflected: {} bytes",
            reason.len()
        );
    }

    #[tokio::test]
    async fn an_unreachable_endpoint_is_transport_failed() {
        let adapter = CustomAdapter::new(
            &CustomConfig {
                // Port 0 with no listener behind it: connection refused,
                // deterministically, without depending on an unused-port
                // race.
                url: "http://127.0.0.1:1/purge".to_string(),
                token_env: None,
                operator_declares_synchronous: false,
            },
            reqwest::Client::new(),
        )
        .unwrap();
        let g = group("article:42");
        let outcome = adapter
            .purge(PurgeRequest {
                groups: &[g],
                origin: "https://shop.example",
            })
            .await;
        assert!(
            matches!(outcome, PurgeOutcome::TransportFailed { .. }),
            "{outcome:?}"
        );
    }

    #[test]
    fn a_configured_token_env_that_is_unset_fails_construction_not_the_first_purge() {
        let err = CustomAdapter::new(
            &CustomConfig {
                url: "https://internal-cache.example/purge".to_string(),
                token_env: Some("RADIS_VENDOR_CUSTOM_TEST_UNSET_TOKEN".to_string()),
                operator_declares_synchronous: false,
            },
            reqwest::Client::new(),
        )
        .unwrap_err();
        assert!(
            err.contains("RADIS_VENDOR_CUSTOM_TEST_UNSET_TOKEN"),
            "{err}"
        );
    }
}
