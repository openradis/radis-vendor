# Bring your delivery infrastructure

An application can emit the OpenRADIS producer fields in any language. A
cache can implement the HTTP profile directly. On an existing CDN, attach
the provider's selectors when an object enters cache, then use the same
mapping when an application dependency changes. An operator can keep their
current purge worker, connect the custom HTTP target or implement the Rust
trait in their own binary. [External integration quickstart](../../examples/external-adapter/README.md)

## Where contributors can start

Implementation and live evidence answer different questions. **Investigated**
means the product and its documented limits were identified. **Foundation**
adds a scoped request or origin example, a local fixture and a staging task.
**Implemented** means the path is executable. **Locally tested** means named
controls exercised that path. An example can be locally tested while its
provider has no bundled adapter.

For live evidence, record an **API acknowledgment**, **sampled cache
behavior** showing affected and unaffected reads, or an **outside
reproduction** with its own operator and configuration. Each report keeps
its date, scope and limitations. A vendor status, operator assertion and
RADIS consumer fence are separate observations. A report can also record a
failed or inconclusive run.

The totals count reviewed reports and distinct named provider products. Repeated
runs on one product add reports. A reviewed failed or inconclusive attempt counts
as an investigation. Local fixtures, initial issues and generic Custom HTTP
receiver reports are outside both totals.

<!-- BEGIN provider-register sha256=f3169d31a852d4b79e9b0a5beff1033e10866acc6bcdac2eb7d826c97e9767ac -->
The register lists 0 reviewed staging reports across 0 distinct provider products.

| Infrastructure | Implementation and local evidence | Provider-account evidence | Next contribution |
| --- | --- | --- | --- |
| [AWS CloudFront](../../crates/radis-vendor/src/adapters/cloudfront.rs) — Tag invalidation and completion polling | Bundled adapter. Local tests exercise request signing and the bounded completion poll. | Awaiting operator | Verify a tag attached before the edit, then read both affected and unrelated variants. |
| [Cloudflare](../../crates/radis-vendor/src/adapters/cloudflare.rs) — Tag purge | Bundled adapter. Local HTTP tests exercise tag submission and acknowledgment. | Awaiting operator | Record purge acceptance and the first two reads through the same cache location. |
| [Fastly](../../crates/radis-vendor/src/adapters/fastly.rs) — Hard surrogate-key purge | Bundled adapter. Local tests exercise the service selector and one request per surrogate key. | Awaiting operator | Use a dedicated disposable service. This purge defaults to production. Compare a tagged refill with an unrelated hit. |
| [Akamai](../../crates/radis-vendor/src/adapters/akamai.rs) — Fast Purge invalidate on the production network | Bundled adapter. Local protocol tests and official EdgeGrid vectors exercise the signed request. | Awaiting operator | Use an isolated test property only. Check reuse when the origin is unavailable. |
| [bunny.net](../../crates/radis-vendor/src/adapters/bunny.rs) — Pull Zone tag purge | Bundled adapter. Local tests exercise one projected tag for a configured Pull Zone. | Awaiting operator | Check the zone, its cache configuration and an unaffected object. |
| [Myra Security](../../crates/radis-vendor/src/adapters/myra.rs) — Mapped resource clearing | Bundled adapter. Local tests exercise an explicit group-to-resource map. | Awaiting operator | Read the mapped resource, a sibling and a separately warmed variant. |
| [Google Cloud CDN](google-cloud-cdn.md) — URL-map tag invalidation | Foundation. Fixtures cover host-scoped batches and operation errors. | Awaiting operator | Verify tag matching and the control on one URL map. Retain a receipt for each batch. |
| [Vercel](vercel.md) — Preview tag invalidation or deletion | External example. Local tests cover preview purges for one project and same-team rewrites, including partial failure. | Awaiting operator | Check the first and later reads on the child and each caching parent. Keep a receipt per project. |
| [Netlify](netlify.md) — Site and deploy tag purge | External example. Local tests connect the custom bridge to a receiver that requires an explicit tag list. | Awaiting operator | Verify the selected domain and deploy alias. Keep another deployment warm as a control. |
| [Alibaba Cloud CDN](alibaba-cloud-cdn.md) — Cache-tag refresh | Foundation. The example uses the official Python client. Local tests exercise its request and response models. | Awaiting operator | For Force=false, use an origin that sends Last-Modified. Record every task ID and check the control. |
| [Tencent EdgeOne](tencent-edgeone.md) — Zone and domain tag purge | Foundation. Fixtures cover scoped tag purges, mixed job results and extraction of URL normalization settings. | Awaiting operator | Record the zone’s URL normalization settings and compare equivalent URL variants with a control. |
| [Google Media CDN](google-media-cdn.md) — EdgeCacheService invalidation | Investigated. The product documentation describes the Network Services API and its empty success response. | No purge experiment | Observe the first refill for one service and host. File the result separately from Google Cloud CDN. |
| [IONOS Cloud CDN](../PROVIDER-TRUTH.md) — No customer selective purge per October support reply | Investigated. The maintainer reports a 9 October 2026 Customer Care reply stating that Cloud CDN distributions lack customer selective purge. Web-hosting CDN is a separate product. | No purge experiment | An engineering referral after publication could clarify future integration options. |
| [Custom HTTP](../../examples/external-adapter/README.md) — Operator-controlled purge endpoint | Bundled connector. A local receiver exercises the connector’s request and response behavior. | Depends on the receiver | Connect an existing worker and document exactly what its success response acknowledges. |
<!-- END provider-register -->

Have a short observation? [Tell us what you saw](https://github.com/openradis/radis-vendor/issues/new?template=provider-observation.yml).
A product name and a few sentences are enough to open the conversation.

Foundations and external examples have their own entry points. Run the common experiment
on an authorized disposable deployment. A report of ambiguous results is
welcome, as is a new brief for a product outside this table. The first-party
software can be adopted without paid service or maintainer approval.
[Four-route exercise and report format](../../verification/README.md) · [Bundled operation details](../PROVIDER-TRUTH.md)

## Updating this register

Edit [the structured records](register.json) and the applicable technical
brief. The same records supply this board and the [website register](https://openradis.org/providers.html).
A provider report enters either view only after review of the operator,
product, operation, scope, controls, outcome and permission to publish.
Check its JSON against the [report schema](../../verification/report-schema.json).
Retain failed and inconclusive attempts with their original outcomes.

To list a reviewed provider run, retain its sanitized JSON under
`verification/reports/`. In that product’s `reviewed_reports` array enter
its repository-relative `file`, the `reviewer` and the `basis` for listing it
(`attempt`, `api`, `sampled` or `outside`). An outside reproduction links
the prior report. Adding a file alone does not change the register.

From this repository run `python3 tools/render_provider_register.py --write`
to update the board. Add `--site /path/to/site` to update both views and the
local reference observation. Omit `--write` to check for drift.
With Python’s `jsonschema` installed, add `--validate-reports` to check
the local report and every retained staging file against the report schema.
