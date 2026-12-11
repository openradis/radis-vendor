//! The `VendorAdapter` seam: the one thing a vendor CDN adapter must
//! implement, and the one place `radis-vendor` lets a third party extend
//! it without a pull request against this repository — the same ethos as
//! delivery-profile §8.6 ("nothing here requires permission, registration,
//! or coordination").
//!
//! # Why this crate is separate from `radis-vendor` itself
//!
//! `radis-vendor-core` carries only the trait, the outcome types, and the
//! request shape. It has no HTTP server, no config format, no adapters —
//! those live in `radis-vendor`. Splitting them means an adapter author
//! can depend on this crate alone, implement `VendorAdapter` for their own
//! provider, and wire it into their own binary, without pulling in axum,
//! reqwest, or any of the bundled adapters they don't need. It also
//! means this crate's dependency graph is exactly one line:
//!
//! ```text
//! radis-vendor-core ──depends on──▶ radis-core     (Group, and nothing else)
//! ```
//!
//! # The dependency arrow, restated here on purpose
//!
//! `radis-vendor` (and this crate) depend on `radis-core` and `radis-http`.
//! The arrow **never** points the other way:
//!
//! ```text
//! radis-vendor(-core) ──depends on──▶ radis-core / radis-http     ✅
//! radis-edge / radis-sync / radis-check ──▶ radis-vendor(-core)    ❌ never
//! ```
//!
//! Delivery-profile §9 is explicit that "no compliant implementation
//! bundles a client for any vendor's control-plane API." That is precisely
//! why this trait — and everything that implements it — lives in a
//! separate, non-conformant repository, and why a future contributor
//! tempted to pull `VendorAdapter` (or any adapter) into `radis-edge`,
//! `radis-sync`, or `radis-check` should stop: doing so would make those
//! crates non-conformant too. If you find yourself reaching for that
//! import from inside `openradis`, the fix is to move the *caller*, not
//! this crate.
//!
//! # What a `204` can mean, and why most adapters may never say it
//!
//! Delivery-profile §5.3.1 defines `204 No Content` on the out-of-band
//! invalidation endpoint precisely: a consumer MUST have **applied** the
//! invalidation before it answers, such that the very next request it
//! serves cannot observe the pre-invalidation state. That is a statement
//! about synchronous confirmation, and most CDN purge APIs do not offer
//! one — they acknowledge receipt and apply the purge on their own
//! schedule, unobservable to the caller of the purge API itself.
//!
//! `radis-vendor` therefore does not pretend every adapter can honor that
//! fence. [`PurgeOutcome`], returned by [`VendorAdapter::purge`], **has no
//! `Confirmed` variant at all** — an adapter built against this trait
//! cannot report synchronous completion even if its author wanted it to,
//! because the type does not have a case for it. Only a provider that
//! documents a synchronous completion signal (as of this writing, only
//! CloudFront's `GetInvalidation` polling to `Completed`) additionally
//! implements [`ConfirmingVendorAdapter`], whose
//! [`purge_confirming`](ConfirmingVendorAdapter::purge_confirming) returns
//! the strictly richer [`ConfirmedPurgeOutcome`], the only outcome type
//! with a `Confirmed` case. This keeps the ordinary adapter path from
//! accidentally reporting completion. The enum and trait are public, so a
//! third-party implementer can still choose the confirming seam; honoring
//! its semantic contract remains a review and trust boundary, not a
//! visibility-enforced proof.
//!
//! `radis-vendor`'s own server uses [`ConfirmedPurgeOutcome::Confirmed`] as
//! the strongest per-target assurance it can report on
//! `/vendor/invalidate` (`provider_completed`, CloudFront only, and only
//! when an operator has opted a target into the bounded completion poll
//! that observes it) — see that crate's documentation for the full
//! contract. An earlier version of this crate additionally let a
//! confirming adapter impersonate the delivery profile's own `§5`
//! out-of-band endpoint on the strength of that same signal; it does not
//! anymore, because `GetInvalidation: Completed` means CloudFront finished
//! processing an invalidation *batch*, not that every representation in
//! the named RADIS group is actually fenced against being served stale —
//! see `docs/PROVIDER-TRUTH.md`'s reopening condition for what would have
//! to be true before that changes again.
//!
//! # No assurance vocabulary here
//!
//! [`PurgeOutcome`] and [`ConfirmedPurgeOutcome`] describe what happened at
//! the HTTP layer: dispatched, confirmed, refused, or unreachable. They do
//! not define words like "provable" or "guaranteed", and no adapter in
//! this project may claim either — those words describe a *stronger*
//! thing than an HTTP status code, and a sibling project (a receipt or
//! evidence system) owns the vocabulary for that, built by observing
//! outcomes like these rather than by this crate inventing its own.
//!
//! # Provider-key projection ([`provider_key`])
//!
//! A RADIS group's identity cannot always be sent to a vendor literally.
//! Cloudflare and CloudFront tags are case-insensitive and forbid spaces;
//! RADIS group names are case-sensitive and permit them. Sent as-is,
//! `Product:42` and `product:42` silently collapse to one vendor tag. The
//! [`provider_key`] module's [`ProviderKey::v1`] is a deterministic,
//! collision-resistant projection every adapter — bundled or third-party —
//! can use the same way, so identical RADIS semantics always produce
//! identical vendor tags across every provider. See that module's docs for
//! the exact definition and what it does and does not solve (it does not
//! touch a provider's own cardinality limit, such as CloudFront's 50 tags
//! per object).

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod provider_key;
pub use provider_key::ProviderKey;

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use radis_core::Group;

