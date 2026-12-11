// Disposable origin. Change its edition file locally to perform the one mutation.
import { createServer } from "node:http";
import { readFileSync } from "node:fs";
import { declaration, scopedHost } from "./providers.mts";

const [origin, provider, editionFile, port = "3400"] = process.argv.slice(2);
scopedHost(origin);
const scenario = JSON.parse(
  readFileSync(new URL("./scenario.json", import.meta.url), "utf8"),
);
const routes = new Map<
  string,
  { group: string; before: string; after: string }
>(
  scenario.routes.map(
    (row: { path: string; group: string; before: string; after: string }) => [
      row.path,
      row,
    ],
  ),
);
const declarations = new Map(
  [...routes].map(([path, route]) => [
    path,
    declaration(provider, origin, [route.group]),
  ]),
);
const counts = new Map<string, number>();

const server = createServer((req, res) => {
  const path = req.url ?? "";
  const route = routes.get(path);
  if (req.method !== "GET" || !route) {
    res.writeHead(404, { "Cache-Control": "no-store" }).end();
    return;
  }
  let edition = "";
  try {
    edition = readFileSync(editionFile, "utf8").trim();
  } catch {
    /* return 503 for absent state */
  }
  if (edition !== "before" && edition !== "after") {
    res.writeHead(503, { "Cache-Control": "no-store" }).end();
    return;
  }
  const count = (counts.get(path) ?? 0) + 1;
  counts.set(path, count);
  console.log(JSON.stringify({ path, edition, originReads: count }));
  res
    .writeHead(200, {
      ...declarations.get(path),
      "Content-Type": "text/plain; charset=utf-8",
      "Cache-Control": "public, max-age=0, s-maxage=300, must-revalidate",
    })
    .end(route[edition] + "\n");
});
server.listen(Number(port), "127.0.0.1", () =>
  console.log("Origin listening", server.address()),
);
