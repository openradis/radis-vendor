# Security policy

## Reporting a vulnerability

Report suspected security issues privately to **security@openradis.org**
with `radis-vendor` in the subject line. Please do not open a public issue
for a suspected vulnerability until it has been triaged.

Include what you'd include for any good bug report: the affected adapter
(`cloudflare`, `fastly`, `cloudfront`, `akamai`, `custom`), the version or
commit, reproduction steps, and the impact you believe it has. Since this
project's whole job is holding vendor API credentials and making
authenticated purge calls on an operator's behalf, a report involving
credential handling, request signing, or the `mtls` client-certificate
path is especially high-priority — send it privately rather than as a
public issue.

## Scope

This covers `radis-vendor` and `radis-vendor-core` in this repository.

It does **not** cover the vendor APIs themselves (Cloudflare, Fastly,
CloudFront, Akamai) — report those to the vendor directly — nor the
`openradis` repository this project depends on (`radis-core`,
`radis-http`); see that project's own `SECURITY.md` for its policy.

## What is explicitly out of scope as "expected behavior"

Two things a reporter might otherwise flag are documented, intentional
properties of this project, not vulnerabilities:

- **`radis-vendor` bundles vendor control-plane API clients.**
  Delivery-profile §9 says a conformant RADIS implementation must not do
  this. `radis-vendor` exists precisely to be the non-conformant tool that
  does — see `README.md`. Reporting "this isn't conformant" is not a
  security report.
- **Most adapters cannot confirm a purge was applied**, and say so
  honestly via `503`/`202` rather than a false `204` — see
  `docs/PROVIDER-TRUTH.md`. A report that an adapter "doesn't guarantee
  the purge happened" is describing the vendor API's own limitation, which
  this project is built to surface, not hide.

An unverified adapter (`docs/PROVIDER-TRUTH.md`'s verification table)
producing incorrect vendor requests **is** in scope — that is a bug in
this project's code, whether or not the adapter is labeled unverified.

## Response expectations

This is a solo-maintained project on a best-effort basis, not a funded
security team with an SLA. Expect an acknowledgement, not a guaranteed
turnaround time. There is no bug bounty program.
