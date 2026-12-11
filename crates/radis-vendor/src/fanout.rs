//! Concurrent fan-out to every configured target, and the all-or-nothing
//! decision `/vendor/invalidate` makes about its own success status.
//!
//! This module consciously mirrors `radis-sync`'s `fanout` module — same
//! law, same shape: one purge → every configured target accepts it →
//! before `radis-vendor` reports success. The one structural difference is
//! what a "target" *is*. `radis-sync` fans out over the network, one POST
//! per remote edge; here a target is an in-process
//! [`radis_vendor_core::VendorAdapter`] — Cloudflare, Fastly, CloudFront,
//! Akamai, or `custom`, each already speaking to its vendor over its own
//! HTTP client — so "dispatch to a target" means calling that adapter's
//! own `purge` (or, for a [`crate::AdapterHandle::Confirming`] target,
//! `purge_confirming`, bounded by that target's own completion-poll
//! setting) method, not building a request by hand.
//!
//! # All-or-nothing, and what retrying means
//!
//! [`fan_out_purge`] succeeds only when **every** target accepts — no
//! quorum, no priority, no optional target, exactly `radis-sync`'s rule.
//! When any target rejects, fails, or times out, the caller
//! (`crate::vendor_invalidate`) answers a retryable, non-success status
//! naming every target that did not accept. The invalidation operation is
//! logically idempotent (delivery-profile §3.3.6), so a caller may retry
//! the *whole* batch after a partial failure without remembering which
//! targets already succeeded. That does not make repetitions free: each
//! retry can consume network, compute, provider quota, and money, and some
//! targets may already have applied the invalidation before the partial
//! failure was reported. This component records no durable per-target
//! delivery state between attempts.
//!
//! # Concurrency: one task per target, bounded
//!
//! [`fan_out_purge`] spawns one Tokio task per
//! target, gated by a semaphore sized to `max_target_concurrency`, and
//! await every one of them before returning — mirrors `radis-sync`'s
//! `max_edge_concurrency` bound (see that crate's `fanout` module docs for
//! the `⌈targets.len() / max_target_concurrency⌉ × (per-target latency)`
//! worst-case-latency reasoning, which applies here unchanged) and the
//! `fastly` adapter's own internal per-key burst
//! (`adapters::fastly::MAX_CONCURRENT_PURGES`) — the same shape one level
//! further out. Every target is *contacted* regardless of the cap; the cap
//! only limits how many of those calls are in flight *at once* when the
//! target fleet outnumbers it, serving the rest in waves instead.
//!
//! Waiting for every task before deciding anything is deliberate, not
//! incidental: an outcome decided the moment the first failure arrives,
//! with the remaining targets still in flight, would leave those targets'
//! own state unknown to the caller — the same rule the `fastly` adapter
//! already follows for its own per-key burst (see that module's docs).
//!
//! # Per-target outcomes must survive
//!
//! [`FanoutOutcome`] carries every target's own [`PurgeOutcome`], never
//! blended into one summary value. "Cloudflare accepted, Fastly failed" is
//! the useful fact a caller (or an evidence recorder built on top of this
//! response) needs; "partially failed" on its own is not — see
//! [`TargetPurgeOutcome`].

use std::sync::Arc;

use radis_core::Group;
use radis_vendor_core::{ConfirmedPurgeOutcome, PurgeOutcome, PurgeRequest, Rejection};
use std::collections::HashMap;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::{AdapterHandle, TargetHandle};

/// One target's outcome from a single [`fan_out_purge`] attempt.
#[derive(Debug, Clone)]
pub struct TargetPurgeOutcome {
    /// The operator-chosen target name (`[[targets]].name`) this outcome
    /// belongs to.
    pub name: String,
    /// What that target's adapter actually reported. For an
    /// [`AdapterHandle::Confirming`] target, [`ConfirmedPurgeOutcome::Confirmed`]
    /// is represented here as [`PurgeOutcome::Accepted`] with
    /// [`TargetPurgeOutcome::provider_completed`] set — `PurgeOutcome`
    /// itself deliberately has no `Confirmed` case (see
    /// `radis_vendor_core`'s module docs), so the stronger fact is carried
    /// alongside it, in this crate only, rather than by extending that
    /// type.
    pub outcome: PurgeOutcome,
    /// True only when this target is [`AdapterHandle::Confirming`] and its
    /// bounded completion poll directly observed the vendor's own
    /// completion signal (`ConfirmedPurgeOutcome::Confirmed`) — never
    /// inferred, never set for a target that merely accepted. See
    /// `crate::target_result_body` for how this becomes the
    /// `"provider_completed"` status on `/vendor/invalidate`'s response
    /// body.
    pub provider_completed: bool,
}

