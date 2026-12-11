# Netlify CDN on one site and deploy

**External Netlify function, locally tested 26 November 2026.** The origin
attaches projected values in `Netlify-Cache-Tag`. Netlify compares tags
case-insensitively and documents 1,024 characters per tag and 500 cache
tags per response apart from automatically registered cache-ID tags.
Tagging, browser policy and Netlify shared freshness are separate choices.
[Netlify caching documentation](https://docs.netlify.com/build/caching/caching-overview/)

The function accepts the custom bridge envelope. Its incoming bearer token
must differ from the token for Netlify’s API. The function refuses a shared
credential before dispatch. Configure a fixed site ID,
canonical origin, exact domain and deploy alias. The function sends
`POST https://api.netlify.com/api/v1/purge` with those selectors and a
nonempty `cache_tags` array. Omitting the array can purge a whole site. An
empty array does nothing. The function rejects both before transport. A
provider 202 means queued, with no body or status resource to poll. It
returns a failure for other statuses and transport errors. A timeout can
follow provider acceptance, so record it as uncertain before a retry.
[OpenAPI operation](https://open-api.netlify.com/#tag/purge/operation/purgeCache) · [Function source](../../examples/netlify/purge.mts)

Deploy a thin function entry point that re-exports the default handler and
bundle its relative imports. Set `RADIS_ORIGIN`, `NETLIFY_SITE_ID`,
`NETLIFY_DEPLOY_ALIAS`, `BRIDGE_RECEIVER_TOKEN` and `NETLIFY_API_TOKEN`
in the staging function’s environment. Choose a dedicated site and a
provider identity authorized only for the intended staging scope where
available. Netlify defaults to all deploys when no narrower selector is
given. Keep another deploy and the unrelated route warm as controls. Check
actual body revisions following acceptance. [Local refusal tests](../../verification/providers.test.mts) · [Bridge configuration](../../examples/external-adapter/README.md)

On 11 December 2026 the [published API schema](https://open-api.netlify.com/swagger.json)
listed the site selectors and tags but omitted the optional `deploy_alias`
and `domain` fields documented in the [caching guide](https://docs.netlify.com/build/caching/caching-overview/).
Keep both in the request and verify their effects on separate deployments.
Do not rely on a generated client that silently drops either field.