/// One purge request: the RADIS groups to invalidate, scoped to the URI
/// origin they belong to (mirrors delivery-profile §5.2.1's
/// `RADIS-Invalidation-Origin` — a purge is always about *some* origin's
/// groups, never ambient).
///
/// Borrowing rather than owning keeps a caller free to build this once per
/// inbound request without cloning the group list into every adapter it
/// might dispatch to.
///
/// Deliberately **not** `#[non_exhaustive]`: unlike the outcome types
/// below, this struct is built by ordinary callers (`radis-vendor`'s own
/// server, and any third-party embedder) on every request, and a field
/// addition here should be a visible, deliberate breaking change for
/// those call sites rather than something a struct-literal can silently
/// keep compiling around.
#[derive(Debug, Clone, Copy)]
pub struct PurgeRequest<'a> {
    /// The RADIS groups to purge, in the order the caller named them.
    pub groups: &'a [Group],
    /// The normalized URI origin (scheme, lowercase host, non-default port
    /// omitted) those groups belong to.
    pub origin: &'a str,
}

/// A boxed, `Send` future — what [`VendorAdapter::purge`] and
/// [`ConfirmingVendorAdapter::purge_confirming`] return.
///
/// This is the standard "object-safe async trait method" shape: it keeps
/// `dyn VendorAdapter` usable (`radis-vendor`'s server selects one
/// configured adapter at runtime and needs to hold it as a trait object)
/// without pulling in a proc-macro crate for four lines of boilerplate. An
/// implementer writes `Box::pin(async move { .. })` in the method body;
/// see [`VendorAdapter`]'s docs for a worked example.
pub type PurgeFuture<'a> = Pin<Box<dyn Future<Output = PurgeOutcome> + Send + 'a>>;

/// The confirming counterpart of [`PurgeFuture`], returned by
/// [`ConfirmingVendorAdapter::purge_confirming`].
pub type ConfirmedPurgeFuture<'a> =
    Pin<Box<dyn Future<Output = ConfirmedPurgeOutcome> + Send + 'a>>;

