# Vercel CDN

**External TypeScript example, checked locally on 11 December 2026.**
The [example](../../examples/vercel/product.mts) emits a public response
with `Vercel-Cache-Tag`, `Vercel-CDN-Cache-Control` and the RADIS groups.
The worker uses the same projected key as the producer. Vercel tags are
case-sensitive and comma-delimited, with limits of 256 UTF-8 bytes per
tag and 128 tags per response. Keep framework cache invalidation separate.
[CDN scope, operation semantics and limits](https://vercel.com/docs/caching/cdn-cache/purge)

## Choose the operation

Run the worker from a trusted mutation path after commit, using a token
limited to the test team and projects where possible. Both functions
explicitly select the preview environment. This can affect several preview
deployments of a project. No production fallback or automatic retries are
implemented. A REST request can carry up to 16 distinct tags.

- [Invalidate](https://vercel.com/docs/rest-api/edge-cache/invalidate-by-tag)
  allows a stale first read while the cache refreshes in the background.
- [Delete](https://vercel.com/docs/rest-api/edge-cache/dangerously-delete-by-tag)
  moves the refill to the foreground. It can put more load on the origin.

For a single project, use `purgeProduct({ origin, projectId, teamId, token }, event, mode)`.
It returns acceptance for HTTP 200 and throws on failure. In both paths,
HTTP 200 acknowledges the API call. Check the subsequent body and cache
decision separately.

## Same-team rewrites

A parent project can cache a response from a child project, including its
tags. [Vercel scopes purges to each project](https://vercel.com/docs/caching/cdn-cache/purge).
When a parent inherits the child’s tag, derive the selector from the
**child’s declaration origin** for both calls. Changing the hostname in the
projection changes the key. If a parent emits a different tag, handle its
mapping separately.

The following Node 24 example uses a recording transport. Run it from
the vendor checkout without an account. It prints two simulated receipts.

```sh
node --input-type=module <<'JS'
import { purgeRewrittenProduct } from "./examples/vercel/product.mts";
const origin = "https://child.example";
const calls = [];
const receipts = await purgeRewrittenProduct(
  { origin, childProjectId: "prj_child", parentProjectIds: ["prj_parent"],
    teamId: "team_demo", token: "fixture" },
  { origin, tags: ["product:42"] },
  "invalidate",
  async (url, init) => {
    calls.push(JSON.parse(init.body));
    return new Response(null, { status: 200 });
  },
);
console.log(receipts);
if (calls.length !== 2 || calls[0].tags[0] !== calls[1].tags[0])
  throw new Error("expected the inherited selector on both projects");
JS
```

For an authorized preview trial, configure the child and all caching parents
on one team explicitly. The worker does not discover topology. It validates
all targets before dispatch, sends to the child first and returns one
receipt per configured project in input order.

| Outcome | Meaning and recovery |
| --- | --- |
| `accepted` | HTTP 200. Verify that project’s reads. |
| `rejected` | A client error other than a request timeout. Check configuration and rate limits. |
| `unknown` | Transport error, timeout or unexpected response. Check whether work took effect before retrying. |
| `skipped` | The child did not acknowledge the request. The worker never contacted this parent. |

A failed parent does not suppress later siblings. Keep unresolved work
pending. Once the child serves the intended version, retry a single parent
with `purgeProduct` using its project ID and the original declaration
origin, event and operation. Avoid replaying successful siblings.

In staging, warm both paths and their unrelated controls. Run each mode
separately. Compare the first and later reads through the child and every
parent. Even after two acknowledgments, a parent can refill from a stale
child during background refresh. For workflows that require checking the
child before dispatching to any parent, use separate single-project calls
with a read check in between. Record one scope per observed project and
redact identifiers from shared results.
[Single-project tests](../../verification/providers.test.mts) · [Rewrite tests](../../verification/vercel.test.mts)
