# What each provider can honestly acknowledge

**This document is the directing constraint for every adapter in this
repository. Read it before writing adapter code, and change it before
changing an adapter's behavior — not afterwards.**

The original adapter facts below were verified against vendor documentation
on 2026-08-25. The separately dated additional-provider assessment records
its October 2026 review. Each section cites its evidence. Where a fact could not be
verified, it says so rather than guessing. An adapter that claims more
than its row here is a defect of the most serious kind this project has,
because the entire reason `radis-vendor` exists is that these providers
differ and nobody writes the differences down.

---

## Why this repository does not expose the delivery profile's §5 endpoint, at all, anymore

The RADIS delivery profile defines `204 No Content` on the §5 out-of-band
invalidation endpoint to mean something exact (§5.3.1):

> Before a consumer sends `204`, it MUST have **applied** the
> invalidation to its own stored responses, such that the effect is
> observable on the next request that consumer serves.

An earlier version of this project exposed `POST
/.well-known/radis/invalidate` — the delivery profile's own §5 endpoint —
whenever every configured target could back a `204`: CloudFront with a
bounded `GetInvalidation` poll to `Completed`, or a `custom` target whose
operator declared their endpoint synchronous. **That capability has been
removed.** `radis-vendor` now exposes exactly one HTTP contract, `POST
/vendor/invalidate` (see `README.md` for its full shape), and never
routes the delivery profile's own out-of-band endpoint at all — a request
to `/.well-known/radis/invalidate` gets an ordinary `404` from every
`radis-vendor` process, unconditionally, regardless of what is configured.

### Why: `GetInvalidation: Completed` is not §5.3.1's fence

CloudFront's `GetInvalidation` reaching `Completed` means the
`CreateInvalidation` *batch* finished processing. It does **not** mean
every representation the RADIS group identified is now fenced against
being served stale, and the gap is not a corner case:

- **Tag invalidation is opt-in per distribution.** A distribution must
  carry a `CacheTagConfig` naming the header the origin uses; "distributions
  without this configuration ignore cache tag headers from the origin."
  `CreateInvalidation("#foo")` against such a distribution still reaches
  `Completed` — the batch itself is real work that finishes — while
  matching nothing at the edge, because the *declaration* side failed
  silently, invisibly to `GetInvalidation`.
- **CloudFront stores at most 50 tags per cached object**, "additional
  tags beyond the limit are not stored." An object that already carried 50
  tags before this purge silently never received this one, and
  `GetInvalidation` reports `Completed` regardless — it has no way to know,
  and therefore no way to tell this adapter.

So a `204` built on `GetInvalidation: Completed` alone is a claim this
software cannot actually back, no matter how faithfully it polls. §5.3.1's
promise is strictly stronger: *no stored response in the named group may
be served without successful revalidation.* Confusing "the batch finished"
with "the fence holds" is exactly the kind of defect this document exists
to prevent adapters from committing.

### The evidence that settled it

`radis-evidence`, the sibling project that turns outcomes like these into
a receipt, already maps a `radis-vendor` `Confirmed` outcome to
`provider_completed` and explicitly refuses to let anything reported by
`radis-vendor` reach `fence_acknowledged` — the vocabulary it reserves for
a genuine §5.3.1 fence. Two components of the same ecosystem disagreed
about the same fact — whether `radis-vendor` could honestly impersonate a
RADIS consumer — and the stricter one was right. This repository no longer
disagrees with it.

### What is kept, deliberately

The mechanism behind that old `204` is real and still here, doing real
work — only the impersonation of a RADIS consumer is gone:

- `ConfirmingVendorAdapter`, `ConfirmedPurgeOutcome::Confirmed`, and
  CloudFront's bounded poll to `Completed` all still exist, unchanged in
  mechanism. `[targets.cloudfront] completion_await_secs` (renamed from
  `fence_await_secs` — it was never a fence bound, it is a completion-poll
  bound) still drives it. When it observes `Completed` within the bound,
  `POST /vendor/invalidate` names that target's status
  `provider_completed` instead of a bare `accepted` — the strongest
  per-target assurance any provider in this table offers, reported as
  exactly that and nothing stronger.
- `custom`'s `operator_declares_synchronous` still exists and still labels
  a successful purge `PurgeOutcome::AcceptedOperatorClaimedSynchronous`
  (status `accepted_operator_claimed_synchronous` in the response body) —
  an operator's own claim about their endpoint is still worth recording
  distinctly, it simply no longer opens a second HTTP route on the
  strength of it.