/// Why an adapter refused to report success, split along the one axis that
/// matters to a caller deciding how to respond: did the vendor ever see
/// this request?
///
/// This distinction exists because `radis-vendor`'s own HTTP surface
/// answers differently depending on which happened: a request this
/// adapter refused to send at all (for example, group names that would be
/// mangled by the vendor's tag syntax — see the `custom`/`cloudflare`/etc.
/// adapters' own docs for what "mangled" means at each vendor) is *this
/// software's* problem, distinct from a request the vendor actively
/// rejected (bad credentials, a malformed payload by the vendor's own
/// rules, a rate limit).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Rejection {
    /// This adapter never contacted the vendor: it determined, offline,
    /// that the request could not be honored faithfully (for example, a
    /// group name the vendor's tag syntax would mangle or truncate) and
    /// refused to send something and hope. See each adapter's module docs
    /// for its specific refusal rules.
    RefusedLocally {
        /// A human-readable explanation, safe to surface to an operator or
        /// log line. Never parsed by this crate; free text.
        reason: String,
    },
    /// The vendor was reached and it declined the request. `reason`
    /// carries whatever the vendor's API returned (status code, error
    /// body, or both) verbatim or summarized — never reworded into a
    /// stronger or weaker claim than the vendor actually made.
    RefusedByProvider {
        /// A human-readable explanation, safe to surface to an operator or
        /// log line. Never parsed by this crate; free text.
        reason: String,
    },
}

impl fmt::Display for Rejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RefusedLocally { reason } => write!(f, "refused locally: {reason}"),
            Self::RefusedByProvider { reason } => write!(f, "refused by provider: {reason}"),
        }
    }
}

/// The outcome of one [`VendorAdapter::purge`] attempt.
///
/// **There is no `Confirmed` variant.** That is the point: a type that
/// cannot represent synchronous confirmation cannot be used, by accident
/// or under deadline pressure, to claim it. A provider that can genuinely
/// confirm implements [`ConfirmingVendorAdapter`] instead, whose
/// [`ConfirmedPurgeOutcome`] is a strict superset of this type with
/// exactly one more case.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PurgeOutcome {
    /// The vendor accepted the purge request. This is **not** a claim that
    /// the purge has been applied anywhere — only that the vendor's API
    /// returned success for having received it. `provider_reference`
    /// carries whatever identifier the vendor's response offered for this
    /// specific request (a purge ID, a request ID), if any, so an operator
    /// can correlate this outcome with the vendor's own logs or dashboard.
    Accepted {
        /// Free-text detail about the acceptance, if the adapter has
        /// anything useful to add beyond "accepted" (for example, how many
        /// of the requested groups were actually sent — see each
        /// adapter's refusal rules).
        detail: Option<String>,
        /// An identifier the vendor's API returned for this request, if
        /// any.
        provider_reference: Option<String>,
    },
    /// The vendor accepted the purge request, and — distinctly from
    /// [`PurgeOutcome::Accepted`] — an **operator's own configuration**
    /// asserts that this specific endpoint applies purges synchronously.
    ///
    /// This is not something the adapter observed; it is a claim the
    /// operator made about a system this software cannot independently
    /// verify (this exists for the `custom` adapter's operator-defined
    /// endpoint — see its module docs). A caller building an evidence or
    /// receipt record from this outcome MUST record it as an operator
    /// claim, distinguishable from an outcome this software actually
    /// confirmed via [`ConfirmedPurgeOutcome::Confirmed`], and must never
    /// merge the two into one assurance level.
    AcceptedOperatorClaimedSynchronous {
        /// Free-text detail, as in [`PurgeOutcome::Accepted`].
        detail: Option<String>,
    },
    /// The request was refused — either by this adapter, before ever
    /// contacting the vendor, or by the vendor itself. See [`Rejection`].
    Rejected(Rejection),
    /// No usable acceptance outcome was established for the whole request:
    /// a timeout, connection/TLS failure, or an unreadable or unrecognized
    /// provider response. The provider may already have applied a purge.
    /// Multi-call adapters can have an accepted prefix; inspect the detail
    /// rather than interpreting this variant as "nothing happened".
    TransportFailed {
        /// A human-readable explanation, safe to surface to an operator or
        /// log line.
        reason: String,
    },
}

