// Synthetic requests only. No configuration accepts an external URL or credential.
import http from "node:http";
import os from "node:os";
import { performance as clock } from "node:perf_hooks";
import { setTimeout as sleep } from "node:timers/promises";
const base = "http://127.0.0.1:3417";
const agent = new http.Agent({ keepAlive: true, maxSockets: 64 });
const health = async () => {
  const s = await (await fetch(base + "/healthz")).json();
  if (!s.fixture || s.active !== 0) throw Error("Expected idle fixture");
};
function sample(path, stream, cancel = false) {
  return new Promise((resolve, reject) => {
    const start = clock.now();
    const req = http.request(
      base + "/bench/" + path,
      {
        method: "POST",
        agent,
        headers: { "Content-Type": "application/json" },
        timeout: 5000,
      },
      (r) => {
        let first,
          body = "";
        if (r.statusCode !== 200) {
          r.resume();
          reject(Error("status " + r.statusCode));
          return;
        }
        r.on("data", (c) => {
          first ??= clock.now();
          body += c;
          if (cancel) {
            r.destroy();
            resolve();
          }
        });
        r.on("error", reject);
        r.on("end", () => {
          const ok = stream
            ? body.endsWith("data: [DONE]\n\n") &&
              body
                .split("\n\n")
                .slice(0, -2)
                .map((x) => JSON.parse(x.slice(6)).choices[0].delta.content)
                .join("") === "ok".repeat(8)
            : JSON.parse(body).choices[0].message.content === "ok";
          if (!ok) return reject(Error("incomplete fixture"));
          resolve([first - start, clock.now() - start]);
        });
      },
    );
    req.on("error", reject);
    req.on("timeout", () => req.destroy(Error("timeout")));
    req.end(JSON.stringify({ stream }));
  });
}
const fmt = (x) => Number(x.toFixed(3));
const quantile = (a, p) => fmt(a[Math.ceil(a.length * p) - 1]);
async function run(path, stream, clients, n) {
  const values = [];
  let failures = 0;
  const start = clock.now();
  await Promise.all(
    Array.from({ length: clients }, async () => {
      for (let i = 0; i < n; i++) {
        try {
          values.push(await sample(path, stream));
        } catch {
          failures++;
        }
      }
    }),
  );
  const duration = clock.now() - start;
  const results = {
    path,
    stream,
    clients,
    requests: n * clients,
    failures,
    rps: fmt((values.length * 1000) / duration),
  };
  for (const [i, name] of ["first", "end"].entries()) {
    const a = values.map((x) => x[i]).sort((a, b) => a - b);
    for (const p of [50, 95, 99]) results[name + p] = quantile(a, p / 100);
  }
  if (failures) process.exitCode = 1;
  return results;
}
await health();
await sample("proxy", true, true);
await sleep(150);
await health();
const rows = [];
for (const stream of [false, true])
  for (const c of [1, 32]) {
    for (const path of ["direct", "proxy"])
      await run(path, stream, c, stream ? 2 : 20);
    for (let round = 1; round <= 3; round++) {
      for (const path of round === 2
        ? ["proxy", "direct"]
        : ["direct", "proxy"]) {
        const row = await run(
          path,
          stream,
          c,
          stream ? (c === 1 ? 15 : 10) : c === 1 ? 600 : 100,
        );
        rows.push({ round, ...row });
        await health();
      }
    }
  }
agent.destroy();
console.log(
  JSON.stringify(
    {
      date: new Date(),
      cpu: os.cpus()[0].model,
      platform: os.platform(),
      arch: os.arch(),
      node: process.version,
      unit: "ms",
      cancelReleased: true,
      rows,
    },
    null,
    2,
  ),
);
