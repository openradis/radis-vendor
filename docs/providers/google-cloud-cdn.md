# Google Cloud CDN on a global URL map

**Foundation, source checked 26 November 2026.** Use this brief for Cloud CDN
behind an application load balancer. Map one canonical HTTPS origin to one
operator-configured project and global URL map. Attach comma-separated
projected values in `Cache-Tag` before storage. `CDN-Cache-Control` controls
shared freshness separately. Google documents 120 bytes per tag, 4,096
total tag-name bytes and 50 tags per object. Invalid declarations can
prevent caching. [Cache tag matching and limits](https://docs.cloud.google.com/cdn/docs/cache-invalidation-overview)

Submit a POST to Compute v1
`projects/{project}/global/urlMaps/{urlMap}/invalidateCache`. Include an
exact `host` and a nonempty `cacheTags` array on **every** request. Tags are
ORed, while host and tags are ANDed. Omitting the host widens selection to
the URL map. The local builder validates the entire event and splits it into
at most ten tags per request. Persist a receipt per batch. If a later batch
fails, earlier operations may already have taken effect. [Google request examples](https://docs.cloud.google.com/cdn/docs/invalidating-cached-content)

Use short-lived OAuth credentials from the Google auth library or service
account impersonation. Limit authority to the test project and URL map.
The documented workflow lists `compute.urlMaps.get`, `list` and
`invalidateCache`; polling a global operation also needs permission to
read that operation. Retain its name and poll the fixed project’s global
operations resource. `DONE` is terminal. Inspect errors before recording
provider completion. Google recommends reserving invalidation for exceptional
changes. Measure quota, refill load and delay before proposing ordinary
mutation traffic. [Operations](https://docs.cloud.google.com/compute/docs/api/how-tos/api-requests-responses) · [Caching guidance](https://docs.cloud.google.com/cdn/docs/best-practices)

The fixture checks 21 tags in batches of 10, 10 and 1, and a terminal error.
For staging, warm the four routes, compare the control through the edit,
and keep a separate record if one batch is rejected. [Request builder and cases](../../verification/providers.test.mts)

See the [Google Media CDN product note](google-media-cdn.md) for the
Network Services API and its empty success response.

The [extended matcher examples](https://docs.cloud.google.com/cdn/docs/invalidating-cached-content)
specify `?%24apiVersion=2026-11-01`. The exact-host and cache-tag example
uses plain v1. A wildcard host expands scope and additional filters can
exclude dependent responses. Neither is used in this exercise.
