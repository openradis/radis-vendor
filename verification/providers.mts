// Pure request builders. Calling these functions never sends a provider request.
import { createHash } from "node:crypto";

export type Envelope = { origin: string; tags: string[] };

export function scopedHost(origin: string): string {
  const url = new URL(origin);
  if (
    url.protocol !== "https:" ||
    url.port ||
    url.origin !== origin ||
    url.hostname.length > 253 ||
    !url.hostname
      .split(".")
      .every((label) => /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/.test(label))
  ) {
    throw new Error("configure a canonical default-port HTTPS origin");
  }
  return url.hostname;
}

export function providerKey(origin: string, group: string): string {
  if (
    typeof group !== "string" ||
    !group.length ||
    group.length > 256 ||
    /[^\x20-\x7e]/.test(group)
  ) {
    throw new Error("invalid RADIS group");
  }
  return (
    "r1" +
    createHash("sha256")
      .update("radis-provider-key-v1\0" + origin + "\0" + group)
      .digest("hex")
  );
}

function keys(origin: string, input: Envelope): string[] {
  scopedHost(origin);
  if (
    !input ||
    input.origin !== origin ||
    !Array.isArray(input.tags) ||
    input.tags.length === 0 ||
    input.tags.length > 256
  ) {
    throw new Error("expected 1–256 groups for the configured origin");
  }
  return [...new Set(input.tags.map((group) => providerKey(origin, group)))];
}