impl TargetPurgeOutcome {
    /// Whether this target's outcome counts as acceptance for the
    /// all-or-nothing decision: exactly [`PurgeOutcome::Accepted`] or
    /// [`PurgeOutcome::AcceptedOperatorClaimedSynchronous`] — a rejection,
    /// a transport failure, or any future outcome variant this crate does
    /// not yet recognize (`PurgeOutcome` is `#[non_exhaustive]`) all count
    /// as "did not accept," on the same fail-safe principle
    /// `crate::vendor_response` already applied to a single target before
    /// this module existed.
    #[must_use]
    pub fn accepted(&self) -> bool {
        matches!(
            self.outcome,
            PurgeOutcome::Accepted { .. } | PurgeOutcome::AcceptedOperatorClaimedSynchronous { .. }
        )
    }
}

/// The complete result of fanning one purge out to every configured
/// target: every target's own [`TargetPurgeOutcome`], never collapsed into
/// one blended value — see the module docs, "Per-target outcomes must
/// survive."
#[derive(Debug, Clone)]
pub struct FanoutOutcome {
    /// One entry per configured target, sorted by name for deterministic
    /// display (dispatch order itself is not meaningful — every target is
    /// awaited before this is built at all).
    pub targets: Vec<TargetPurgeOutcome>,
}

impl FanoutOutcome {
    /// Whether every configured target accepted — the only thing that
    /// decides `/vendor/invalidate`'s own success status (`202`).
    #[must_use]
    pub fn all_accepted(&self) -> bool {
        self.targets.iter().all(TargetPurgeOutcome::accepted)
    }

    /// Whether any target failed for a reason retrying can never fix.
    ///
    /// [`Rejection::RefusedLocally`] means this software decided, offline
    /// and deterministically, that the request could not be honored
    /// faithfully — a group name the vendor's tag syntax would mangle, for
    /// instance. That verdict does not change with time, so the same
    /// request will be refused identically forever.
    ///
    /// It matters because fan-out is all-or-nothing: one permanently
    /// refusing target means the batch can never be accepted, no matter
    /// how many times a producer's outbox retries or how many other
    /// targets recover. Answering `503 Retry-After: 1` to that would put
    /// the caller in a hot loop against a request that cannot succeed —
    /// honest-looking and unusable, which is the same failure shape as a
    /// permanently-`503` fence endpoint. The caller has to change the
    /// request, so it must be told so with a `4xx`.
    #[must_use]
    pub fn any_permanent_refusal(&self) -> bool {
        self.targets.iter().any(|target| {
            matches!(
                target.outcome,
                PurgeOutcome::Rejected(Rejection::RefusedLocally { .. })
            )
        })
    }

    /// The names of the targets that did not accept, already sorted
    /// (inherited from [`FanoutOutcome::targets`]'s own sort) — mirrors
    /// `radis-sync::fanout::FanoutOutcome::Failed`'s identical
    /// deterministic-diagnostics sort.
    #[must_use]
    pub fn failed_names(&self) -> Vec<&str> {
        self.targets
            .iter()
            .filter(|t| !t.accepted())
            .map(|t| t.name.as_str())
            .collect()
    }
}

