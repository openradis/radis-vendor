//! Fastly's purge-by-surrogate-key API: `POST
//! /service/{service_id}/purge/{key}`, one call per key — the mechanism
//! `docs/PROVIDER-TRUTH.md` names for Fastly, and, per that document,
//! "the clearest demonstration of why this project exists": the API
//! acknowledges receipt only, Fastly's own documentation states
//! surrogate-key purges are not recorded by default, and there is no
//! built-in way to log them. This adapter never implements
//! `ConfirmingVendorAdapter` for the same structural reason
//! `cloudflare`'s does not: [`PurgeOutcome`] has no `Confirmed` case to
//! reach.
//!
//! Names are checked individually before any dispatch, using the SDK's
//! shared compatibility rules. The aggregate response-header limit describes
//! one cached object's declaration; it does not limit an invalidation union
//! across many objects. Each key is purged in a separate bounded-concurrency
//! request. Every response is awaited, and partial acceptance remains explicit.

use radis_http::Compatibility;
use std::sync::Arc;

use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use radis_vendor_core::{PurgeFuture, PurgeOutcome, PurgeRequest, Rejection, VendorAdapter};
use serde::Deserialize;

/// Ceiling on simultaneous purge calls to one Fastly service.
///
/// Fastly purges one surrogate key per request, so a group list becomes a
/// burst. This bounds the burst: high enough that a normal invalidation
/// costs one round trip rather than N, low enough that a large group list
/// cannot turn into an unbounded socket fan-out against one vendor.
const MAX_CONCURRENT_PURGES: usize = 8;

/// `[adapter.fastly]` settings.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FastlyConfig {
    /// The Fastly service ID to purge within.
    pub service_id: String,
    /// Name of the environment variable holding a Fastly API token
    /// authorized to purge this service.
    pub api_token_env: String,
}

/// The Fastly purge-by-key adapter.
pub struct FastlyAdapter {
    client: reqwest::Client,
    service_id: String,
    api_token: String,
    /// API base, overridable only so tests can point at a local stub.
    /// Production always uses [`FASTLY_API_BASE`]; there is no
    /// configuration key for this, deliberately — an operator has no
    /// reason to redirect Fastly's API and every reason not to be able to.
    api_base: String,
    /// `MAX_CONCURRENT_PURGES` permits shared by every purge through this
    /// adapter, so the ceiling holds across concurrent invalidations.
    purge_slots: Arc<Semaphore>,
}

/// Fastly's purge API base.
const FASTLY_API_BASE: &str = "https://api.fastly.com";

impl std::fmt::Debug for FastlyAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FastlyAdapter")
            .field("service_id", &self.service_id)
            .field("api_token", &"[REDACTED]")
            .field("api_base", &self.api_base)
            .finish_non_exhaustive()
    }
}

impl FastlyAdapter {
    /// Per `docs/PROVIDER-TRUTH.md`'s verification table: not yet verified
    /// against a real Fastly account.
    pub const VERIFIED_AGAINST_REAL_ACCOUNT: bool = false;

    /// Build a `FastlyAdapter`, resolving `api_token_env` against the
    /// process environment immediately.
    ///
    /// # Errors
    ///
    /// A message naming `api_token_env` if it is unset.
    pub fn new(config: &FastlyConfig, client: reqwest::Client) -> Result<Self, String> {
        let api_token = std::env::var(&config.api_token_env).map_err(|_| {
            format!(
                "[adapter.fastly] api_token_env names {:?}, which is unset in this process's \
                 environment",
                config.api_token_env
            )
        })?;
        Ok(Self {
            client,
            service_id: config.service_id.clone(),
            api_token,
            api_base: FASTLY_API_BASE.to_string(),
            purge_slots: Arc::new(Semaphore::new(MAX_CONCURRENT_PURGES)),
        })
    }

