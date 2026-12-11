# Contributing

## Start with your infrastructure

Choose a [provider brief or operator verification task](docs/providers/README.md).
A JavaScript, PHP or other HTTP service can receive the existing `custom`
adapter’s documented JSON envelope. A Rust project can implement
`VendorAdapter` in its own crate and compose its own binary. The bundled
binary reads its compiled target kinds from TOML. Adding an external crate
to a checkout does not register a new kind in that binary. [Worked examples](examples/external-adapter/README.md)

To share a first observation, name the product and describe what you tried
in the [provider observation form](https://github.com/openradis/radis-vendor/issues/new?template=provider-observation.yml).
For a repeatable investigation, use the [four-route exercise](verification/README.md).
You can also propose an implementation in a pull request.

## `docs/PROVIDER-TRUTH.md` first, not after

This is the one rule that isn't optional. **Update
`docs/PROVIDER-TRUTH.md` before you write or change adapter code, not
afterward.** That document is the directing constraint for every adapter
in this repository — it is what a reviewer will diff your PR against — and
it exists because the entire premise of this project is that vendor purge
APIs differ in ways nobody writes down. A PR that changes an adapter's
behavior without a corresponding `docs/PROVIDER-TRUTH.md` change describing
*why*, cited against the vendor's own current documentation, will be asked
to add one before anything else is reviewed.

Concretely, for a new or changed adapter, `docs/PROVIDER-TRUTH.md` needs:

1. **A row in the table**: the tag purge mechanism, whether it is
   synchronously applied (cite the vendor's own docs — "acknowledges
   receipt" is the default assumption for a reason), and the strongest
   honest assurance the adapter may report.
2. **A dated citation** against the vendor's current documentation. "I
   read the API reference" is not a citation; a URL and a date is.
3. **A verification-table row**, defaulting to "No — awaiting an account"
   until someone has actually run the adapter against a real account and can identify the scope and date. Record local
   receiver and signing tests separately.

## The central question every adapter answers

Before writing an adapter's `purge` method, answer
`docs/PROVIDER-TRUTH.md`'s own question for your provider: **can it tell
you, synchronously, that the purge is already applied?**

- **No** (true for nearly every CDN purge API in production today):
  implement only `VendorAdapter`. Its `PurgeOutcome` has no `Confirmed`
  case — you cannot accidentally claim more than "accepted" even under
  deadline pressure, because the type does not have a slot for it.
- **Yes**, and you can point at the vendor's own documented completion
  signal (CloudFront's `GetInvalidation` polling to `Completed` is the one
  example in this repository today): implement `ConfirmingVendorAdapter`
  too, whose `purge_confirming` is the only place
  `ConfirmedPurgeOutcome::Confirmed` can be constructed.

A successful completion poll belongs to the provider operation. The bridge
returns 202 and can describe that completion in the receipt. An applied
RADIS invalidation fence belongs to the consumer that acknowledged it.

If you're not sure which case you're in, you're in the first one. Treat
"I couldn't find a completion signal in the docs" as "there isn't one,"
not as license to guess — see the next section.

## Never guess at a vendor's behavior

Every adapter in this repository either reflects the vendor's own current
documentation (cited, dated) or is honestly marked unverified/unimplemented
rather than silently wrong. Two examples already in this codebase, worth
matching:

- CloudFront signing has a SigV4 implementation, temporary-credential support
  and a local known-answer check. Its bounded poll can observe provider
  completion. Its AWS account behavior still awaits a live report.
- Akamai signing is checked against official EdgeGrid vectors. Its
  acceptance path has local tests. A live account is needed to evaluate
  the endpoint and its response on an operator’s contract.

If you're adding a provider and you hit a point where the documentation is
ambiguous, silent, or you can't verify a detail without an account you
don't have: say so, in the code and in `docs/PROVIDER-TRUTH.md`, rather
than picking the answer that looks most plausible. A wrong purge that
looks like it worked is worse than an adapter that visibly doesn't run
yet.

## Respect the tag constraints, don't rediscover them

If `radis-http::Compatibility` already has a profile for your vendor
(Cloudflare, Fastly, Varnish), reuse `Compatibility::check` to decide
whether a group list is safe to send — see `src/adapters/cloudflare.rs`
and `src/adapters/fastly.rs` for the pattern (and their module docs for
why that check answers only "fully compatible or not", not a per-name
list — `radis-http`'s `vendor` module is private beyond `Compatibility`
itself). If there is no profile for your vendor (CloudFront, Akamai,
`custom`), encode the vendor's own documented tag-syntax constraints
directly, and **refuse to send a group name the vendor would mangle,
truncate, or drop, rather than sending it and hoping** — this project's
one non-negotiable adapter behavior.

## No vendor SDKs

Don't add an AWS SDK, a Cloudflare SDK, or any other vendor client library
as a dependency. This project's whole posture is a small dependency
graph — look at how few dependencies `radis-sync` (in the `openradis`
repository) has, and match it. Plain REST over `reqwest`, hand-rolled
request signing where a vendor requires it, and generic-purpose crates
(a hashing/HMAC crate, not a vendor SDK) are fine; a crate whose only job
is wrapping one vendor's API is not.

## The dependency arrow

`radis-vendor` depends on `radis-core` and `radis-http`. It never goes the
other way — `radis-edge`, `radis-sync`, and `radis-check` (in the
`openradis` repository) must never depend on anything in this repository,
because delivery-profile §9 requires that no compliant implementation
bundle a vendor control-plane client. If a change you're making would
require `openradis` to import from here, the change belongs on the other
side of that arrow, not this one.

## Gates

From the repo root:

```console
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
```

Every behavior rule this project states needs a test that would fail if
the rule were violated — not just a test that happens to pass. Name tests
as the sentence they pin (`a_comma_bearing_name_is_refused`,
`missing_tags_never_dispatch_a_purge`),
so a failing test tells the next reader what broke in English, not just
which function.
