// Mount as a Netlify Function on an operator-controlled staging deployment.
import { createHash, timingSafeEqual } from "node:crypto";
import { netlifyBody } from "../../verification/providers.mts";

type Settings = {
  origin: string;
  siteId: string;
  deployAlias: string;
  incoming: string;
  providerToken: string;
};

export function handler(settings: Settings, send: typeof fetch = fetch) {
  return async (request: Request): Promise<Response> => {
    if (request.method !== "POST")
      return new Response(null, { status: 405, headers: { allow: "POST" } });
    if (
      !settings.incoming ||
      !settings.providerToken ||
      settings.incoming === settings.providerToken
    )
      return new Response(null, { status: 503 });
    const digest = (value: string) =>
      createHash("sha256").update(value).digest();
    if (
      !timingSafeEqual(
        digest(request.headers.get("authorization") ?? ""),
        digest("Bearer " + settings.incoming),
      )
    ) {
      return new Response(null, { status: 401 });
    }
    if (
      request.headers
        .get("content-type")
        ?.split(";")[0]
        .trim()
        .toLowerCase() !== "application/json"
    ) {
      return new Response(null, { status: 415 });
    }
    const reader = request.body?.getReader();
    if (!reader) return new Response(null, { status: 400 });
    let body;
    try {
      const parts: Uint8Array[] = [];
      let count = 0;
      for (;;) {
        const chunk = await reader.read();
        if (chunk.done) break;
        count += chunk.value.length;
        if (count > 32768) {
          await reader.cancel();
          return new Response(null, { status: 413 });
        }
        parts.push(chunk.value);
      }
      const input = JSON.parse(Buffer.concat(parts).toString("utf8"));
      body = netlifyBody(
        settings.origin,
        settings.siteId,
        settings.deployAlias,
        input,
      );
    } catch {
      return new Response(null, { status: 400 });
    }
    try {
      const result = await send("https://api.netlify.com/api/v1/purge", {
        method: "POST",
        redirect: "error",
        signal: AbortSignal.timeout(5000),
        headers: {
          authorization: "Bearer " + settings.providerToken,
          "content-type": "application/json",
        },
        body: JSON.stringify(body),
      });
      await result.body?.cancel();
      return new Response(null, { status: result.status === 202 ? 202 : 502 });
    } catch {
      return new Response(null, { status: 502 });
    }
  };
}

export default function purge(request: Request) {
  const env = process.env;
  return handler({
    origin: env.RADIS_ORIGIN ?? "",
    siteId: env.NETLIFY_SITE_ID ?? "",
    deployAlias: env.NETLIFY_DEPLOY_ALIAS ?? "",
    incoming: env.BRIDGE_RECEIVER_TOKEN ?? "",
    providerToken: env.NETLIFY_API_TOKEN ?? "",
  })(request);
}