**A process fans one purge out to a *list* of targets, not one adapter.**
`radis-vendor` runs a list of `[[targets]]`, each a name plus one adapter
kind and its settings — an operator running Cloudflare and Fastly
together configures two targets, and `POST /vendor/invalidate` fans out to
both, concurrently, reporting each target's own outcome without blending
them (see `crates/radis-vendor/src/fanout.rs`). Because there is no longer
a second endpoint whose *existence* depends on every target's capability
matching, there is also no more mixed-capability startup error: each
target's outcome (`accepted`, `provider_completed`,
`accepted_operator_claimed_synchronous`, a rejection, or a transport
failure) is reported on its own terms, independent of what any other
configured target can do.

### The reopening condition

A future `radis-vendor` deployment could honestly expose a real §5
endpoint again — but only by a fundamentally different route than the one
removed here: **`radis-check` proving the claim against the whole
configured deployment, end to end**, not by this software inferring more
from a single vendor API's completion signal. `radis-check` imports no
RADIS crate at all (see "Two consequences outside this repository" below)
and is the only component in this ecosystem positioned to observe an
actual edge response and confirm the invalidation is honored there — which
is what §5.3.1 actually requires. Until that exists, `GetInvalidation:
Completed` stays what it has always honestly been: `provider_completed`,
not `fence_acknowledged`.

---

## The table

