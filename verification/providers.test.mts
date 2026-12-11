import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import {
  alibabaRequest,
  declaration,
  googleBatches,
  googleOperation,
  netlifyBody,
  providerKey,
  scopedHost,
  tencentRequest,
  tencentSubmission,
  tencentTaskStatus,
  vercelRequest,
} from "./providers.mts";
import { handler } from "../examples/netlify/purge.mts";
import { publicProduct, purgeProduct } from "../examples/vercel/product.mts";

const origin = "https://shop.example";
const event = { origin, tags: ["Product:42", "product:42", "Product:42"] };
const site = "00112233-4455-6677-8899-aabbccddeeff";
const keys = [
  providerKey(origin, event.tags[0]),
  providerKey(origin, event.tags[1]),
];
const cases = JSON.parse(
  readFileSync(
    new URL(
      "../crates/radis-vendor-core/test-vectors/provider-key-v1.json",
      import.meta.url,
    ),
    "utf8",
  ),
).cases;

test("every projection vector and all five origin fields use the same key as the request", () => {
  for (const row of cases)
    assert.equal(providerKey(row.origin, row.group), row.key);
  assert.notEqual(keys[0], keys[1]);
  for (const [name, field] of [
    ["google", "Cache-Tag"],
    ["netlify", "Netlify-Cache-Tag"],
    ["vercel", "Vercel-Cache-Tag"],
    ["alibaba", "CacheTag"],
    ["tencent", "Cache-Tag"],
  ]) {
    assert.equal(declaration(name, origin, ["product:42"])[field], keys[1]);
  }
  assert.equal(
    declaration("google", origin, ['a"b\\c'])["Cache-Groups"],
    '"a\\"b\\\\c"',
  );
});

test("a bad group or scope is refused before any batch exists", () => {
  for (const tags of [[], [""], ["valid", "bad\n"], ["x".repeat(257)]])
    assert.throws(() => googleBatches(origin, { origin, tags }));
  for (const bad of [
    "https://*.example",
    "https://shop.example/path",
    "http://shop.example",
    "https://shop.example:9443",
  ])
    assert.throws(() => scopedHost(bad));
  assert.throws(() =>
    googleBatches(origin, { ...event, origin: "https://other.example" }),
  );
});

test("Google chunks only selectors, keeps the host on every batch and checks operation errors", () => {
  const tags = Array.from({ length: 21 }, (_, i) => "item:" + i);
  const batches = googleBatches(origin, { origin, tags });
  assert.deepEqual(
    batches.map((b) => b.cacheTags.length),
    [10, 10, 1],
  );
  assert.ok(batches.every((b) => b.host === "shop.example"));
  assert.deepEqual(
    batches.flatMap((b) => b.cacheTags),
    tags.map((t) => providerKey(origin, t)),
  );
  assert.equal(
    googleOperation({ name: "op", status: "DONE", error: { errors: [] } }),
    "failed_or_unknown",
  );
  assert.equal(googleOperation({ name: "op", status: "RUNNING" }), "accepted");
  assert.equal(
    googleOperation({ name: "op", status: "DONE" }),
    "provider_completed",
  );
  assert.throws(() =>
    declaration(
      "google",
      origin,
      Array.from({ length: 51 }, (_, i) => String(i)),
    ),
  );
});

test("Netlify only dispatches an authenticated nonempty site/domain/deploy-scoped selector", async () => {
  const calls: unknown[] = [];
  const send = async (url: RequestInfo | URL, init?: RequestInit) => {
    assert.equal(url, "https://api.netlify.com/api/v1/purge");
    assert.equal(init?.redirect, "error");
    calls.push(JSON.parse(String(init?.body)));
    return new Response(null, { status: 202 });
  };
  const settings = {
    origin,
    siteId: site,
    deployAlias: "preview-1",
    incoming: "fixture-in",
    providerToken: "fixture-out",
  };
  const run = handler(settings, send);
  const make = (body: unknown, token = "fixture-in") =>
    new Request("https://receiver.example/", {
      method: "POST",
      headers: {
        authorization: "Bearer " + token,
        "content-type": "application/json",
      },
      body: JSON.stringify(body),
    });
  for (const value of [
    { origin },
    { origin, tags: [] },
    { origin, tags: ["ok", ""] },
    { ...event, origin: "https://other.example" },
  ]) {
    assert.equal((await run(make(value))).status, 400);
  }
  assert.equal((await run(make(event, "other"))).status, 401);
  const sharedToken = handler(
    { ...settings, providerToken: settings.incoming },
    send,
  );
  assert.equal((await sharedToken(make(event))).status, 503);
  assert.equal(calls.length, 0);
  assert.equal((await run(make(event))).status, 202);
  assert.deepEqual(calls, [
    {
      site_id: site,
      deploy_alias: "preview-1",
      domain: "shop.example",
      cache_tags: keys,
    },
  ]);
  for (const status of [200, 204, 302, 403, 429, 503]) {
    assert.equal(
      (
        await handler(
          settings,
          async () => new Response(null, { status }),
        )(make(event))
      ).status,
      502,
    );
  }
  assert.throws(() => netlifyBody(origin, site, "", event));
});