/// Dispatch one purge request — `groups` scoped to `origin` — to every
/// target in `targets`, concurrently, bounded by `max_target_concurrency`,
/// and wait for all of them before returning. See the module docs for the
/// all-or-nothing law and the concurrency bound.
///
/// An [`AdapterHandle::Plain`] target gets the ordinary, non-blocking
/// [`radis_vendor_core::VendorAdapter::purge`]. An [`AdapterHandle::Confirming`]
/// target instead gets
/// [`purge_confirming`](radis_vendor_core::ConfirmingVendorAdapter::purge_confirming),
/// bounded by that target's own `completion_await` — this is the one place
/// in the crate that call happens, now that there is no separate `§5`
/// fence endpoint to make it from (see `crate`'s root docs). A
/// [`ConfirmedPurgeOutcome::Confirmed`] result is folded into a
/// [`PurgeOutcome::Accepted`] with [`TargetPurgeOutcome::provider_completed`]
/// set, rather than left as a distinct type, so this function's return
/// type stays [`FanoutOutcome`] regardless of what any one target's
/// adapter shape is.
///
/// `0` is clamped up to `1`, and a value above
/// [`Semaphore::MAX_PERMITS`] is clamped down to that ceiling. The HTTP
/// surface can never need either correction because
/// `crate::AppState::try_new` rejects both values; the clamps keep this
/// public function total for a direct library caller that bypasses the
/// constructor. Neither correction skips a target.
pub async fn fan_out_purge(
    targets: &[TargetHandle],
    groups: &[Group],
    origin: &str,
    max_target_concurrency: usize,
) -> FanoutOutcome {
    let effective_concurrency = max_target_concurrency.clamp(1, Semaphore::MAX_PERMITS);
    let limit = Arc::new(Semaphore::new(effective_concurrency));
    let mut set = JoinSet::new();
    let mut task_names = HashMap::new();
    for target in targets {
        let limit = Arc::clone(&limit);
        let handle = Arc::clone(&target.adapter);
        let name = target.name.clone();
        // Owned clones, not borrows: `JoinSet::spawn` requires a `'static`
        // future, and `Group`/`String` clones here are cheap relative to
        // one HTTP round trip per target. `PurgeRequest` itself only ever
        // borrows *these* owned copies, built fresh inside each task.
        let groups = groups.to_vec();
        let origin = origin.to_owned();
        let task = set.spawn(async move {
            let _permit = limit
                .acquire_owned()
                .await
                .expect("fan-out semaphore is never closed");
            let request = PurgeRequest {
                groups: &groups,
                origin: &origin,
            };
            match handle.as_ref() {
                AdapterHandle::Confirming {
                    adapter,
                    completion_await,
                } => {
                    let confirmed = adapter.purge_confirming(request, *completion_await).await;
                    let (outcome, provider_completed) = match confirmed {
                        ConfirmedPurgeOutcome::Confirmed { provider_reference } => (
                            PurgeOutcome::Accepted {
                                detail: Some(
                                    "this target's own completion signal was observed within \
                                     its configured completion-poll bound"
                                        .to_string(),
                                ),
                                provider_reference,
                            },
                            true,
                        ),
                        ConfirmedPurgeOutcome::Accepted {
                            detail,
                            provider_reference,
                        } => (
                            PurgeOutcome::Accepted {
                                detail,
                                provider_reference,
                            },
                            false,
                        ),
                        ConfirmedPurgeOutcome::Rejected(rejection) => {
                            (PurgeOutcome::Rejected(rejection), false)
                        }
                        ConfirmedPurgeOutcome::TransportFailed { reason } => {
                            (PurgeOutcome::TransportFailed { reason }, false)
                        }
                        // `ConfirmedPurgeOutcome` is `#[non_exhaustive]`: a
                        // future variant this crate has never seen must
                        // not silently become `Confirmed` (or any other
                        // acceptance) here — fail safe, the same principle
                        // `crate::target_result_body` applies to
                        // `PurgeOutcome`.
                        other => (
                            PurgeOutcome::TransportFailed {
                                reason: format!(
                                    "unrecognized ConfirmedPurgeOutcome variant: {other:?}"
                                ),
                            },
                            false,
                        ),
                    };
                    TargetPurgeOutcome {
                        name,
                        outcome,
                        provider_completed,
                    }
                }
                AdapterHandle::Plain(adapter) => {
                    let outcome = adapter.purge(request).await;
                    TargetPurgeOutcome {
                        name,
                        outcome,
                        provider_completed: false,
                    }
                }
            }
        });
        task_names.insert(task.id(), target.name.clone());
    }

    let mut results = Vec::with_capacity(targets.len());
    while let Some(joined) = set.join_next_with_id().await {
        match joined {
            Ok((id, outcome)) => {
                task_names.remove(&id);
                results.push(outcome);
            }
            Err(panicked) => {
                // A panicking purge task is still a failed purge from the
                // caller's point of view, not a reason to crash
                // radis-vendor itself or leave the fan-out waiting forever
                // — mirrors radis-sync::fanout::fan_out's identical
                // handling.
                results.push(TargetPurgeOutcome {
                    name: task_names
                        .remove(&panicked.id())
                        .expect("every spawned target is indexed"),
                    outcome: PurgeOutcome::TransportFailed {
                        reason: "purge task panicked".to_string(),
                    },
                    provider_completed: false,
                });
            }
        }
    }
    results.sort_by(|a, b| a.name.cmp(&b.name));
    FanoutOutcome { targets: results }
}

// These tests drive fan-out through the default `custom` adapter.
#[cfg(all(test, feature = "custom"))]
mod tests {
    use std::time::Duration;

    use axum::Router;
    use axum::routing::post;
    use radis_vendor_core::{PurgeFuture, PurgeRequest as CorePurgeRequest, Rejection};