`/vendor/invalidate` is `radis-vendor`'s only contract, and exists for
every adapter (see above): its success response is always `202`, never a
claim of application. On a process fanning out to more than one target,
`202` requires *every* configured target to have accepted (see "A process
fans one purge out to a list of targets" above); a single-target process
sees the identical rule with a list of one. The `Strongest honest
assurance` column below is what a given provider's own target can cause
`/vendor/invalidate`'s response body to report for it, per the section
above — never a second HTTP endpoint.

| Provider | Purge mechanism | Synchronously applied? | `/vendor/invalidate` on success | Strongest honest assurance | Provider-key projection |
| --- | --- | --- | --- | --- | --- |
| **RADIS consumer** | §5 endpoint | **Yes, by definition** | n/a — this is `radis-sync`'s own target shape, not a `radis-vendor` adapter | `fence_acknowledged` | n/a |
| **CloudFront** | `CreateInvalidation` with `#tag` paths; `GetInvalidation` polls status | Not immediately — but reaches a terminal `Completed`, observed by an opt-in bounded poll | `202` | `provider_completed` when `completion_await_secs` is configured **and** the poll observes `Completed` in time; `accepted` otherwise | `project_group_keys` (opt-in, default off) |
| **Cloudflare** | `POST .../purge_cache` with `tags` | No — acknowledges receipt | `202` | `accepted`; `provider_recorded` where cache-purge audit logs are available | `project_group_keys` (opt-in, default off) |
| **Fastly** | `POST /service/{id}/purge/{key}` | No — acknowledges receipt | `202` | `accepted` | not offered — see below |
| **Akamai** | Fast Purge (CCU) API | **Unverified** — see below | `202` | `accepted` until verified | not offered — see below |
| **bunny.net** | Pull Zone `POST .../purgeCache` with one `CacheTag` | Not established; numeric provider `204` is not a RADIS fence | `202` | `accepted` | ProviderKey v1 required, origin-scoped |
| **Myra Security** | Domain `PUT .../cache-clear`, one explicit nonrecursive resource | Not established; no completion polling implemented | `202` | `accepted` | Explicit complete group-to-resource map; no tag projection |
| **Custom** | Operator-defined HTTP endpoint | Operator-declared | `202` | `accepted`, or `accepted_operator_claimed_synchronous` when `operator_declares_synchronous = true` (an operator's own claim, never inferred) | n/a — no vendor tag syntax to project against |

---

## Purge, soft invalidation and the RADIS reuse fence

Operation semantics and evidence strength are separate questions. A receipt
says which operation was accepted; it does not establish what objects were
matched, what stale-serving policy applies, or that every location has converged.

Documentation checked 2026-11-26; this is not live-provider verification:

| Adapter | Operation actually sent | Stale-reuse distinction |
| --- | --- | --- |
| Cloudflare | `POST .../purge_cache` | The adapter does not call the separate `invalidate_cache` API. That soft-invalidation operation can serve invalidated bytes while revalidating or during origin failure. |
| Fastly | Surrogate-key purge without `Fastly-Soft-Purge` | The adapter does not request Fastly's opt-in soft purge. |
| Akamai | `/ccu/v3/invalidate/tag/production` | This is **invalidate**, not delete. Akamai can serve stale content after invalidation during an origin outage when the property is configured to do so. |

[Cloudflare introduced its separate API on September 28, 2026](https://developers.cloudflare.com/changelog/post/2026-09-28-cache-invalidation/).
Its [current guide](https://developers.cloudflare.com/cache/guides/invalidate-cache/)
describes the stale-serving behavior. See also
[Fastly soft purge](https://www.fastly.com/documentation/guides/full-site-delivery/purging/soft-purges/)
and [Akamai invalidate versus delete](https://techdocs.akamai.com/purge-cache/docs/purge-methods).

Do not replace an adapter's operation solely because the provider calls another
operation "invalidation." Review the stale-serving and configuration consequences
first. Akamai's existing operation is intentionally reported only as provider
acceptance. The bridge reports HTTP 202 after every target accepts. Applied
invalidation at a consumer has its own acknowledgment and reuse rules. RADIS strict invalidation permits retained bytes only after
successful validation; it does not require physical deletion. Even a hard purge
can refill old content if an upstream application cache or replica is stale.

## Per-provider detail

### CloudFront — the only one that can reach `provider_completed`

Verified 2026-08-25 against
`docs.aws.amazon.com/AmazonCloudFront/latest/DeveloperGuide/invalidation-by-tags.html`.

CloudFront gained tag invalidation, and it is genuinely different from the
others:

- **Opt-in.** A distribution must carry a `CacheTagConfig` naming the
  response header the origin uses. "Distributions without this
  configuration ignore cache tag headers from the origin." An adapter
  MUST NOT assume it is enabled, and should say so when a purge silently
  matches nothing.
- **The header name is operator-chosen**, not fixed — unlike
  `Cache-Tag`, `Surrogate-Key` and `xkey`. This is the only provider
  whose tag header name is configuration rather than a constant, and it
  has a consequence for §3.3.5 noted at the bottom of this document.
- **Invalidation uses the `#` prefix** in the `Paths` parameter:
  `--paths "#product:electronics"`. Multiple tags are OR logic. Tags and
  paths may be mixed in one batch.
- **`GetInvalidation` polls status**, so a terminal state is observable.
  This is what lets CloudFront reach `provider_completed` when nothing
  else can.
- **Tag constraints:** ASCII visible characters 33–126; no control
  characters, **no spaces, no commas**; **case-insensitive**; maximum 256
  characters per tag; maximum 50 tags per object, and "additional tags
  beyond the limit are not stored."

**Adapter shape.** By default, `/vendor/invalidate` answers `202` once
`CreateInvalidation` is accepted — it never blocks on polling. An operator
who sets `[targets.cloudfront] completion_await_secs > 0` opts this
target into a bounded `GetInvalidation` poll instead (a poll to
`Completed` can take minutes, so this is opt-in, not default, and paid for
only by the operator who wants it): `/vendor/invalidate` then blocks, for
this target only, up to that bound, and reports this target's status as
`provider_completed` if the poll actually observed `Completed` in time,
or plain `accepted` on timeout or `InProgress`. Never report
`provider_completed` on anything but an observed `Completed` — see "Why
this repository does not expose the delivery profile's §5 endpoint"
above for why even that observation is not the delivery profile's own §5
fence.

**Provider-key projection.** `[targets.cloudfront] project_group_keys =
true` sends `radis_vendor_core::ProviderKey::v1(origin, group)` — a fixed
66-character lowercase-hex string — for every tag instead of the literal
RADIS group name, so the case-insensitivity and space prohibition above
never cause a refusal or a silent case collision. It does not raise the
50-tags-per-object declaration cap. Producers enforce that independently;
the adapter bounds each purge submission to 100 tags locally, without confusing
that request bound with object membership. Default
`false` — see `crates/radis-vendor/src/config.rs`'s module docs for why.

### Cloudflare — receipt, not completion

Verified 2026-08-25 against `developers.cloudflare.com/cache/how-to/purge-cache/`
and `.../purge-by-tags/`.

- **Purge by cache-tag is available on all plans** — Free, Pro, Business
  and Enterprise. This is worth stating because it is better than this
  project previously assumed: `future.html`'s vendor-adapter entry hedges
  that "tag-based purge is reported to be plan-gated at some providers",
  and for Cloudflare that hedge is now verified as not applying. Rate
  limits differ by plan; availability does not.
- **Tag constraints:** "Spaces are not allowed in cache-tags"; printable
  ASCII only; **case-insensitive** ("`Tag1` and `tag1` are considered the
  same"); 16 KB aggregate header, roughly 1,000 unique tags; 1,024
  characters per tag in an API purge call.
- **No completion signal.** The API acknowledges the request. There is no
  documented way to observe that the purge has been applied everywhere.
- **Audit logs for cache-purge events exist**, which is what can raise an
  attempt from `accepted` to `provider_recorded` — but that is a
  *separate observation*, made later, against a different API. The
  adapter must not conflate the two.

**Adapter shape.** `/vendor/invalidate` records `accepted`. Leave
`provider_recorded` to a separate, explicitly-later reconciliation step,
never inferred at purge time.

**Provider-key projection.** `[targets.cloudflare] project_group_keys =
true` sends `radis_vendor_core::ProviderKey::v1(origin, group)` for every
tag instead of the literal RADIS group name — the same mechanism
CloudFront's adapter offers, for the identical reason (Cloudflare's own
case-insensitivity and space prohibition above). Default `false`.

### Fastly — the clearest demonstration of why this project exists

Verified 2026-08-25 against
`fastly.com/documentation/reference/http/http-headers/Surrogate-Key/`
and the purging guide.

- **Surrogate-key purge acknowledges receipt.** No completion signal.
- **Fastly's own documentation states that surrogate-key purges are not
  recorded by default**, and that there is no built-in way to log them.
- **Size behavior is silently lossy**: individual keys are limited to
  1024 bytes and the whole `Surrogate-Key` header to 16,384 bytes, and
  "if either of these limits are reached while parsing a `Surrogate-Key`
  header, the key currently being parsed and all keys following it within
  the same header will be ignored." An adapter that lets a caller exceed
  this without warning is participating in silent data loss.
- **Surrogate keys are case-sensitive.** Preserve exact spelling when
  emitting and purging keys. [Fastly’s guide](https://www.fastly.com/documentation/guides/full-site-delivery/purging/working-with-surrogate-keys/)
  checked 11 December 2026.

The bridge records HTTP acknowledgment as `accepted`. It sends one
request per key. Fastly also documents a [separate bulk operation](https://www.fastly.com/documentation/reference/api/purging/).
No case-folding projection is needed. The operator must namespace keys
for applications sharing a service and enforce declaration limits.

The purge adapter also refuses the complete batch if a key is `.` or `..`: URL
parsers normalize those path segments. This is an API-path constraint beyond
surrogate-header compatibility. Backslashes are percent-encoded to preserve
a single key segment. These cases are checked locally, not against Fastly.

### Akamai — unverified, and shipping as unverified

Akamai's Fast Purge (CCU) API uses EdgeGrid request signing, and its
semantics, account configuration and completion reporting are more
involved than the others. **None of it has been verified against a real
account by this project.**

The adapter ships with its constraints marked unverified in code and in
documentation. Fast Purge has no documented completion signal, so
`/vendor/invalidate` records `accepted` only. It stays that way until
somebody runs it against a real Akamai contract and updates this row with
a date and a citation. Guessing here would be worse than having no
adapter. No provider-key projection is offered here either, for the same
reason as Fastly: this project does not add a knob to an adapter whose
underlying constraints have not even been verified yet.

### Migrating existing tags to ProviderKey v1

Changing `project_group_keys` changes the purge selector namespace; it does not
retag cached objects. A projected purge can be accepted while matching none of
the objects still carrying literal tags. The origin emitter and delivery worker
must use the same normalized URI origin and projection version.

Choose an explicit transition for each provider scope:

- **Reset and refill:** quiesce affected writes and cache fills, settle queued
  delivery, and remove the old-tagged entries using their old selectors or an
  explicitly authorized scope reset. Account for in-flight fills and every
  configured cache tier. Deploy matching emission/purge mappings, then refill
  with full responses before resuming normal traffic. A changed configuration
  alone, or a `304` that leaves tag metadata unchanged, is not a reset.
- **Overlap:** while old entries or old emitters remain, deliver mutations to
  both the old and projected selector sets, including queued/replayed events.
  If dual emission is used, verify each provider's per-object tag count and
  header-size limits for the combined declaration. Retain the old mapping until
  old entries cannot be reused in any relevant tier, including stale windows;
  elapsed freshness TTL alone may not establish that. If that lifetime is
  unknown, use an explicit reset instead of assuming the transition is complete.

The bridge does not automate either transition. Inventory all purge call sites
and persisted intents, keep a rollback plan that also covers both namespaces,
and check affected/unaffected bodies before and after mutations. Acceptance or
completion records alone do not prove that migration matched the right objects.

On CloudFront, changing the configured **header name** also changes which
stored tags CloudFront can address. Returning both names at the origin lets
either configuration read newly fetched responses. Invalidate the old tags or
affected paths before switching the distribution to the new name. Coordinate
concurrent fills. If entries could have been refilled under the old name,
cover them with a path invalidation after the new configuration deploys.
Verify a newly tagged object responds to invalidation. Sending the
old selector after the header switch cannot reach entries tagged under the
previous header. [AWS migration guidance](https://docs.aws.amazon.com/AmazonCloudFront/latest/DeveloperGuide/invalidation-specifying-tags.html)

### Checked origin projection for application emitters

Use `radis_vendor::adapters::provider_key(origin, &group)` when computing projected
tags from application configuration. It validates and normalizes the origin
before applying the unchanged ProviderKey v1 algorithm. Equivalent default-port
and host-case spellings therefore produce the same key. The low-level
`radis_vendor_core::ProviderKey::v1` retains its documented normalized-input
precondition for callers that already hold that representation. Neither helper
checks a provider's response-tag count, aggregate header size or serialization
rules; keep those checks at the provider-specific emission boundary.


### bunny.net — origin-scoped tags, acceptance only

The [Rust guide](https://openradis.org/vendor-bunny.html) uses the same
`adapters::bunny::response_tag` helper for origin emission and purge projection.
This keeps origin normalization and typed-group identity aligned. The initial
response mapping supports one dependency per representation; a mutation may
name several groups. Mandatory projection is an implementation choice that
avoids provider wildcard syntax and keeps origins separate, not a claim about
Bunny's undocumented multi-tag grammar or case behavior.

The adapter pins a Pull Zone, requires the operator's Perma-Cache-off assertion,
and sends an `AccessKey`-authenticated exact-tag request. Empty/oversized batches
fail before dispatch. The [API](https://bunny.net/docs/api-reference/core/pull-zone/purge-cache)
204 becomes only `accepted`; no completion endpoint is polled. Account-wide
rate limits still require coordination outside the per-adapter serial queue.
Test scope, origin tags, affected/unaffected next reads and recovery against
the actual account before treating the integration as verified.

### Myra Security — explicit resource selection, acceptance only

The [Rust guide](https://openradis.org/vendor-myra.html) pins one default-port
HTTPS FQDN and domain ID and supplies the full static group-to-path map. Myra's
resource syntax is a provider pattern language; this implementation narrows it
to validated literal nonrecursive paths. Missing mappings and an excessive
union of resources refuse the whole target batch before any network request.
Query, variant and sibling-path matching remain live-integration checks, not
properties the local stub can establish.

The [documented bearer-token API](https://docs.myracloud.com/en/api/general/getting-access-to-the-myra-api/authentication-using-bearer-tokens/request-to-the-api-using-a-bearer-token/)
is used directly. A documented status-only 200 can be accepted; a nonempty
body must decode as a JSON object with `error` absent or false. Echoed
paths are not checked. Keep individual requests because the [Myra SDK](https://github.com/Myra-Security-GmbH/myrasec-go/blob/85eb8e28d5061ce554894c1d76df1f04d1411af9/cacheclear.go#L37-L45)
describes ambiguous per-path outcomes for bulk clearing. Credentials and raw provider bodies are not
included in the diagnostic. There is no automatic token refresh, dynamic reverse
index, completion poll or claim of a RADIS reuse fence. Record every attempted
resource and any accepted prefix before deciding how to recover.

### Custom — the escape hatch, deliberately capped

Purge-by-tag against an operator-defined HTTP endpoint with pluggable
auth. It exists so an internal cache, or a CDN this repository does not
support, works without anyone needing a pull request — the same reason
delivery-profile §8.6 says implementing the profile requires no
permission.

`/vendor/invalidate` records `accepted` **by default**. An operator may
set `operator_declares_synchronous = true`, and if they do, a successful
purge is instead reported as `accepted_operator_claimed_synchronous` in
the response body — an operator's own claim about their endpoint, never
an observation by this software, and never presented as a second HTTP
route the way an earlier version of this project did (see "Why this
repository does not expose the delivery profile's §5 endpoint" above).
The distinction must survive into whatever evidence record a caller
builds from the response.

There is no vendor tag syntax here to project against (unlike
Cloudflare's and CloudFront's own documented tag alphabets above), so
`custom` offers no `project_group_keys` — the operator's own endpoint
already accepts whatever RADIS group names this software sends it,
unmodified.

---

## Two consequences outside this repository

**1. `radis-vendor` is not a conformant implementation, deliberately.**
Delivery-profile §9 says "no compliant implementation bundles a client
for any vendor's control-plane API." That is precisely why this
repository exists as a separate, non-conformant tool, and why
`radis-edge`, `radis-sync` and `radis-check` must never depend on it. The
dependency arrow points one way only:

```
radis-vendor ──depends on──▶ radis-core / radis-http     ✅
radis-edge / radis-sync / radis-check ──▶ radis-vendor    ❌ never
```

`radis-check` additionally imports no RADIS crate at all, by design, and
that must not change.

**2. §3.3.5 has a gap this work uncovered.** The profile defines
vendor-compatible emission for `Cache-Tag` (Cloudflare), `Surrogate-Key`
(Fastly) and `xkey` (Varnish). It has **no CloudFront profile**, and
CloudFront's tag support is real, comma-separated, case-insensitive,
capped at 256 characters and 50 tags, and — uniquely — carried on an
**operator-configured header name**, which does not fit the current
fixed-header-name shape of `Compatibility`.

That is a genuine spec finding, not a `radis-vendor` concern, and it is
recorded here so it is not lost. It is **not** being fixed as a side
effect of building adapters: it needs a normative decision, new emission
vectors and a new artifact digest, through the process in
`docs/GOVERNANCE.md`.

---

## Contributor interoperability

The [provider participation board](providers/README.md) records implementation and live evidence separately. It links the shared four-route experiment, five provider briefs, and local examples for operators bringing their own endpoint. These examples are outside the bundled adapter configuration.

## Verification status

An adapter is only as trustworthy as the account it was tested against.
Each adapter records its status in code and in `README.md`:

| Adapter | Verified against a real account | Date |
| --- | --- | --- |
| Native reference edge | Local consumer behavior. It has no vendor account. | 2026-11-26 (loopback) |
| cloudflare | No — awaiting an account | — |
| cloudfront | No — awaiting an account. SigV4 signing is implemented and unit-tested; `CreateInvalidation`/`GetInvalidation` have never been called for real. | — |
| fastly | No — awaiting an account | — |
| bunny | No — local protocol stubs only | — |
| myra | No — local protocol stubs only | — |
| akamai | No — awaiting a contract. **Signing algorithm verified against Akamai's documentation**; the endpoint's behavior, error taxonomy and any completion signal are not. | 2026-08-25 (algorithm only) |
| custom | No provider account was exercised. The generic receiver has local protocol evidence. | 2026-11-26 (loopback) |

**Documentation-derived is not verified.** An adapter written from a
vendor's documentation and never run against that vendor is exactly as
trustworthy as the documentation, which is to say: usually right,
occasionally stale, and never a substitute for a live call. No public
material may describe an unverified adapter as working.


## Additional provider assessment — 9 October 2026

Bunny and Myra now have experimental adapters tested against local stubs.
The maintainer reports that IONOS Cloud Customer Care described no customer selective purge for Cloud CDN distributions in its October 9 reply. No live-provider verification is claimed. The [provider listing](https://openradis.org/adopt.html#compatibility)
contains complete Rust integration guides for Myra Security and bunny.net,
and a separate product assessment for IONOS.

| Provider | Verified API surface | Connector decision |
| --- | --- | --- |
| IONOS Cloud CDN | The reviewed [API inventory](https://docs.ionos.com/sdk-go-bundle/sdks/cdn) describes distribution management. The maintainer reports an October 9 reply stating that customer selective purge is unavailable. | An engineering referral is a possible follow-up after publication. Distribution deletion is a management operation. |
| Myra Security | [Cache clearing](https://docs.myracloud.com/en/api/myra-app-api/api-endpoints/clear-cache/clearing-the-cache-of-a-domain-or-subdomain/) selects domain/resource patterns. | Implemented with an explicit group-to-resource map and [documented bearer tokens](https://docs.myracloud.com/en/api/general/getting-access-to-the-myra-api/authentication-using-bearer-tokens/request-to-the-api-using-a-bearer-token/); no custom signer. |
| bunny.net | [Tag purge](https://bunny.net/docs/api-reference/core/pull-zone/purge-cache) accepts a `CacheTag` for a Pull Zone. | Implemented with mandatory origin-scoped ProviderKey v1 projection; verify declaration limits and configuration separately from API acknowledgment. |

IONOS web hosting's [Cloudflare-powered CDN](https://www.ionos.com/help/hosting/content-delivery-network-cdn/what-is-the-ionos-cdn/)
is a different product from IONOS Cloud CDN; it does not imply direct access to
Cloudflare's zone credentials or tag purge entitlement.

For bunny, the [purge documentation](https://bunny.net/docs/cdn/purge-cache)
excludes tag purging with Perma-Cache. Provider limits must be enforced before
emission. The adapter never turns an empty tag into a whole-zone purge,
accepts no wildcard selectors, and does not promote the provider's numeric `204`
into a RADIS acknowledgment. The guide's one-dependency Rust example is a
locally compiled emission demonstration; the bridge is locally stub-tested.

For Myra, arbitrary RADIS group names are not URL patterns. The connector requires
an explicit, complete reverse index from groups to affected resources and
variants. No missing selector may silently widen a purge. A successful provider
response establishes only the provider's documented outcome; propagation and
in-flight fencing require separate evidence. The generic `custom` adapter's
group envelope is not the Myra request schema.

The initial Myra connector accepts only nonrecursive literal resource paths for
one default-port HTTPS origin, with a static group map. It uses the documented
HTTP 200 response, rejects explicit JSON error envelopes and malformed nonempty
responses, and treats success as acceptance only. The initial bunny declaration
mapping supports one dependency per response; multi-tag serialization is not
claimed. Both stop after a failed selector, return partial receipts, reject
unmapped/wrong-origin requests before dispatch, bound batch duration, and leave
retry scheduling to the durable caller. Their process client disables redirects
and automatic retries. Locally tested behavior is not provider propagation or
fencing evidence.


### Integration-depth check — 9 October 2026

The Bunny/Myra guides now include the same six operational stages as the other
implemented CDN guides. Their exact Rust manifests/features, header examples,
TOML and manual bridge request fields are checked locally. Router-to-adapter
stub tests exercise typed events, incoming authentication and origin scope,
Bunny emission/purge key equality, Myra complete-map refusal, the 32-selector
boundary, deduplication, partial throttling, redirect rejection and queued
cancellation. These checks do not establish provider-side selector matching or
live propagation. Myra sibling-path/query/variant behavior and Bunny multi-tag
serialization remain explicit deployment boundaries.

Acceptance receipts carry provider selectors, not a completion guarantee. The
outer bridge `Retry-After: 1` cannot override provider cooldown instructions.
No durable delivery worker is supplied by this adapter process. Operational
rollout requires recorded affected/unaffected reads and recovery in a dedicated
account scope; no verification-table status changes on the strength of stubs.


### 9 October 2026 — declaration limits versus purge batches

Fastly validates every key before sending one purge per key; the 16 KB origin
response header limit does not constrain a purge's union of keys across objects.
Cloudflare similarly checks each tag, with the documented 100-operation API
request limit applied before any dispatch. CloudFront accepts up to 100 selectors
per submission as an explicit local adapter bound; AWS's 50-tags-per-object
limit still applies to origin declarations. Neither adapter silently truncates,
chunks, retries, or broadens an event. Callers must partition larger events and
track their outcomes. Provider account/concurrency quotas can still reject calls.

Akamai signing is now checked against three published official EdgeGrid known
answers (simple GET, query GET and short POST), with source revision and license
in the crate's test fixtures. A mutation removing a signed field separator passes
the older structural tests and fails these independent vectors. This is local
algorithm evidence, not authenticated provider-account verification.