    fn purge_url(&self, key: &str) -> Result<String, String> {
        use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
        // URL parsers normalize even percent-encoded dot-only segments.
        // Header representability alone does not establish API-path safety.
        if matches!(key, "." | "..") {
            return Err("Fastly purge API cannot represent a dot-only surrogate key".into());
        }
        // A group name may contain any printable ASCII byte
        // (`radis_core::Group::new`'s own contract) other than what
        // `Compatibility::FastlySurrogateKey` has already refused (a
        // space); several of those remaining bytes (`/`, `?`, `#`, `%`,
        // ...) are not safe unescaped in a URL path segment.
        const PATH_SEGMENT: &AsciiSet = &CONTROLS
            .add(b' ')
            .add(b'/')
            .add(b'\\')
            .add(b'?')
            .add(b'#')
            .add(b'%')
            .add(b'"')
            .add(b'<')
            .add(b'>')
            .add(b'`');
        let encoded = utf8_percent_encode(key, PATH_SEGMENT);
        Ok(format!(
            "{}/service/{}/purge/{encoded}",
            self.api_base, self.service_id
        ))
    }
}

impl VendorAdapter for FastlyAdapter {
    fn name(&self) -> &'static str {
        "fastly"
    }

    fn verified_against_real_account(&self) -> bool {
        Self::VERIFIED_AGAINST_REAL_ACCOUNT
    }

    fn purge<'a>(&'a self, request: PurgeRequest<'a>) -> PurgeFuture<'a> {
        Box::pin(async move {
            // Each key is purged in its own request. The aggregate declaration
            // header limit describes one cached object, not this event's union.
            if request.groups.iter().any(|group| {
                !Compatibility::FastlySurrogateKey
                    .check(std::slice::from_ref(group))
                    .is_fully_compatible()
            }) {
                return PurgeOutcome::Rejected(Rejection::RefusedLocally {
                    reason: "group list is not fully representable as Fastly surrogate keys \
                             (a space, or an entry that would be silently dropped by Fastly's \
                             per-key size limit — see delivery-profile §3.3.5 rule \
                             3); refusing to purge a partial, silently-incomplete set instead"
                        .to_string(),
                });
            }

            // Validate the entire batch before dispatching any purge.
            let urls = match request
                .groups
                .iter()
                .map(|group| self.purge_url(group.as_str()))
                .collect::<Result<Vec<_>, _>>()
            {
                Ok(urls) => urls,
                Err(reason) => return PurgeOutcome::Rejected(Rejection::RefusedLocally { reason }),
            };

            // Fastly purges one surrogate key per call, so an
            // invalidation naming N groups is N HTTP requests. Issue them
            // concurrently rather than in sequence: they are independent,
            // idempotent, and target the same host, so serializing them
            // turns a fixed round trip into N of them for no benefit —
            // which is exactly the latency an outbox relay feels.
            //
            // Bounded, not unbounded: a group list is caller-influenced
            // (within the configured limits), and an unbounded `join_all`
            // would let one large invalidation open as many sockets as it
            // liked against one vendor. `MAX_CONCURRENT_PURGES` is the
            // ceiling; the semaphore is what makes it a ceiling rather
            // than a suggestion.
            let semaphore = Arc::clone(&self.purge_slots);
            let total = request.groups.len();
            let mut tasks = JoinSet::new();
            for (group, url) in request.groups.iter().zip(urls) {
                // Everything the task touches is owned, which is what lets
                // these run on the runtime rather than being awaited in
                // turn. An earlier revision of this function awaited a
                // vector of futures in a loop and called it concurrent; it
                // was not, and `purging_many_keys_runs_them_concurrently`
                // exists so that mistake cannot come back quietly.
                let semaphore = Arc::clone(&semaphore);
                let token = self.api_token.clone();
                let name = group.as_str().to_string();
                let client = self.client.clone();
                tasks.spawn(async move {
                    let _permit = semaphore
                        .acquire()
                        .await
                        .expect("the semaphore is never closed");
                    let response =
                        super::send_direct(client.post(url).header("Fastly-Key", token)).await;
                    (name, response)
                });
            }
            let mut results = Vec::with_capacity(total);
            while let Some(joined) = tasks.join_next().await {
                match joined {
                    Ok(result) => results.push(result),
                    Err(e) => {
                        return PurgeOutcome::TransportFailed {
                            reason: format!("a purge task failed to run: {e}"),
                        };
                    }
                }
            }

            // Every call is awaited before any failure is reported, so the
            // outcome describes what actually happened to the whole batch
            // rather than stopping at the first error with the rest in an
            // unknown state. Partial success is reported as a failure —
            // the caller's outbox must retry — but the detail says how
            // many succeeded, because "none of them" and "all but one"
            // are very different things to debug.
            let mut purged = 0usize;
            let mut failure: Option<PurgeOutcome> = None;
            for (name, response) in results {
                match response {
                    Ok(response) if response.status().is_success() => purged += 1,
                    Ok(response) => {
                        let status = response.status();
                        let body = super::bounded_response_text(response)
                            .await
                            .unwrap_or_else(|e| format!("<unreadable provider response: {e}>"));
                        failure.get_or_insert(PurgeOutcome::Rejected(
                            Rejection::RefusedByProvider {
                                reason: format!(
                                    "Fastly answered {status} purging key {name:?}: {}",
                                    super::response_excerpt(&body)
                                ),
                            },
                        ));
                    }
                    Err(e) => {
                        failure.get_or_insert(PurgeOutcome::TransportFailed {
                            reason: format!("purging key {name:?}: {e}"),
                        });
                    }
                }
            }
            if let Some(failure) = failure {
                return match failure {
                    PurgeOutcome::Rejected(Rejection::RefusedByProvider { reason }) => {
                        PurgeOutcome::Rejected(Rejection::RefusedByProvider {
                            reason: format!("{reason} ({purged}/{total} keys did purge)"),
                        })
                    }
                    PurgeOutcome::TransportFailed { reason } => PurgeOutcome::TransportFailed {
                        reason: format!("{reason} ({purged}/{total} keys did purge)"),
                    },
                    other => other,
                };
            }
            PurgeOutcome::Accepted {
                detail: Some(format!(
                    "{purged} surrogate-key purge call(s) acknowledged concurrently; Fastly's \
                     API does not record or confirm application by default"
                )),
                provider_reference: None,
            }
        })
    }
}