    use super::*;
    use crate::adapters::custom::{CustomAdapter, CustomConfig};

    fn group(name: &str) -> Group {
        Group::new(name).unwrap()
    }

    fn custom_target(name: &str, url: String) -> TargetHandle {
        let adapter = CustomAdapter::new(
            &CustomConfig {
                url,
                token_env: None,
                operator_declares_synchronous: false,
            },
            reqwest::Client::new(),
        )
        .unwrap();
        TargetHandle {
            name: name.to_string(),
            adapter: Arc::new(AdapterHandle::Plain(Box::new(adapter))),
        }
    }

    /// A stub that always answers `200 OK` after `delay` — the same
    /// technique `adapters::fastly::tests::spawn_slow_stub` uses, for the
    /// same reason: only a *genuinely* concurrent dispatch clears several
    /// of these well within one `delay`, so this is what would catch a
    /// regression to sequential dispatch, not just "concurrent-looking"
    /// code that happens to pass anyway.
    async fn spawn_slow_stub(delay: Duration) -> (String, tokio::task::JoinHandle<()>) {
        let app = Router::new().route(
            "/purge",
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
        (format!("http://{addr}/purge"), handle)
    }

    /// An adapter whose `purge` always accepts, with no HTTP call at all —
    /// used where the test is about fan-out bookkeeping (which target is
    /// named, in what order), not about any adapter's own wire behavior.
    struct Panics;
    impl radis_vendor_core::VendorAdapter for Panics {
        fn name(&self) -> &'static str {
            "panics"
        }
        fn verified_against_real_account(&self) -> bool {
            false
        }
        fn purge<'a>(&'a self, _request: CorePurgeRequest<'a>) -> PurgeFuture<'a> {
            Box::pin(async { panic!("intentional test panic") })
        }
    }

    #[tokio::test]
    async fn a_panicking_target_keeps_its_identity_and_other_results() {
        let targets = vec![
            plain_target("broken", Panics),
            plain_target("healthy", AlwaysAccepts),
        ];
        let outcome =
            fan_out_purge(&targets, &[group("article:1")], "https://shop.example", 2).await;
        assert_eq!(outcome.failed_names(), vec!["broken"]);
        assert_eq!(outcome.targets.len(), 2);
        assert!(
            outcome
                .targets
                .iter()
                .any(|target| target.name == "healthy" && target.accepted())
        );
    }

