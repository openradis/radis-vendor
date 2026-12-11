# Tencent Cloud EdgeOne

**Request and response foundation, checked 11 December 2026.** EdgeOne
documents cache-tag purge for Enterprise. The origin’s comma-separated
`Cache-Tag` field uses case-insensitive comparison, up to 128 characters
per tag, 1,000 tags and a 6 KB header. Projected names preserve case-distinct
RADIS groups. The local builder refuses an oversized header before
emission. Confirm entitlement and the package’s purge quota in staging.
[Cache purge guide](https://edgeone.ai/document/46179)

Use the maintained Tencent SDK with temporary credentials and CAM authority
limited to the staging zone. Bind the exact origin to a concrete `ZoneId`.
Call TEO `CreatePurgeTask` (2022-09-01), set `Type=purge_cache_tag`, put
the projected keys in `Targets` and the exact domain in `CacheTag.Domains`.
The API parameter table requires `CacheTag` for this type, even though the
short example omits it. The fixture sends it explicitly. Wildcard zones and
site-wide purge are outside the integration. [CreatePurgeTask](https://edgeone.ai/document/50536) · [CacheTag data type](https://edgeone.ai/document/50547)

A submission returns `JobId`, `RequestId` and `FailedList`. Keep all three.
A populated failure list alongside a job ID is partial acceptance. Inspect
the job’s individual task records in `DescribePurgeTasks`. A successful
submission or an empty history page cannot establish completion. Preserve
processing, success, failed, canceled and timeout findings per target.
[Task history](https://edgeone.ai/document/50532) · [Mixed-result fixture](../../verification/providers.test.mts)

The operations guide and API example 3 describe direct deletion for cache
tags. The API documents `Method` for directory, hostname and full-cache
refreshes. The builder omits it for tag purges. On an isolated staging
origin, record what happens when the origin is unavailable, restore it
with changed content and retain the unrelated control. Keep the documented
operation separate from observed behavior. [Tencent SDK](https://github.com/TencentCloud/tencentcloud-sdk-python)

## Record URL normalization

[Release 83](https://edgeone.ai/document/50461) added
[`ZoneConfig.URLNormalization`](https://edgeone.ai/document/50547).
Before warming the routes, obtain a [DescribeL7AccSetting](https://edgeone.ai/document/68149)
response for the same `ZoneId` used for the test. Correlate that request
locally. The helper accepts the full parsed JSON envelope, including the
`Response` wrapper. It performs no network lookup. Keep the original reply
private.

Run this example with Node 24 from the vendor checkout. Supply a local
JSON file through standard input. Only the normalization switches are printed.

```sh
node --input-type=module -e '
  import { readFileSync } from "node:fs";
  import { tencentURLNormalization } from "./verification/providers.mts";
  const settings = tencentURLNormalization(JSON.parse(readFileSync(0, "utf8")));
  console.log(JSON.stringify(settings));
' < zone-settings.json
```

Include the result in the report’s `scope` string. When normalization is
enabled, the helper reports backslash conversion, consecutive slash collapse
and parameter percent encoding. An absent switch, failed lookup or
unrecognized value stays `unknown`. If you cannot observe the settings,
record that limitation. Leave the zone configuration unchanged.

For a separate variant check, use two public test paths that your application
intends to treat alike, such as `/products/42` and `/products//42`. Ensure
your client actually transmits both spellings. Record the path seen by the
origin, each cache decision and the unrelated control before and after the
tag purge. These switches describe the zone. They do not prove that the two
paths share a cache entry. Keep them out of `CreatePurgeTask` and retain the
original projected keys. [Offline tests](../../verification/edgeone.test.mts)
