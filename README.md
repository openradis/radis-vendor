# radis-vendor

> **Experimental / unreleased.** Source for inspection and local experiments;
> there is no stable tag or published crate yet, and no CDN
> adapter has been verified against a live vendor account.

Translates [RADIS](https://github.com/openradis/radis-spec) delivery-profile
out-of-band invalidation intent into vendor CDN purge calls: Cloudflare,
Fastly, CloudFront, Akamai, bunny.net, Myra Security, and an operator-configured
`custom` endpoint.

## Building experimental sources

In the monorepo, build from the workspace root with
`cargo build --locked -p radis-vendor`. This does not verify a registry install.
The standalone manifest names versioned `radis-core` and `radis-http`
dependencies. Until those versions are published, supply explicit Cargo patch
overrides pointing to reviewed SDK source checkouts; merely placing repositories
next to each other does not override registry dependencies. Record both source
SHAs and the verification lockfile. This is source verification, not a claim of
a stable vendor crate installation.


Production HTTP clients disable redirects, including with mTLS. A redirect
response does not establish purge acceptance. Library users supplying a custom
`reqwest::Client` must also disable redirects: adapters reject a changed final
URL, but that check happens after a caller-configured redirect has already been
followed and cannot detect a chain returning to its original URL.


## This is deliberately not a conformant RADIS implementation

The [RADIS delivery profile](https://github.com/openradis/radis-spec/blob/main/spec/delivery-profile.md)
§9 says: **"no compliant implementation bundles a client for any vendor's
control-plane API."** `radis-vendor` is exactly that client, with seven
adapter kinds. It cannot be, and does not try to be, part of a conformant
RADIS implementation. It exists in its own repository, with its own
release cadence, so that the reference consumer (`radis-edge`), fan-out
utility (`radis-sync`) and behavioral checker (`radis-check`) never have to depend on it —
see [Dependency direction](#dependency-direction) below.

Delivery-profile §3.3.5 already defines vendor-compatible tag *emission*:
a response can carry `Cache-Tag`, `Surrogate-Key`, or `xkey` alongside
`Cache-Groups`, so the declaration of what depends on what already reaches
a CDN. What §9 explicitly refuses to define is the other half —
*invalidation* — because that requires holding vendor credentials and
speaking a vendor's proprietary purge API, and a portable delivery
contract shouldn't have to know different vendors' opinions about
that. `radis-vendor` is that missing half, kept separate on purpose.

## One process, many targets

A `radis-vendor` process is configured with a **list** of targets
(`[[targets]]`), each an operator-chosen name plus one adapter kind and its
settings — the same shape the old single `[adapter]` table had, just
repeated per target:

```toml
[[targets]]
name = "cloudflare-main"
kind = "cloudflare"

[targets.cloudflare]
zone_id = "..."
api_token_env = "CLOUDFLARE_TOKEN"

[[targets]]
name = "fastly-main"
kind = "fastly"

[targets.fastly]
service_id = "..."
api_token_env = "FASTLY_TOKEN"
```

An operator running both Cloudflare and Fastly configures two targets and
gets one invalidation fanned to both from one process. **A single-target
config is still just one `[[targets]]` table** — nothing about the common
case got harder. See `crates/radis-vendor/src/config.rs` for the full
shape and every validation rule.

## One HTTP contract, deliberately not the delivery profile's own

This is the one design decision worth understanding before using this
project. `radis-vendor` exposes exactly **one** endpoint,
`POST /vendor/invalidate` — its own contract, not the delivery profile's
own out-of-band §5 endpoint. An earlier version of this project exposed
both; that turned out to be a defect, and this README explains why below.

### `POST /vendor/invalidate` — always available, `202`-shaped

Send it the same request shape the delivery profile's own out-of-band
endpoint uses (`Cache-Group-Invalidation` + `RADIS-Invalidation-Origin`,
bearer-authenticated), and it dispatches to **every** configured target,
concurrently (bounded by `[fanout] max_target_concurrency` — see
`crates/radis-vendor/src/fanout.rs`), waiting for all of them:

| Response | Meaning |
| --- | --- |
| `202 Accepted` | **Every** target's vendor acknowledged the request. The JSON body names each target's own outcome (`accepted`; `accepted_operator_claimed_synchronous` — `custom` only, an operator's own claim; or `provider_completed` — `cloudfront` only, this software's own observation of the vendor's completion signal) — never blended into one summary |
| `400 Bad Request` (`status: "permanently_refused"`, **no `Retry-After`**) | At least one target refused *deterministically and locally* — most often a group that cannot be represented in that vendor's tag namespace at all. The local refusal is decided inside that target's own dispatch, concurrently with every other target, so other targets may already have accepted (and been charged for), remotely refused, or transport-failed the batch; inspect every target outcome and preserve unresolved intent; a retry of the same request repeats those calls and is refused again. Change the request or configuration before retrying |
| `401` / `403` | Authentication/authorization failed — no target contacted |
| `503 Service Unavailable` (`Retry-After: 1`) | At least one target's vendor rejected it, or could not be reached — a failure the caller must inspect before retrying; remote rejection can require a credential or configuration change. The body names every target and its own outcome, so an operator (or an evidence recorder) can tell "Cloudflare accepted, Fastly failed" apart from "everything failed" |

**`202` is never a claim that the purge has been applied anywhere** — only
that every target's vendor accepted responsibility for it, on its own
schedule. **A `503` can follow acceptance by some targets.** Retrying the
whole batch repeats those calls and can consume quota, incur provider costs
or purge content refilled since the earlier attempt. Retry policy belongs
to the caller and must account for each provider's behavior. The RADIS
profile's logical idempotence requirement does not establish a guarantee
for proprietary APIs. Inspect the per-target outcomes before deciding
whether and when to repeat a batch.

The `400`/`503` split is the one distinction an outbox genuinely needs, and
it is not the same as the `400`/`502`/`503` split described below: it does
not ask *which* target failed (the body answers that), only whether waiting
could ever help. A recorder can use it directly to tell a permanent request
incompatibility apart from a provider being unavailable.

A single-target deployment sees the identical binary contract — `202` only
if its one target accepted, `400` or `503` otherwise — collapsed from the finer
`400`/`502`/`503` distinction an earlier, single-target version of this
endpoint made. That distinction does not compose once a second target
exists (there is no one HTTP status for "target A refused locally while
target B's transport failed"), and the only thing actually load-bearing
for an outbox is binary: did every target accept, or not? `radis-sync`'s
own fan-out makes the identical call for the identical reason.

A `cloudfront` target configured with `completion_await_secs > 0` is the
one case where `/vendor/invalidate` blocks past the vendor's initial
acknowledgment, for that target only, up to the configured bound — the
price of the strongest per-target assurance any provider in this
workspace offers (`provider_completed`).

### Why there is no `§5` endpoint anymore

An earlier version of this project additionally exposed
`POST /.well-known/radis/invalidate` — the delivery profile's own §5
out-of-band endpoint — whenever every configured target could back a
`204`: `cloudfront` with `fence_await_secs` (a bounded poll of
`GetInvalidation` to `Completed`), or `custom` with
`operator_declares_synchronous = true`. **That capability is gone.** No
`radis-vendor` process routes `/.well-known/radis/invalidate` at all
anymore — a request to it gets an ordinary `404`, unconditionally.

Why: `GetInvalidation: Completed` means CloudFront finished processing an
invalidation *batch*. It does not mean every representation in the named
RADIS group is fenced against being served stale — tag invalidation only
works when the distribution carries a `CacheTagConfig` (silently ignored
otherwise), and CloudFront stores at most 50 tags per cached object
(silently dropping the rest). A `204` built on `Completed` alone is a
claim this software cannot actually back. The sibling `radis-evidence`
project already agreed: it maps a `radis-vendor` `Confirmed` outcome to
`provider_completed`, never to `fence_acknowledged`. See
[`docs/PROVIDER-TRUTH.md`](docs/PROVIDER-TRUTH.md) for the full reasoning
and the condition under which a real `§5` endpoint could honestly reopen.

**What is kept:** `cloudfront`'s bounded completion poll and
`custom`'s `operator_declares_synchronous` both still exist, doing
exactly the same work — they just report their result as part of
`/vendor/invalidate`'s own response body (`provider_completed`,
`accepted_operator_claimed_synchronous`) instead of opening a second HTTP
route on the strength of it.

### The consequence for `radis-sync`

`radis-sync` fans an invalidation out to a fleet of edges and requires
**exactly** `204` from every one of them before it reports success to its
own caller — any other status, including another `2xx`, makes sync answer
its caller `503`. Sync itself never retries; the producer's outbox owns
retrying. Since `radis-vendor` no longer exposes a `204`-shaped endpoint at
all, **`radis-sync` can never usefully point at a `radis-vendor`
process** — a producer's transactional outbox delivers along two entirely
separate paths instead: to `radis-sync` for RADIS-conformant consumers (a
real fence), and directly to `radis-vendor`'s `/vendor/invalidate` for a
CDN fleet (acknowledgment, or `provider_completed` where CloudFront's
bounded poll backs it — never presented as the same thing as a fence).

## The provider table

The full table, with citations and dates, lives in
[`docs/PROVIDER-TRUTH.md`](docs/PROVIDER-TRUTH.md) — read it before relying
on any adapter. Summary:

| Adapter | Mechanism | Can confirm synchronously? | Provider-key projection | Verified against a real account |
| --- | --- | --- | --- | --- |
| `cloudflare` | `POST .../purge_cache` (tags) | No — acknowledges receipt | `project_group_keys` (opt-in) | No |
| `fastly` | `POST /service/{id}/purge/{key}`, one call per key | No — acknowledges receipt | not offered | No |
| `cloudfront` | `CreateInvalidation` (`#tag` paths) + `GetInvalidation` poll | **Yes**, within a bounded poll (`provider_completed`) | `project_group_keys` (opt-in) | No — implemented, never run against AWS |
| `akamai` | Fast Purge (CCU v3), EdgeGrid-signed | No — acknowledges receipt | not offered | No — unverified end to end |
| `bunny` | Pull Zone `CacheTag` purge | No — provider acceptance only | ProviderKey v1 required | No — local stubs only |
| `myra` | Domain cache clear, bearer token | No — provider acceptance only | Explicit group-to-resource map | No — local stubs only |
| `custom` | Operator-defined HTTP endpoint | Operator-declared only | n/a — no vendor tag syntax | n/a — no vendor account (tested against a local stub) |

**A bare `accepted` (never `provider_completed` or a fence) is the
correct, honest response for the non-confirming adapters, and it is not a
limitation of this software.** It is the measurement this whole project
exists to surface: RADIS's `§5` acknowledgment is stronger than what the
CDN market currently offers.

### `cloudfront` is implemented but has never called AWS

Tag-to-path translation, the `CreateInvalidation` request shape, the
bounded `GetInvalidation` polling loop and AWS SigV4 request signing are
all implemented and tested. SigV4 is hand-rolled rather than taken from
the AWS SDK, for the [dependency reasons in CONTRIBUTING.md](CONTRIBUTING.md#no-vendor-sdks); see
`src/adapters/sigv4.rs` for the algorithm and the two assumptions it
narrows on.

**No call in this adapter has ever reached AWS.** The signing is
unit-tested against its own documented properties, which is a weaker
claim than a `200` from the real API. Treat it as documentation-derived
until the verification table in `docs/PROVIDER-TRUTH.md` says otherwise.

## Feature selection

```toml
[features]
default = ["custom"]
cloudflare = []
fastly = []
cloudfront = []   # request shape + polling only — see above
akamai = []
custom = []       # default-on: the escape hatch every deployment can use
bunny = []       # exact projected tags, Perma-Cache disabled
myra = []        # bearer token, explicit literal resource map
all = ["cloudflare", "fastly", "cloudfront", "akamai", "custom", "bunny", "myra"]
mtls = []         # cross-cutting client-certificate auth, any adapter
```

Compile in exactly the adapter(s) you run:

```console
cargo build -p radis-vendor --no-default-features --features cloudflare,mtls
```

## mTLS

Any adapter, including `custom`, can present a client certificate to its
outbound purge calls — a real operator need for internal caches and some
enterprise CDN endpoints. Configure `[mtls] client_cert_path` /
`client_key_path` in the TOML config (see `crates/radis-vendor/src/config.rs`);
requires the `mtls` feature.

## Honesty rules, encoded rather than only documented

- **An adapter cannot report a stronger outcome than its provider
  supports, by construction.** `radis_vendor_core::PurgeOutcome` — what
  every adapter's `purge` method returns — has no `Confirmed` case at
  all. Only a provider that implements the separate
  `ConfirmingVendorAdapter` trait (`cloudfront` is the only one today) can
  construct `ConfirmedPurgeOutcome::Confirmed`, and only after directly
  observing the vendor's own completion signal.
- **Every adapter exposes `VERIFIED_AGAINST_REAL_ACCOUNT`**, surfaced in
  the startup banner every time the process starts. The bundled targets report
  `false`, including the custom target exercised with a local receiver.
- **Outcomes retain their source and scope.** Vendor acceptance, a vendor's
  completion signal and observed cache behavior are different evidence.
  None alone establishes the RADIS profile's invalidation fence.
- **Purge paths preserve key identity.** Fastly refuses an entire batch
  containing `.` or `..`, and percent-encodes backslashes and other path
  delimiters. Header compatibility alone does not prove URL representability.
- **Vendor tag constraints are respected, not hoped past.** Where
  `radis-http::Compatibility` already models a vendor's tag syntax
  (Cloudflare, Fastly), adapters reuse it rather than re-deriving it, and
  refuse to send a group list that isn't fully representable rather than
  silently dropping the offending names — unless the operator has opted
  that target into `project_group_keys` (Cloudflare, CloudFront only),
  which sends `radis_vendor_core::ProviderKey::v1(origin, group)` instead:
  a deterministic, collision-resistant projection that is always
  representable, documented and tested with language-neutral vectors in
  `crates/radis-vendor-core/test-vectors/provider-key-v1.json`. Default
  off, per target, so existing literal vendor tags never silently change
  meaning underfoot; it does not raise a provider's own tag-count
  cardinality limit.

Before enabling projection on a populated cache, follow
[the tag migration procedure](docs/PROVIDER-TRUTH.md#migrating-existing-tags-to-providerkey-v1).
The flag changes outgoing selectors; it does not retag previously stored objects.

## Dependency direction

```text
radis-vendor(-core) ──depends on──▶ radis-core / radis-http     ✅
radis-edge / radis-sync / radis-check ──▶ radis-vendor(-core)    ❌ never
```

`radis-core` and `radis-http` are versioned `crates.io` dependencies (see
the workspace `Cargo.toml`). Before their publication, local verification
requires explicit Cargo patch overrides pointing to their source checkouts.
This project reuses their `Group`, `Compatibility`, and
`Compatibility::check` rather than re-implementing tag mapping.

## Bring your current provider

Start with the [provider participation board](docs/providers/README.md).
Use the producer fields with your application, connect an existing purge
worker through the custom HTTP target, or implement the Rust trait in a
separate crate. Operators can contribute a four-route staging report even
if their provider already has a bundled adapter.
[Run the shared exercise](verification/README.md) · [External integration quickstart](examples/external-adapter/README.md)

## Writing your own adapter

`radis-vendor-core::VendorAdapter` is a public trait specifically so a
third party can implement a new adapter **outside this repository, with
no pull request required** — the same ethos as delivery-profile §8.6. See
`crates/radis-vendor-core/src/lib.rs` for the trait and a worked example,
and `CONTRIBUTING.md` if you'd rather have it bundled here instead.

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at
your option.


## bunny and Myra experimental integrations

The [bunny guide](https://openradis.org/vendor-bunny.html) and
[Myra guide](https://openradis.org/vendor-myra.html) include complete typed Rust
examples and target configurations. Features `bunny` and `myra` are opt-in and
included by `all`. Neither has been tested against a real provider account.

Both pin one origin, validate the full selection before sending, use at most
32 selectors, serialize batches per adapter and bound the whole batch to 30
seconds including queueing. They stop on failure and report the accepted prefix
and unattempted count. No automatic retries occur with the supplied process
client. A durable caller retains pending intent, backs off on rate limits and
handles ambiguous delivery; repeating a purge can invalidate an intervening
refill. API success means acceptance only, never a RADIS reuse fence.

Bunny requires `perma_cache_disabled=true` as an explicit operator assertion;
this is not a live settings check. Origin emission and purge both use
`ProviderKey::v1(normalized_origin, group)`. The initial response example supports
one dependency per representation. Multi-tag serialization is not established;
do not drop additional dependencies or claim support for that configuration.

Myra uses its officially documented bearer tokens; it does not implement a new
request signer. `resources` maps exact group names to every affected resource.
Selectors are nonrecursive literal file paths with a restricted ASCII alphabet;
queries, patterns, encoded paths, directory selectors and non-default-port or
non-HTTPS origins are refused. The static map must cover the application's
representations; dynamic reverse-index management remains application-owned.
Missing mappings never become a broad purge. Credentials are resolved from
environment variables and redacted in Debug output and provider diagnostics.


The guides follow the same six-stage path as the other CDN guides: test scope,
cache/dependency configuration, executable Rust declarations, a complete bridge
request, affected/unaffected read verification, and failure/recovery/cleanup.
The Bunny origin example uses `adapters::bunny::response_tag` so normalization
and projection cannot drift from the adapter's purge key. Myra's example uses
explicit `/article/42` and `/articles.html` mappings and refuses unmapped groups.

Provider throttling is reported inside the per-target diagnostic, including a
numeric provider `Retry-After` when available. The bridge's outer `Retry-After: 1`
is a generic hint, **not** a replacement for a longer provider cooldown. Do not
parse the free-text failure detail as a stable retry API. Coordinate all workers
sharing an account; serial adapter calls alone do not enforce an account quota.
`400 permanently_refused` requires a corrected request/configuration. A `503`,
lost response or deadline can follow partial provider acceptance.

No durable queue, automatic retry, event deduplication or token renewal is
provided by the bridge. The producer must commit intent with its data mutation
and deliver it through a worker that records the vendor `202` contract.
`radis-sync` and the unmodified PostgreSQL example relay expect `204` and must
not be used as that worker. A CDN purge does not evict browser/application caches.
Keep API acceptance, delivery bookkeeping and observed cache refresh distinct.


### Purge batch boundaries

Configured authorization origins are parsed and normalized both when loading
TOML and when constructing the library router: scheme/host case, default port,
and an empty trailing slash identify the same origin. Invalid or empty
allowlists fail construction; unrelated origins remain forbidden.

Purge selectors can refer to tags distributed across many objects. Fastly checks
individual keys and sends one request per key under its existing concurrency
bound. Cloudflare refuses empty or over-100-tag requests before sending anything,
using its API operation limit, not the 16 KB response declaration limit.
CloudFront uses a local 100-selector request bound, separate from AWS's
50-tags-per-object declaration cap. Larger events must be partitioned by the
caller, with all partial/uncertain outcomes retained. No adapter truncates the
requested selector set or infers completion from acceptance.

### Limits of the experimental dispatcher

`max_target_concurrency` limits targets within one event; it is not a global
admission limit across inbound events. There is no event-wide deadline. Fastly's
per-key requests can consume successive HTTP timeouts. Keep this experimental
endpoint behind authentication and a trusted, bounded producer queue; bound batch
sizes and concurrent events at that producer. A front-proxy timeout is not proof
that an accepted provider operation was canceled. Do not describe this bridge as
an overload-hardened public service. A global scheduler with receipt-preserving
cancellation remains outside this reference release's guarantees.

CloudFront retains the accepted invalidation ID when completion polling fails;
that result remains `accepted`, not `provider_completed`. Reconcile that ID
before resubmitting. Cloudflare success additionally requires a recognizable
positive JSON envelope and retains its optional receipt ID; malformed or unreadable
success replies remain uncertain. Local TLS-stub tests establish these mappings,
not live-provider execution.

Akamai rejects tags outside the common documented origin-tag alphabet, tags longer
than 128 ASCII characters and serialized request bodies over a conservative
50,000 bytes before dispatch. The per-object limit of 128 tags is not a purge-batch
limit. Producer tagging and account configuration must still match the exact
strings sent; the bridge does not project Akamai keys.