#[cfg(test)]
mod tests {

    /// Regression: `MAX_CONCURRENT_PURGES` is documented as the
    /// "Ceiling on simultaneous purge calls to one Fastly service". Two
    /// concurrent invalidations through the same adapter must not exceed it.
    /// (Timing: each stub call is held 300 ms so both bursts overlap.)
    #[tokio::test]
    async fn the_per_service_ceiling_holds_across_concurrent_invalidations() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let current = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let app = {
            let (current, peak) = (Arc::clone(&current), Arc::clone(&peak));
            axum::Router::new().route(
                "/service/{service}/purge/{key}",
                axum::routing::post(move || {
                    let (current, peak) = (Arc::clone(&current), Arc::clone(&peak));
                    async move {
                        let now = current.fetch_add(1, Ordering::SeqCst) + 1;
                        peak.fetch_max(now, Ordering::SeqCst);
                        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                        current.fetch_sub(1, Ordering::SeqCst);
                        axum::http::StatusCode::OK
                    }
                }),
            )
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.ok();
        });
        let mut adapter = FastlyAdapter::new(
            &FastlyConfig {
                service_id: "svc123".to_string(),
                api_token_env: "PATH".to_string(),
            },
            reqwest::Client::new(),
        )
        .unwrap();
        adapter.api_base = format!("http://{addr}");
        let first: Vec<radis_core::Group> = (0..12)
            .map(|i| radis_core::Group::new(format!("a{i}")).unwrap())
            .collect();
        let second: Vec<radis_core::Group> = (0..12)
            .map(|i| radis_core::Group::new(format!("b{i}")).unwrap())
            .collect();
        let (one, two) = tokio::join!(
            adapter.purge(PurgeRequest {
                groups: &first,
                origin: "https://shop.example",
            }),
            adapter.purge(PurgeRequest {
                groups: &second,
                origin: "https://shop.example",
            }),
        );
        server.abort();
        // Positive control: both invalidations were fully acknowledged.
        assert!(matches!(one, PurgeOutcome::Accepted { .. }), "{one:?}");
        assert!(matches!(two, PurgeOutcome::Accepted { .. }), "{two:?}");
        assert!(
            peak.load(Ordering::SeqCst) <= MAX_CONCURRENT_PURGES,
            "peak of {} simultaneous purge calls to one service (ceiling {MAX_CONCURRENT_PURGES})",
            peak.load(Ordering::SeqCst)
        );
    }

    /// Regression: Debug must never print the API token.
    #[test]
    fn debug_never_prints_the_api_token() {
        let adapter = FastlyAdapter {
            client: reqwest::Client::new(),
            service_id: "svc123".to_string(),
            api_token: "synthetic-secret-sentinel-XYZ".to_string(),
            purge_slots: Arc::new(Semaphore::new(MAX_CONCURRENT_PURGES)),
            api_base: FASTLY_API_BASE.to_string(),
        };
        let rendered = format!("{adapter:?}");
        assert!(rendered.contains("svc123"), "{rendered}");
        assert!(
            !rendered.contains("synthetic-secret-sentinel-XYZ"),
            "{rendered}"
        );
    }
    use radis_core::Group;

    use super::*;

    fn group(name: &str) -> Group {
        Group::new(name).unwrap()
    }

    /// A stub that sleeps before answering, so elapsed wall-clock time
    /// distinguishes concurrent dispatch from sequential dispatch. Without
    /// the delay both shapes pass, which is how a "concurrent" loop that
    /// awaits in turn survives review.
    async fn spawn_slow_stub(delay: std::time::Duration) -> (String, tokio::task::JoinHandle<()>) {
        use axum::Router;
        use axum::routing::post;

        let app = Router::new().route(
            "/service/{service}/purge/{key}",
            post(move || async move {
                tokio::time::sleep(delay).await;
                axum::http::StatusCode::OK
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            axum::serve(listener, app).await.ok();
        });
        (format!("http://{addr}"), handle)
    }

    #[tokio::test]
    async fn purging_many_keys_runs_them_concurrently() {
        // Fastly purges one surrogate key per call, so N groups is N HTTP
        // requests. Six requests against a stub that takes 200ms each:
        // sequential is ~1.2s, concurrent is ~200ms. The 700ms bound sits
        // far from both, so this fails loudly on a regression to
        // sequential dispatch without being flaky on a slow machine.
        let delay = std::time::Duration::from_millis(200);
        let (base, _server) = spawn_slow_stub(delay).await;
        let adapter = FastlyAdapter {
            client: reqwest::Client::new(),
            service_id: "svc123".to_string(),
            api_token: "token".to_string(),
            purge_slots: Arc::new(Semaphore::new(MAX_CONCURRENT_PURGES)),
            api_base: base,
        };
        let groups: Vec<Group> = (0..6).map(|i| group(&format!("k{i}"))).collect();

        let started = std::time::Instant::now();
        let outcome = adapter
            .purge(PurgeRequest {
                origin: "https://shop.example",
                groups: &groups,
            })
            .await;
        let elapsed = started.elapsed();

        assert!(
            matches!(outcome, PurgeOutcome::Accepted { .. }),
            "{outcome:?}"
        );
        assert!(
            elapsed < std::time::Duration::from_millis(700),
            "six 200ms purges took {elapsed:?}: that is sequential dispatch, not concurrent"
        );
    }

    fn adapter() -> FastlyAdapter {
        FastlyAdapter {
            client: reqwest::Client::new(),
            api_base: FASTLY_API_BASE.to_string(),
            service_id: "svc123".to_string(),
            api_token: "tok".to_string(),
            purge_slots: Arc::new(Semaphore::new(MAX_CONCURRENT_PURGES)),
        }
    }

    #[test]
    fn purge_url_percent_encodes_a_path_unsafe_byte() {
        let url = adapter().purge_url("a/b").unwrap();
        assert_eq!(url, "https://api.fastly.com/service/svc123/purge/a%2Fb");
    }

    #[test]
    fn purge_url_leaves_an_ordinary_key_untouched() {
        let url = adapter().purge_url("article:42").unwrap();
        assert_eq!(
            url,
            "https://api.fastly.com/service/svc123/purge/article:42"
        );
    }

    #[tokio::test]
    async fn a_space_bearing_group_name_is_refused_locally_without_any_http_call() {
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

    #[test]
    fn client_url_parsing_preserves_one_surrogate_key_segment() {
        for (key, suffix) in [
            ("a\\b", "a%5Cb"),
            ("a/b", "a%2Fb"),
            ("article:42", "article:42"),
            ("a..b", "a..b"),
        ] {
            let adapter = adapter();
            let request = adapter
                .client
                .post(adapter.purge_url(key).unwrap())
                .build()
                .unwrap();
            assert_eq!(
                request.url().path(),
                format!("/service/svc123/purge/{suffix}")
            );
        }
        for key in [".", ".."] {
            assert!(adapter().purge_url(key).is_err());
        }
    }

    #[tokio::test]
    async fn dot_segments_refuse_the_whole_batch_before_any_request() {
        // Include an ordinary first key to exercise whole-batch refusal.
        for key in [".", ".."] {
            use std::sync::atomic::{AtomicUsize, Ordering};
            let calls = Arc::new(AtomicUsize::new(0));
            let observed = Arc::clone(&calls);
            let app = axum::Router::new().fallback(axum::routing::post(move || {
                observed.fetch_add(1, Ordering::SeqCst);
                async { axum::http::StatusCode::OK }
            }));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let task = tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            let mut adapter = adapter();
            adapter.api_base = base;
            let groups = [group("article:42"), group(key)];
            let result = adapter
                .purge(PurgeRequest {
                    groups: &groups,
                    origin: "https://shop.example",
                })
                .await;
            assert!(matches!(
                result,
                PurgeOutcome::Rejected(Rejection::RefusedLocally { .. })
            ));
            assert_eq!(calls.load(Ordering::SeqCst), 0);
            // The same stub and an ordinary key must actually observe work.
            let groups = [group("article:42")];
            adapter
                .purge(PurgeRequest {
                    groups: &groups,
                    origin: "https://shop.example",
                })
                .await;
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            task.abort();
        }
    }
    #[tokio::test]
    async fn bulk_purge_does_not_inherit_one_response_header_limit() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let app = axum::Router::new().route(
            "/service/{service}/purge/{key}",
            axum::routing::post(move || {
                let count = count.clone();
                async move {
                    count.fetch_add(1, Ordering::SeqCst);
                    axum::http::StatusCode::OK
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let adapter = FastlyAdapter {
            client: reqwest::Client::new(),
            service_id: "svc".into(),
            api_token: "audit-fake-token".into(),
            api_base: format!("http://{addr}"),
            purge_slots: Arc::new(Semaphore::new(MAX_CONCURRENT_PURGES)),
        };
        let small = [Group::new("valid").unwrap()];
        let positive = adapter
            .purge(PurgeRequest {
                groups: &small,
                origin: "https://shop.example",
            })
            .await;
        assert!(matches!(positive, PurgeOutcome::Accepted { .. }));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let large: Vec<_> = (0..70)
            .map(|i| Group::new(format!("{i:03}{}", "a".repeat(253))).unwrap())
            .collect();
        let outcome = adapter
            .purge(PurgeRequest {
                groups: &large,
                origin: "https://shop.example",
            })
            .await;
        let bad = [Group::new("a b").unwrap()];
        let negative = adapter
            .purge(PurgeRequest {
                groups: &bad,
                origin: "https://shop.example",
            })
            .await;
        assert!(matches!(
            negative,
            PurgeOutcome::Rejected(Rejection::RefusedLocally { .. })
        ));
        server.abort();
        println!(
            "bulk={outcome:?}; calls including one positive control={}",
            calls.load(Ordering::SeqCst)
        );
        assert!(matches!(outcome, PurgeOutcome::Accepted { .. }));
        assert_eq!(calls.load(Ordering::SeqCst), 71);
    }
}
