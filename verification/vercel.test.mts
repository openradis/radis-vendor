import assert from "node:assert/strict";
import test from "node:test";
import {
  publicProduct,
  purgeProduct,
  purgeRewrittenProduct,
} from "../examples/vercel/product.mts";

const settings = {
  origin: "https://child.example",
  teamId: "team_demo",
  token: "fixture",
  childProjectId: "prj_child",
  parentProjectIds: ["prj_store", "prj_catalog"],
};
const projects = [settings.childProjectId, ...settings.parentProjectIds];
const event = { origin: settings.origin, tags: ["product:42", "product:42"] };

test("rewrites use the child's declared key and one operation in each preview", async () => {
  const key = publicProduct(settings.origin, 79).headers.get(
    "Vercel-Cache-Tag",
  );
  assert.ok(key);
  for (const mode of ["invalidate", "delete"] as const) {
    const calls: Request[] = [];
    const receipts = await purgeRewrittenProduct(
      settings,
      event,
      mode,
      async (url, init) => {
        calls.push(new Request(url, init));
        return new Response(null, { status: 200 });
      },
    );
    assert.deepEqual(
      receipts,
      projects.map((projectId) => ({
        projectId,
        operation: mode,
        outcome: "accepted",
        status: 200,
      })),
    );
    const path =
      mode === "delete" ? "dangerously-delete-by-tags" : "invalidate-by-tags";
    assert.equal(calls.length, projects.length);
    for (const [i, request] of calls.entries()) {
      assert.equal(request.method, "POST");
      assert.equal(request.redirect, "error");
      assert.equal(
        request.url,
        `https://api.vercel.com/v1/edge-cache/${path}?projectIdOrName=${projects[i]}&teamId=team_demo`,
      );
      assert.deepEqual(await request.json(), {
        target: "preview",
        tags: [key],
      });
    }
  }
});

test("an invalid target, event or token stops the entire rewrite before dispatch", async () => {
  let calls = 0;
  const send = async () => {
    calls++;
    return new Response(null, { status: 200 });
  };
  for (const change of [
    { teamId: "" },
    { childProjectId: "bad" },
    { parentProjectIds: [] },
    { parentProjectIds: ["prj_store", "bad"] },
    { parentProjectIds: ["prj_store", "prj_store"] },
    { parentProjectIds: ["prj_child"] },
    { token: " " },
  ]) {
    await assert.rejects(() =>
      purgeRewrittenProduct({ ...settings, ...change }, event, "delete", send),
    );
  }
  for (const change of [
    { origin: "https://parent.example" },
    { tags: [] },
    { tags: Array.from({ length: 17 }, (_, i) => String(i)) },
  ]) {
    await assert.rejects(() =>
      purgeRewrittenProduct(
        settings,
        { ...event, ...change },
        "invalidate",
        send,
      ),
    );
  }
  assert.equal(calls, 0);
});

test("a rejected or uncertain child leaves all parents explicitly skipped", async () => {
  for (const status of [403, 429, 204, 408, 503, null]) {
    let calls = 0;
    const receipts = await purgeRewrittenProduct(
      settings,
      event,
      "delete",
      async () => {
        calls++;
        if (status === null)
          throw new Error("transport details " + settings.token);
        return new Response(null, { status });
      },
    );
    assert.equal(calls, 1);
    assert.deepEqual(receipts, [
      {
        projectId: settings.childProjectId,
        operation: "delete",
        outcome: status === 403 || status === 429 ? "rejected" : "unknown",
        status,
      },
      ...settings.parentProjectIds.map((projectId) => ({
        projectId,
        operation: "delete",
        outcome: "skipped",
        status: null,
      })),
    ]);
  }
});

test("parent failures keep independent receipts without retries or private details", async () => {
  const calls: string[] = [];
  const receipts = await purgeRewrittenProduct(
    {
      ...settings,
      parentProjectIds: [...settings.parentProjectIds, "prj_shop"],
    },
    event,
    "invalidate",
    async (url) => {
      const id = new URL(String(url)).searchParams.get("projectIdOrName")!;
      calls.push(id);
      if (id === "prj_store") throw new Error("timeout " + settings.token);
      return new Response("private response", {
        status: id === "prj_catalog" ? 429 : 200,
      });
    },
  );
  assert.deepEqual(calls, [...projects, "prj_shop"]);
  assert.deepEqual(receipts, [
    {
      projectId: "prj_child",
      operation: "invalidate",
      outcome: "accepted",
      status: 200,
    },
    {
      projectId: "prj_store",
      operation: "invalidate",
      outcome: "unknown",
      status: null,
    },
    {
      projectId: "prj_catalog",
      operation: "invalidate",
      outcome: "rejected",
      status: 429,
    },
    {
      projectId: "prj_shop",
      operation: "invalidate",
      outcome: "accepted",
      status: 200,
    },
  ]);
});

test("the single-project worker keeps its throwing interface and sanitizes transport errors", async () => {
  await assert.rejects(
    () =>
      purgeProduct(
        { ...settings, projectId: "prj_store" },
        event,
        "delete",
        async () => {
          throw new Error(settings.token);
        },
      ),
    { message: "Vercel acceptance is unknown" },
  );
});