export function declaration(
  provider: string,
  origin: string,
  groups: string[],
): Record<string, string> {
  const tags = keys(origin, { origin, tags: groups });
  // A single Alibaba cache tag is the scope of the documented origin example.
  const profiles: Record<string, [string, number]> = {
    google: ["Cache-Tag", 50],
    vercel: ["Vercel-Cache-Tag", 128],
    netlify: ["Netlify-Cache-Tag", 500],
    alibaba: ["CacheTag", 1],
    tencent: ["Cache-Tag", 1000],
  };
  const profile = Object.hasOwn(profiles, provider)
    ? profiles[provider]
    : undefined;
  if (!profile || tags.length > profile[1])
    throw new Error("unsupported declaration or tag count");
  const value = tags.join(",");
  if (provider === "tencent" && value.length > 6144)
    throw new Error("EdgeOne tag header exceeds 6 KB");
  // Google counts tag bytes, excluding delimiters; each projected key is 66 bytes.
  if (provider === "google" && tags.length * 66 > 4096)
    throw new Error("Cloud CDN tags exceed 4 KiB");
  const strings = [...new Set(groups)].map(
    (group) => '"' + group.replace(/["\\]/g, "\\$&") + '"',
  );
  return { "Cache-Groups": strings.join(", "), [profile[0]]: value };
}

export function googleBatches(origin: string, input: Envelope) {
  const tags = keys(origin, input);
  const batches = [];
  for (let i = 0; i < tags.length; i += 10) {
    batches.push({
      host: scopedHost(origin),
      cacheTags: tags.slice(i, i + 10),
    });
  }
  return batches;
}

export function googleOperation(op: {
  status?: string;
  name?: string;
  error?: unknown;
  httpErrorStatusCode?: number;
}) {
  if (!op.name || op.error || op.httpErrorStatusCode)
    return "failed_or_unknown";
  if (op.status === "DONE") return "provider_completed";
  return op.status === "PENDING" || op.status === "RUNNING"
    ? "accepted"
    : "unknown";
}

export function netlifyBody(
  origin: string,
  siteId: string,
  deployAlias: string,
  input: Envelope,
) {
  if (
    !/^[a-f0-9]{8}(-[a-f0-9]{4}){3}-[a-f0-9]{12}$/i.test(siteId) ||
    !/^[a-z0-9]+(?:-[a-z0-9]+)*$/.test(deployAlias)
  )
    throw new Error("configure a site ID and deploy alias");
  return {
    site_id: siteId,
    deploy_alias: deployAlias,
    domain: scopedHost(origin),
    cache_tags: keys(origin, input),
  };
}

export function vercelRequest(
  origin: string,
  project: string,
  team: string,
  target: "preview" | "production",
  method: "delete" | "invalidate",
  input: Envelope,
) {
  if (
    !/^prj_[A-Za-z0-9]+$/.test(project) ||
    !/^team_[A-Za-z0-9]+$/.test(team) ||
    !["preview", "production"].includes(target) ||
    !["delete", "invalidate"].includes(method)
  ) {
    throw new Error(
      "configure the Vercel project, team, environment and operation",
    );
  }
  const tags = keys(origin, input);
  if (tags.length > 16)
    throw new Error("Vercel REST accepts at most 16 tags per request");
  const url = new URL(
    "https://api.vercel.com/v1/edge-cache/" +
      (method === "delete"
        ? "dangerously-delete-by-tags"
        : "invalidate-by-tags"),
  );
  url.searchParams.set("projectIdOrName", project);
  url.searchParams.set("teamId", team);
  return { url: url.href, body: { target, tags } };
}

export function alibabaRequest(origin: string, input: Envelope) {
  const tags = keys(origin, input);
  // This foundation exercises one tag and ordinary validator-based refresh.
  if (tags.length !== 1)
    throw new Error("this Alibaba example supports one tag per call");
  return { DomainName: scopedHost(origin), CacheTag: tags[0], Force: false };
}

type EdgeOneSwitch = "on" | "off" | "unknown";

export type EdgeOneURLNormalization =
  | { Switch: "off" | "unknown" }
  | {
      Switch: "on";
      ConvertBackslashesToForwardSlashes: EdgeOneSwitch;
      CollapseConsecutiveSlashes: EdgeOneSwitch;
      PercentEncodeRequestParams: EdgeOneSwitch;
    };

// Use the DescribeL7AccSetting reply for the same zone as the staging run.
// Only report observed settings. Never pass these fields to CreatePurgeTask.
export function tencentURLNormalization(
  reply: unknown,
): EdgeOneURLNormalization {
  function field(value: unknown, key: string): unknown {
    if (
      value &&
      typeof value === "object" &&
      !Array.isArray(value) &&
      Object.hasOwn(value, key)
    )
      return (value as Record<string, unknown>)[key];
  }
  const response = field(reply, "Response");
  if (field(response, "Error") !== undefined) return { Switch: "unknown" };
  const config = field(field(response, "ZoneSetting"), "ZoneConfig");
  const options = field(config, "URLNormalization");
  function flag(key: string): EdgeOneSwitch {
    const value = field(options, key);
    return value === "on" || value === "off" ? value : "unknown";
  }
  const state = flag("Switch");
  if (state !== "on") return { Switch: state };
  return {
    Switch: state,
    ConvertBackslashesToForwardSlashes: flag(
      "ConvertBackslashesToForwardSlashes",
    ),
    CollapseConsecutiveSlashes: flag("CollapseConsecutiveSlashes"),
    PercentEncodeRequestParams: flag("PercentEncodeRequestParams"),
  };
}

export function tencentRequest(origin: string, zone: string, input: Envelope) {
  if (!/^zone-[a-z0-9]+$/.test(zone))
    throw new Error("configure one EdgeOne zone ID");
  return {
    ZoneId: zone,
    Type: "purge_cache_tag",
    Targets: keys(origin, input),
    CacheTag: { Domains: [scopedHost(origin)] },
  };
}

export function tencentSubmission(response: {
  Response?: { Error?: unknown; JobId?: string; FailedList?: unknown[] };
}) {
  const value = response.Response;
  if (!value || value.Error || !Array.isArray(value.FailedList))
    return "failed_or_unknown";
  if (value.FailedList.length) return value.JobId ? "partial" : "rejected";
  return value.JobId ? "accepted" : "unknown";
}

// Inspect records returned for the configured zone. Callers retain pages, times
// and raw receipts; absence or conflicting statuses leave the target unresolved.
export function tencentTaskStatus(
  job: string,
  target: string,
  rows: { JobId: string; Type: string; Target: string; Status: string }[],
): string {
  const statuses = new Set(
    rows
      .filter(
        (row) =>
          row.JobId === job &&
          row.Type === "purge_cache_tag" &&
          row.Target === target,
      )
      .map((row) => row.Status),
  );
  if (!job || !target || statuses.size !== 1) return "unknown";
  const [status] = statuses;
  return ["processing", "success", "failed", "timeout", "canceled"].includes(
    status,
  )
    ? status
    : "unknown";
}
