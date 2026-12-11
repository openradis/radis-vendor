import assert from "node:assert/strict";
import test from "node:test";
import {
  providerKey,
  tencentRequest,
  tencentURLNormalization,
} from "./providers.mts";

function describe(options: unknown) {
  return {
    Response: {
      RequestId: "example-request",
      ZoneSetting: {
        ZoneName: "shop.example",
        ZoneConfig: {
          URLNormalization: options,
          SmartRouting: { Switch: "on" },
        },
      },
    },
  };
}

test("EdgeOne reports only current URL normalization switches", () => {
  const flags = {
    Switch: "on",
    ConvertBackslashesToForwardSlashes: "off",
    CollapseConsecutiveSlashes: "on",
    PercentEncodeRequestParams: "off",
  };
  const options = Object.freeze({ ...flags, Extra: "omit" });
  assert.deepEqual(tencentURLNormalization(describe(options)), flags);
  assert.deepEqual(
    tencentURLNormalization(describe({ ...flags, Switch: "off" })),
    { Switch: "off" },
  );
});

test("EdgeOne does not infer defaults from partial or unrecognized settings", () => {
  const reply = describe({
    Switch: "on",
    CollapseConsecutiveSlashes: "off",
    PercentEncodeRequestParams: true,
  });
  assert.deepEqual(tencentURLNormalization(reply), {
    Switch: "on",
    ConvertBackslashesToForwardSlashes: "unknown",
    CollapseConsecutiveSlashes: "off",
    PercentEncodeRequestParams: "unknown",
  });
});

test("EdgeOne never treats a missing, invalid or failed lookup as disabled", () => {
  for (const reply of [
    null,
    {},
    { Response: { ZoneSetting: null } },
    {
      Response: {
        ...describe({ Switch: "off" }).Response,
        Error: { Code: "failed" },
      },
    },
    describe(null),
    describe([{ Switch: "on" }]),
    describe({ Switch: "ON" }),
    describe(Object.create({ Switch: "off" })),
  ]) {
    assert.deepEqual(tencentURLNormalization(reply), { Switch: "unknown" });
  }
});

test("EdgeOne observation metadata cannot widen or change the tag purge", () => {
  const origin = "https://shop.example";
  const event = {
    origin,
    tags: ["product:42"],
    URLNormalization: tencentURLNormalization(describe({ Switch: "on" })),
  };
  assert.deepEqual(tencentRequest(origin, "zone-demo", event), {
    ZoneId: "zone-demo",
    Type: "purge_cache_tag",
    Targets: [providerKey(origin, "product:42")],
    CacheTag: { Domains: ["shop.example"] },
  });
});
