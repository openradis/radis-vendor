import {
  declaration,
  vercelRequest,
  type Envelope,
} from "../../verification/providers.mts";

export function publicProduct(origin: string, price: number): Response {
  return Response.json(
    { product: 42, price },
    {
      headers: {
        "Cache-Control": "public, max-age=0",
        "Vercel-CDN-Cache-Control": "max-age=300",
        ...declaration("vercel", origin, ["product:42"]),
      },
    },
  );
}

type Settings = { origin: string; teamId: string; token: string };
type Operation = "invalidate" | "delete";

async function submit(
  call: ReturnType<typeof vercelRequest>,
  token: string,
  send: typeof fetch,
) {
  if (typeof token !== "string" || !/^[\x21-\x7e]+$/.test(token))
    throw new Error("configure a scoped Vercel token");
  try {
    const result = await send(call.url, {
      method: "POST",
      redirect: "error",
      signal: AbortSignal.timeout(5000),
      headers: {
        authorization: "Bearer " + token,
        "content-type": "application/json",
      },
      body: JSON.stringify(call.body),
    });
    await result.body?.cancel().catch(() => {});
    return result.status;
  } catch {
    // Transport errors can contain request details and can follow acceptance.
    return null;
  }
}

// Call from a trusted worker after a committed edit; never expose the token to the browser.
export async function purgeProduct(
  settings: Settings & { projectId: string },
  event: Envelope,
  mode: Operation,
  send = fetch,
) {
  const call = vercelRequest(
    settings.origin,
    settings.projectId,
    settings.teamId,
    "preview",
    mode,
    event,
  );
  const status = await submit(call, settings.token, send);
  if (status === null) throw new Error("Vercel acceptance is unknown");
  if (status !== 200) throw new Error("Vercel returned HTTP " + status);
  return { outcome: "accepted", operation: mode };
}

type Receipt = {
  projectId: string;
  operation: Operation;
  outcome: "accepted" | "rejected" | "unknown" | "skipped";
  status: number | null;
};

// A same-team rewrite inherits the child's tags, including their original scope.
// Check the child's actual read before retrying a parent. Even after two 200s,
// background revalidation can refill the parent with a stale child response.
export async function purgeRewrittenProduct(
  settings: Settings & { childProjectId: string; parentProjectIds: string[] },
  event: Envelope,
  mode: Operation,
  send = fetch,
): Promise<Receipt[]> {
  const { origin, teamId, token, childProjectId, parentProjectIds } = settings;
  if (!Array.isArray(parentProjectIds) || !parentProjectIds.length)
    throw new Error("configure at least one rewrite parent");
  const projects = [childProjectId, ...parentProjectIds];
  if (
    typeof teamId !== "string" ||
    projects.some((id) => typeof id !== "string") ||
    new Set(projects).size !== projects.length
  )
    throw new Error("configure one team and distinct Vercel project IDs");

  // Validate every target before the first send. Never infer scope from a rewrite URL.
  const calls = projects.map((projectId) =>
    vercelRequest(origin, projectId, teamId, "preview", mode, event),
  );
  const receipts: Receipt[] = [];
  for (const [i, call] of calls.entries()) {
    const target = { projectId: projects[i], operation: mode };
    if (i > 0 && receipts[0].outcome !== "accepted") {
      receipts.push({ ...target, outcome: "skipped", status: null });
      continue;
    }
    const status = await submit(call, token, send);
    let outcome: Receipt["outcome"] = "unknown";
    if (status === 200) outcome = "accepted";
    else if (status !== null && status >= 400 && status < 500 && status !== 408)
      outcome = "rejected";
    receipts.push({ ...target, outcome, status });
  }
  return receipts;
}
