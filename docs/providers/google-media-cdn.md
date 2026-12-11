# Google Media CDN

**Investigated from the product documentation on 26 November 2026.**
Media CDN uses a global Network Services `EdgeCacheService`. The
[Cloud CDN foundation](google-cloud-cdn.md) addresses a Compute URL map.
Track the two products separately when collecting evidence.

On an authorized staging service, attach the projected dependency key in
`Cache-Tag` when the response is first cached. Media CDN also assigns tags
for status, MIME type and origin. Use the application’s projected key for
the exercise. Google documents a limit of 50 custom tags per object,
120 bytes per tag and 4 KiB of tag names in total.
[Origin fields and invalidation selectors](https://docs.cloud.google.com/media-cdn/docs/cache-invalidation)

The Network Services v1 method is `projects.locations.edgeCacheServices.invalidateCache`.
Bind the project, the global service and the exact staging host in operator
configuration. The caller needs `networkservices.edgeCacheServices.invalidateCache`
on the selected service. Send the host and a nonempty `cacheTags` list.
Up to ten tags match by OR, then the host restricts the set. An empty
success response supplies no operation ID to poll. Keep the HTTP
acknowledgment and subsequent reads as separate observations.
[Network Services request, permission and response](https://docs.cloud.google.com/media-cdn/docs/reference/rest/v1/projects.locations.edgeCacheServices/invalidateCache)

For a first staging report, warm the four routes, edit the shared product
and keep the unrelated route as a control. Record the service scope, the
first refill, the control’s origin count and how a rejected request was
retried. This product has documentation evidence only. A Cloud CDN run
belongs in its own report. [Shared exercise](../../verification/README.md)