test("Vercel preview scopes both operations and preserves their different semantics", async () => {
  for (const mode of ["invalidate", "delete"] as const) {
    const call = vercelRequest(
      origin,
      "prj_demo",
      "team_demo",
      "preview",
      mode,
      event,
    );
    assert.ok(
      call.url.includes(
        mode === "invalidate"
          ? "/invalidate-by-tags?"
          : "/dangerously-delete-by-tags?",
      ),
    );
    assert.deepEqual(call.body, { target: "preview", tags: keys });
    const settings = {
      origin,
      projectId: "prj_demo",
      teamId: "team_demo",
      token: "fixture",
    };
    const result = await purgeProduct(
      settings,
      event,
      mode,
      async () => new Response(null, { status: 200 }),
    );
    assert.deepEqual(result, { outcome: "accepted", operation: mode });
    await assert.rejects(() =>
      purgeProduct(
        settings,
        event,
        mode,
        async () => new Response(null, { status: 429 }),
      ),
    );
  }
  assert.equal(
    publicProduct(origin, 79).headers.get("Vercel-Cache-Tag"),
    keys[1],
  );
  assert.throws(() =>
    vercelRequest(origin, "prj_demo", "team_demo", "preview", "delete", {
      origin,
      tags: Array.from({ length: 17 }, (_, i) => String(i)),
    }),
  );
});

test("Alibaba explicitly binds one accelerated domain and a single refresh selector", () => {
  assert.deepEqual(alibabaRequest(origin, { origin, tags: ["product:42"] }), {
    DomainName: "shop.example",
    CacheTag: keys[1],
    Force: false,
  });
  assert.throws(() => alibabaRequest(origin, event));
});

test("EdgeOne requires a concrete zone and domain and keeps partial jobs visible", () => {
  assert.throws(() => tencentRequest(origin, "*", event));
  assert.deepEqual(tencentRequest(origin, "zone-demo", event), {
    ZoneId: "zone-demo",
    Type: "purge_cache_tag",
    Targets: keys,
    CacheTag: { Domains: ["shop.example"] },
  });
  assert.equal(
    tencentSubmission({
      Response: { JobId: "job", FailedList: [{ Target: keys[1] }] },
    }),
    "partial",
  );
  assert.equal(
    tencentSubmission({ Response: { JobId: "job", FailedList: [] } }),
    "accepted",
  );
  assert.equal(
    tencentSubmission({ Response: { JobId: "job" } }),
    "failed_or_unknown",
  );
  assert.throws(() =>
    declaration(
      "tencent",
      origin,
      Array.from({ length: 100 }, (_, i) => String(i)),
    ),
  );
});

test("EdgeOne history must match the job, tag type and target", () => {
  const record = {
    JobId: "job",
    Type: "purge_cache_tag",
    Target: keys[0],
    Status: "success",
  };
  assert.equal(tencentTaskStatus("job", keys[0], [record]), "success");
  assert.equal(tencentTaskStatus("job", keys[1], [record]), "unknown");
  assert.equal(tencentTaskStatus("other", keys[0], [record]), "unknown");
  assert.equal(
    tencentTaskStatus("job", keys[0], [{ ...record, Type: "purge_url" }]),
    "unknown",
  );
  assert.equal(
    tencentTaskStatus("job", keys[0], [{ ...record, Status: "failed" }]),
    "failed",
  );
  assert.equal(
    tencentTaskStatus("job", keys[0], [
      record,
      { ...record, Status: "failed" },
    ]),
    "unknown",
  );
});