/// The outcome of one [`ConfirmingVendorAdapter::purge_confirming`]
/// attempt: a strict superset of [`PurgeOutcome`] with exactly one
/// additional case, [`ConfirmedPurgeOutcome::Confirmed`].
///
/// The enum is public, so Rust visibility does not prevent arbitrary code
/// from constructing a value. [`ConfirmingVendorAdapter`] is the semantic
/// contract this project uses to return it: implementations may promise
/// `Confirmed` only under that trait's documented observation rule.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConfirmedPurgeOutcome {
    /// See [`PurgeOutcome::Accepted`]. Reachable when the initial purge was
    /// accepted but completion was not observed within the bound (whether
    /// it remained pending or the follow-up observation itself failed).
    Accepted {
        /// Free-text detail, as in [`PurgeOutcome::Accepted`].
        detail: Option<String>,
        /// An identifier the vendor's API returned for this request, if
        /// any.
        provider_reference: Option<String>,
    },
    /// The vendor's own API reported its purge operation in a documented
    /// terminal completion state, observed directly by this adapter (for
    /// example, CloudFront's `GetInvalidation` returning `Completed`) —
    /// not inferred, not assumed from elapsed time, and not an operator
    /// configuration claim. This preserves the provider's scope; it is not
    /// independently observed cache behavior or a RADIS fence (contrast
    /// [`PurgeOutcome::AcceptedOperatorClaimedSynchronous`]).
    Confirmed {
        /// An identifier the vendor's API returned for this request, if
        /// any.
        provider_reference: Option<String>,
    },
    /// See [`PurgeOutcome::Rejected`].
    Rejected(Rejection),
    /// See [`PurgeOutcome::TransportFailed`].
    TransportFailed {
        /// A human-readable explanation, safe to surface to an operator or
        /// log line.
        reason: String,
    },
}

/// The seam every vendor adapter implements, and the one trait a third
/// party needs to write a new adapter for a provider this repository does
/// not bundle — entirely outside this repository, no pull request
/// required (delivery-profile §8.6's ethos, applied to this project).
///
/// # A minimal worked example
///
/// ```
/// use radis_vendor_core::{PurgeFuture, PurgeOutcome, PurgeRequest, Rejection, VendorAdapter};
///
/// /// An adapter for a made-up provider that always accepts.
/// struct AlwaysAccepts;
///
/// impl VendorAdapter for AlwaysAccepts {
///     fn name(&self) -> &'static str {
///         "always-accepts-example"
///     }
///
///     fn verified_against_real_account(&self) -> bool {
///         // Honest default for a doctest: this has never been run
///         // against a real account, so it must say so.
///         false
///     }
///
///     fn purge<'a>(&'a self, request: PurgeRequest<'a>) -> PurgeFuture<'a> {
///         Box::pin(async move {
///             if request.groups.is_empty() {
///                 return PurgeOutcome::Rejected(Rejection::RefusedLocally {
///                     reason: "no groups named".to_string(),
///                 });
///             }
///             PurgeOutcome::Accepted {
///                 detail: None,
///                 provider_reference: None,
///             }
///         })
///     }
/// }
/// ```
pub trait VendorAdapter: Send + Sync {
    /// A stable lowercase identifier displayed beside the configured target
    /// name in the bridge startup banner.
    fn name(&self) -> &'static str;

    /// Whether an authorized run against a real provider account is recorded
    /// in `docs/PROVIDER-TRUTH.md`. Loopback endpoints and provider fixtures
    /// qualify local behavior only.
    ///
    /// The bridge displays this status for each configured target at startup.
    fn verified_against_real_account(&self) -> bool;

    /// Attempt to purge `request.groups` at this vendor, scoped to
    /// `request.origin`. Must never contact the vendor with a group name
    /// the vendor's own syntax would mangle, truncate, or silently drop —
    /// refuse locally (`Rejection::RefusedLocally`) instead. See each
    /// adapter's module docs for its specific rule.
    fn purge<'a>(&'a self, request: PurgeRequest<'a>) -> PurgeFuture<'a>;
}