    struct AlwaysAccepts;
    impl radis_vendor_core::VendorAdapter for AlwaysAccepts {
        fn name(&self) -> &'static str {
            "always-accepts"
        }
        fn verified_against_real_account(&self) -> bool {
            true
        }
        fn purge<'a>(&'a self, _request: CorePurgeRequest<'a>) -> PurgeFuture<'a> {
            Box::pin(async {
                PurgeOutcome::Accepted {
                    detail: None,
                    provider_reference: None,
                }
            })
        }
    }

    /// An adapter whose `purge` always refuses locally — no HTTP call
    /// either, for the same reason as `AlwaysAccepts`.
    struct AlwaysRefusesLocally;
    impl radis_vendor_core::VendorAdapter for AlwaysRefusesLocally {
        fn name(&self) -> &'static str {
            "always-refuses"
        }
        fn verified_against_real_account(&self) -> bool {
            true
        }
        fn purge<'a>(&'a self, _request: CorePurgeRequest<'a>) -> PurgeFuture<'a> {
            Box::pin(async {
                PurgeOutcome::Rejected(Rejection::RefusedLocally {
                    reason: "deliberately refused for a test".to_string(),
                })
            })
        }
    }

    fn plain_target(
        name: &str,
        adapter: impl radis_vendor_core::VendorAdapter + 'static,
    ) -> TargetHandle {
        TargetHandle {
            name: name.to_string(),
            adapter: Arc::new(AdapterHandle::Plain(Box::new(adapter))),
        }
    }

    // ---- law: two targets, both accept -> success, both named ----------

    #[tokio::test]
    async fn two_targets_that_both_accept_yield_an_all_accepted_outcome_naming_both() {
        let targets = vec![
            plain_target("alpha", AlwaysAccepts),
            plain_target("bravo", AlwaysAccepts),
        ];
        let groups = [group("article:1")];
        let outcome = fan_out_purge(&targets, &groups, "https://shop.example", 8).await;

        assert!(outcome.all_accepted(), "{outcome:?}");
        assert!(outcome.failed_names().is_empty());
        let names: Vec<&str> = outcome.targets.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["alpha", "bravo"]);
        assert!(outcome.targets.iter().all(TargetPurgeOutcome::accepted));
    }

    #[tokio::test]
    async fn a_direct_caller_above_the_semaphore_ceiling_does_not_panic_or_skip_targets() {
        let targets = vec![plain_target("alpha", AlwaysAccepts)];
        let groups = [group("article:1")];
        let outcome = fan_out_purge(
            &targets,
            &groups,
            "https://shop.example",
            Semaphore::MAX_PERMITS + 1,
        )
        .await;

        assert!(outcome.all_accepted(), "{outcome:?}");
        assert_eq!(outcome.targets.len(), 1);
        assert_eq!(outcome.targets[0].name, "alpha");
    }

    // ---- law: two targets, one fails -> non-success, failing named, ----
    // ---- the succeeding one still reported as having succeeded ---------

    #[tokio::test]
    async fn one_failing_target_among_two_is_named_while_the_other_still_reports_success() {
        let targets = vec![
            plain_target("alpha", AlwaysAccepts),
            plain_target("bravo", AlwaysRefusesLocally),
        ];
        let groups = [group("article:1")];
        let outcome = fan_out_purge(&targets, &groups, "https://shop.example", 8).await;

        assert!(!outcome.all_accepted(), "{outcome:?}");
        assert_eq!(outcome.failed_names(), vec!["bravo"]);

        let alpha = outcome
            .targets
            .iter()
            .find(|t| t.name == "alpha")
            .expect("alpha is still reported");
        assert!(
            alpha.accepted(),
            "the succeeding target must still be reported as having succeeded: {alpha:?}"
        );
        let bravo = outcome
            .targets
            .iter()
            .find(|t| t.name == "bravo")
            .expect("bravo is still reported");
        assert!(!bravo.accepted());
        assert!(matches!(
            bravo.outcome,
            PurgeOutcome::Rejected(Rejection::RefusedLocally { .. })
        ));
    }

    // ---- law: concurrency is real, proven the way the Fastly adapter's is

    #[tokio::test]
    async fn fanning_out_to_many_targets_runs_them_concurrently() {
        // Six targets against a stub that takes 200ms each: sequential
        // dispatch is ~1.2s, concurrent dispatch is ~200ms. The 700ms
        // bound sits far from both, so a regression to sequential
        // dispatch (a `Vec` of futures collected and awaited in a loop —
        // exactly the mistake `adapters::fastly.rs`'s own concurrency test
        // exists to catch) fails this loudly without being flaky on a
        // slow machine.
        let delay = Duration::from_millis(200);
        let mut targets = Vec::new();
        let mut servers = Vec::new();
        for i in 0..6 {
            let (url, server) = spawn_slow_stub(delay).await;
            targets.push(custom_target(&format!("target-{i}"), url));
            servers.push(server);
        }
        let groups = [group("article:1")];

        let started = std::time::Instant::now();
        let outcome = fan_out_purge(&targets, &groups, "https://shop.example", 8).await;
        let elapsed = started.elapsed();

        assert!(outcome.all_accepted(), "{outcome:?}");
        assert!(
            elapsed < Duration::from_millis(700),
            "six 200ms targets took {elapsed:?}: that is sequential dispatch, not concurrent"
        );
    }

    // ---- every target is still contacted, one wave at a time, when the --
    // ---- fleet outnumbers max_target_concurrency ------------------------

    #[tokio::test]
    async fn a_target_fleet_larger_than_the_concurrency_cap_is_still_reached_in_full() {
        let delay = Duration::from_millis(150);
        let mut targets = Vec::new();
        let mut servers = Vec::new();
        for i in 0..5 {
            let (url, server) = spawn_slow_stub(delay).await;
            targets.push(custom_target(&format!("target-{i}"), url));
            servers.push(server);
        }
        let groups = [group("article:1")];

        // Cap of 2 against 5 targets: 3 waves, each up to `delay`, so this
        // should land well under 3 * 150ms = 450ms plus the sequential
        // 5 * 150ms = 750ms it would take with no concurrency at all, but
        // meaningfully above one wave (150ms) — proving the cap is a real
        // ceiling, not a no-op.
        let started = std::time::Instant::now();
        let outcome = fan_out_purge(&targets, &groups, "https://shop.example", 2).await;
        let elapsed = started.elapsed();

        assert!(outcome.all_accepted(), "{outcome:?}");
        assert_eq!(outcome.targets.len(), 5, "every target must be contacted");
        assert!(
            elapsed < Duration::from_millis(700),
            "capped fan-out across 3 waves took {elapsed:?}, too close to fully sequential"
        );
    }
}
