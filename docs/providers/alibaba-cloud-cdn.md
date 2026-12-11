# Alibaba Cloud CDN

**Foundation with an official-client example, checked 26 November 2026.**
The CDN release notes describe a `CacheTag` origin response header. This
example attaches one projected key per response and selects one tag per
call. Confirm feature availability, accepted tag length, header handling
and account quota before extending that scope. Alibaba ESA has its own
tagging product and API. [CDN release notes](https://www.alibabacloud.com/help/en/cdn/product-overview/release-notes)

CDN API version 2018-05-10 defines `RefreshObjectCacheByCacheTag`. Fix
`DomainName` to one authorized accelerated domain. `CacheTag` is a string
and the API supports comma-separated selection. The sample deliberately
sets `Force=false`, allowing the provider to consult Last-Modified on
refill. `Force=true` changes the origin-fetch behavior. Keep the chosen
mode in the report. Record `RequestId` and every ID in the comma-separated
`RefreshTaskId` response. A refresh task ID alone cannot establish fresh
bytes at a storefront. [Refresh API, response and authorization table](https://www.alibabacloud.com/help/en/cdn/developer-reference/api-cdn-2018-05-10-refreshobjectcachebycachetag)

RAM documents resource `*` for this action and no condition key. A domain
in the payload restricts this example's request, while the credential can
carry wider authority. Use an isolated staging account or an appropriately
isolated role, temporary credentials and the official client's credential
chain. Pass the configured client to `refresh_group`. Its request model
and response parsing can be exercised offline with a stub. Avoid inventing
a signer or using a general cache refresh fallback.
[Python example](../../examples/alibaba/refresh.py) · [Maintained SDK](https://github.com/aliyun/alibabacloud-python-sdk/tree/master/cdn-20180510)

For `Force=false`, use an origin that emits `Last-Modified`. The shared
synthetic origin omits it. Check the original header before filling.
Advance it with every edit, including rollback, spacing edits by at least
one second. Leave the unrelated control’s validator unchanged. Record
the affected and control reads, any quota or permission errors and which
task IDs could be correlated with provider history. Report quota uncertainty
if the account cannot establish an applicable tag limit.