/// The strictly richer seam for a provider whose API exposes a documented
/// terminal completion state — as of this writing, only CloudFront, via
/// bounded polling of `GetInvalidation` to `Completed`. Provider operation
/// completion is not, by itself, the delivery profile's cache fence.
///
/// # Before implementing this trait
///
/// Ask the exact question `docs/PROVIDER-TRUTH.md` asks: **can this
/// provider tell us, synchronously, that the purge is already applied?**
/// If the honest answer is "it acknowledges receipt, and that's all" —
/// which is true of nearly every CDN purge API in production today —
/// implement only [`VendorAdapter`]. Implementing this trait for a
/// provider that cannot back it would let callers record a false
/// `provider_completed` observation. `radis-vendor` deliberately exposes
/// no delivery-profile `§5` fence endpoint; even a genuine provider
/// completion signal is narrower than that fence.
pub trait ConfirmingVendorAdapter: VendorAdapter {
    /// Attempt to purge `request.groups` at this vendor, and — unlike
    /// [`VendorAdapter::purge`] — wait, bounded by `await_completed`, for
    /// the vendor's own API to report its purge operation completed.
    ///
    /// Must return [`ConfirmedPurgeOutcome::Confirmed`] only when this
    /// adapter directly observed the vendor's own completion signal
    /// within `await_completed`; on timeout, on any other outcome, or on
    /// a provider response that is merely "in progress", it must return
    /// [`ConfirmedPurgeOutcome::Accepted`] (or a failure/rejection
    /// variant) instead — never infer completion from elapsed time alone.
    fn purge_confirming<'a>(
        &'a self,
        request: PurgeRequest<'a>,
        await_completed: Duration,
    ) -> ConfirmedPurgeFuture<'a>;
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- Rejection is an honest two-case type, not a free-text blob ----

    #[test]
    fn rejection_distinguishes_refused_locally_from_refused_by_provider() {
        let local = Rejection::RefusedLocally {
            reason: "space in group name".to_string(),
        };
        let remote = Rejection::RefusedByProvider {
            reason: "401 from vendor".to_string(),
        };
        assert_ne!(local, remote);
        assert!(local.to_string().starts_with("refused locally"));
        assert!(remote.to_string().starts_with("refused by provider"));
    }

    // ---- A minimal adapter compiles and runs against the trait as
    // documented, proving the doctest's shape is not accidentally stale. --

    struct AlwaysAccepts;

    impl VendorAdapter for AlwaysAccepts {
        fn name(&self) -> &'static str {
            "always-accepts-test"
        }

        fn verified_against_real_account(&self) -> bool {
            false
        }

        fn purge<'a>(&'a self, request: PurgeRequest<'a>) -> PurgeFuture<'a> {
            Box::pin(async move {
                if request.groups.is_empty() {
                    return PurgeOutcome::Rejected(Rejection::RefusedLocally {
                        reason: "no groups named".to_string(),
                    });
                }
                PurgeOutcome::Accepted {
                    detail: None,
                    provider_reference: None,
                }
            })
        }
    }

    #[tokio::test]
    async fn a_third_party_adapter_implements_the_trait_without_this_crates_cooperation() {
        let adapter = AlwaysAccepts;
        let group = Group::new("article:42").unwrap();
        let outcome = adapter
            .purge(PurgeRequest {
                groups: &[group],
                origin: "https://shop.example",
            })
            .await;
        assert_eq!(
            outcome,
            PurgeOutcome::Accepted {
                detail: None,
                provider_reference: None
            }
        );
    }

    #[tokio::test]
    async fn a_non_confirming_adapter_used_as_a_trait_object_still_type_checks() {
        // The whole reason PurgeFuture/ConfirmedPurgeFuture exist: this
        // must compile without an async-trait macro dependency.
        let adapter: Box<dyn VendorAdapter> = Box::new(AlwaysAccepts);
        let group = Group::new("article:42").unwrap();
        let outcome = adapter
            .purge(PurgeRequest {
                groups: &[group],
                origin: "https://shop.example",
            })
            .await;
        assert!(matches!(outcome, PurgeOutcome::Accepted { .. }));
    }
}
