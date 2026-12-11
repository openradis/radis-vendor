import test from "node:test";
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { once } from "node:events";
import { spawn, type ChildProcess } from "node:child_process";
import { mkdtemp, writeFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { handler } from "../examples/netlify/purge.mts";
import { providerKey } from "./providers.mts";

const binary = process.env.RADIS_VENDOR_BIN;
test(
  "the actual custom bridge and the external function agree on authentication, event and acceptance",
  { skip: !binary, timeout: 20000 },
  async () => {
    const origin = "https://shop.example",
      incoming = "fixture-application",
      outgoing = "fixture-receiver";
    const site = "00112233-4455-6677-8899-aabbccddeeff";
    const sent: unknown[] = [];
    let providerStatus = 202;
    const receive = handler(
      {
        origin,
        siteId: site,
        deployAlias: "preview-1",
        incoming: outgoing,
        providerToken: "fixture-only",
      },
      async (_url, init) => {
        sent.push(JSON.parse(String(init?.body)));
        return new Response(null, { status: providerStatus });
      },
    );
    const receiver = createServer(async (req, res) => {
      const chunks: Buffer[] = [];
      for await (const chunk of req) chunks.push(chunk);
      const reply = await receive(
        new Request("http://localhost/receiver", {
          method: "POST",
          headers: {
            "content-type": String(req.headers["content-type"]),
            authorization: String(req.headers.authorization),
          },
          body: Buffer.concat(chunks).toString(),
        }),
      );
      res.writeHead(reply.status).end();
    });
    const directory = await mkdtemp(join(tmpdir(), "radis-custom-"));
    let bridge: ChildProcess | undefined;
    try {
      receiver.listen(0, "127.0.0.1");
      await once(receiver, "listening");
      const listening = receiver.address();
      assert.ok(listening && typeof listening !== "string");
      const reserve = createServer();
      reserve.listen(0, "127.0.0.1");
      await once(reserve, "listening");
      const address = reserve.address();
      assert.ok(address && typeof address !== "string");
      await new Promise<void>((resolve) => reserve.close(() => resolve()));
      const conf = [
        "[listen]",
        'address = "127.0.0.1:' + address.port + '"',
        "[auth]",
        'token_env = "RADIS_FIXTURE_IN"',
        'invalidate_origins = ["' + origin + '"]',
        "[[targets]]",
        'name = "staging-worker"',
        'kind = "custom"',
        "[targets.custom]",
        'url = "http://127.0.0.1:' + listening.port + '/receiver"',
        'token_env = "RADIS_FIXTURE_OUT"',
        "operator_declares_synchronous = false",
      ].join("\n");
      const path = join(directory, "config.toml");
      await writeFile(path, conf);
      bridge = spawn(binary!, ["--config", path], {
        env: {
          ...process.env,
          RADIS_FIXTURE_IN: incoming,
          RADIS_FIXTURE_OUT: outgoing,
        },
        stdio: ["ignore", "ignore", "pipe"],
      });
      let banner = "";
      bridge.stderr!.on("data", (chunk) => {
        banner += chunk.toString();
      });
      await once(bridge, "spawn");
      const url = "http://127.0.0.1:" + address.port + "/vendor/invalidate";
      let ready = false;
      for (let i = 0; i < 100 && !ready; i++) {
        try {
          await (
            await fetch(url, { signal: AbortSignal.timeout(100) })
          ).arrayBuffer();
          ready = true;
        } catch {
          await new Promise((resolve) => setTimeout(resolve, 30));
        }
      }
      assert.ok(ready, "radis-vendor listener did not start");
      assert.match(
        banner,
        /adapter custom \(verified against a real account: false\)/,
      );
      const post = () =>
        fetch(url, {
          method: "POST",
          headers: {
            Authorization: "Bearer " + incoming,
            "RADIS-Invalidation-Origin": JSON.stringify(origin),
            "Cache-Group-Invalidation": '"product:42"',
          },
        });
      const accepted = await post();
      assert.equal(accepted.status, 202);
      assert.match(await accepted.text(), /"accepted"/);
      assert.deepEqual(sent, [
        {
          site_id: site,
          deploy_alias: "preview-1",
          domain: "shop.example",
          cache_tags: [providerKey(origin, "product:42")],
        },
      ]);
      providerStatus = 429;
      const failed = await post();
      assert.equal(failed.status, 503);
      await failed.arrayBuffer();
      providerStatus = 202;
      const retry = await post();
      assert.equal(retry.status, 202);
      await retry.arrayBuffer();
      assert.equal(sent.length, 3);
    } finally {
      if (
        bridge?.pid &&
        bridge.exitCode === null &&
        bridge.signalCode === null
      ) {
        const done = once(bridge, "exit");
        bridge.kill("SIGKILL");
        await done;
      }
      receiver.closeAllConnections();
      await new Promise<void>((resolve) => receiver.close(() => resolve()));
      await rm(directory, { recursive: true, force: true });
    }
  },
);
