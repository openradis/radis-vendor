# One change on your delivery infrastructure

Use a disposable staging origin and an authorized provider account. This
exercise can yield a local result, a provider API receipt, sampled behavior
or an outside reproduction. The unit of evidence is one version, deployment,
operation and time window. [Provider participation board](../docs/providers/README.md)

## Warm four routes

Use an existing app or the supplied synthetic origin, which needs Node 24.
From the vendor repository root, run the following and place the staging
cache in front of the loopback service using your normal test ingress.

```sh
printf 'before\n' > edition.txt
node verification/origin.mts https://shop.example netlify edition.txt 3400
```

Replace the example origin with your exact public staging origin. Select
`google`, `vercel`, `netlify`, `alibaba` or `tencent` for the additional
provider header. All five choices also emit the standard RADIS groups.
The origin logs the path, edition and cumulative render count. Each response
is public synthetic content. [Routes, bodies and expected dependencies](scenario.json)

Before warming the cache, check the scope for your provider.

- [Vercel rewrites](../docs/providers/vercel.md#same-team-rewrites) can put
  the same tag in more than one project. Warm and read each path separately.
- [Tencent EdgeOne](../docs/providers/tencent-edgeone.md#record-url-normalization)
  can normalize URLs. Record the zone settings and request variants in the
  report’s `scope` string. Do not copy the full zone configuration.
- For [Alibaba Cloud CDN](../docs/providers/alibaba-cloud-cdn.md), the synthetic
  origin exercises tag emission only. It omits `Last-Modified`. Use a separate
  origin that supplies this validator to test `Force=false`.

1. Read the product, collection, promotion and unrelated product through
   the same cache location and request variant. Repeat each read and establish
   reuse with cache status or unchanged origin render counts. A matching
   body alone cannot distinguish a hit from a refill.
2. Change the edition file to `after`. The first three resources now carry
   the lower price at the origin. Route 81’s text stays the same. Record UTC
   time, the operation type and the exact selector for `product:42`.
3. Dispatch via the authorized bridge or your existing worker. Record each
   acknowledgment, status, task reference and partial or ambiguous result.
   Keep provider-reported completion separate from acceptance.
4. Read the original four URLs and variants again. Retain both the first
   and any later read needed for a soft operation. The three affected
   bodies should reflect the edit after the chosen operation takes effect.
   The control should still be reusable within the original freshness window.
   Record observation times, location and the actual scope of the control.
5. Exercise delivery failure on the disposable path. For example, pause
   the local receiving worker before sending a second edition change.
   Record which work remains pending, the response seen while delivery is
   unavailable, and the result after restarting and retrying. A failure
   before dispatch and a timeout after possible acceptance have different
   implications. Retain a separate failed or inconclusive report if recovery
   cannot be established.

## Submit a report or a counterexample

Start with the product and what you saw in the
[short observation form](https://github.com/openradis/radis-vendor/issues/new?template=provider-observation.yml).
You can add a structured report later. For that report, include software
revisions, configuration scope, date, test operator, evidence source and
sanitized observations. Remove credentials, private hostnames, customer data and
account identifiers. Replace sensitive provider references consistently.
Use `null` for an unobserved reading and explain what prevented it.
[Report schema](report-schema.json) · [Local reference report](local-report.json)

Record the provider product and operation separately. If a provider reports
completion, preserve the source and observation time. If an outside
operator repeats the experiment, link their own report with permission.
The report is a contribution even when the control misses or a provider
cannot select the group. The project’s evidence tooling can also retain
operational receipts under its existing evidence types.

To check the five candidate integration fixtures locally from the root:

```sh
node --test verification/providers.test.mts verification/edgeone.test.mts verification/vercel.test.mts
```

To repeat the included local report with a reference edge binary, run
`python3 verification/rehearse.py /path/to/radis-edge`. This records actual
bodies, cache statuses and origin counts from loopback listeners. To exercise
the real bridge, set `RADIS_VENDOR_BIN` to your compiled bridge and run
`node --test verification/custom-bridge.test.mts`. That test routes an event
through the custom connector and Netlify function to a simulated transport,
then checks rejection and recovery.

The Alibaba SDK example has a separate model test. It passes a stub client
and never needs credentials.

```sh
python3 -m venv .venv
.venv/bin/pip install alibabacloud-cdn20180510==9.2.0
.venv/bin/python examples/alibaba/test_refresh.py
```
