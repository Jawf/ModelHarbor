// Self-contained benchmark. Only the isolated canary database and loopback fixture are used.
import http from "node:http";
import { readFileSync } from "node:fs";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { setTimeout as sleep } from "node:timers/promises";
import assert from "node:assert/strict";
const limit = 512;
const host = "127.0.0.1";
const agent = new http.Agent({
  keepAlive: true,
  maxSockets: 1024,
  maxFreeSockets: 768,
});
let cookie = "",
  key = "",
  hold = false,
  active = 0,
  peak = 0,
  calls = 0;
const waiting = new Set();
const fixture = http.createServer(async (req, res) => {
  if (req.url === "/v1/models") {
    res.end('{"data":[{"id":"local"}]}');
    return;
  }
  assert.equal(req.url, "/v1/chat/completions");
  assert.equal(req.headers.authorization, "Bearer synthetic-only");
  let raw = "";
  for await (const chunk of req) raw += chunk;
  const body = JSON.parse(raw);
  assert.equal(body.model, "local");
  calls++;
  active++;
  peak = Math.max(peak, active);
  let resume;
  res.once("close", () => {
    active--;
    if (resume) waiting.delete(resume);
  });
  if (body.stream) {
    res.setHeader("Content-Type", "text/event-stream");
    res.write('data: {"choices":[{"delta":{"content":"hello"}}]}\n\n');
  }
  if (hold)
    await new Promise((done) => {
      resume = done;
      waiting.add(done);
    });
  else await sleep(25);
  if (body.stream)
    res.end(
      'data: {"choices":[],"usage":{"total_tokens":5}}\n\ndata: [DONE]\n\n',
    );
  else
    res.end(
      '{"choices":[{"message":{"content":"hello"}}],"usage":{"total_tokens":3}}',
    );
});
function release() {
  hold = false;
  for (const done of waiting) done();
  waiting.clear();
}
function send(path, body, code = 200) {
  const start = performance.now();
  return new Promise((resolve, reject) => {
    const headers = { "content-type": "application/json" };
    if (path.startsWith("/admin/") && cookie) headers.cookie = cookie;
    if (path.startsWith("/v1/")) headers.authorization = "Bearer " + key;
    const req = http.request(
      { agent, host, port: 3418, path, method: body ? "POST" : "GET", headers },
      (res) => {
        let raw = "",
          first;
        res.on("data", (b) => {
          first ??= performance.now() - start;
          raw += b;
        });
        res.on("error", reject);
        res.on("end", () => {
          try {
            assert.equal(
              res.statusCode,
              code,
              path + " HTTP " + res.statusCode,
            );
            if (path === "/admin/login")
              cookie = res.headers["set-cookie"][0].split(";")[0];
            if (code === 200 && path === "/v1/chat/completions") {
              assert(res.headers["x-request-id"]);
              assert(raw.includes("hello") && raw.includes(alias));
              if (body.stream) assert(raw.endsWith("data: [DONE]\n\n"));
              return resolve({ first, elapsed: performance.now() - start });
            }
            resolve(JSON.parse(raw || "{}"));
          } catch (e) {
            reject(e);
          }
        });
      },
    );
    req.setTimeout(20000, () => req.destroy(Error("deadline")));
    req.on("error", reject);
    req.end(body ? JSON.stringify(body) : undefined);
  });
}
const alias = "load-" + Date.now();
const chat = (stream, code) =>
  send(
    "/v1/chat/completions",
    { model: alias, messages: [{ role: "user", content: "test" }], stream },
    code,
  );
const change = (action, fields) => send("/admin/change", { action, ...fields });
async function waitFor(test) {
  for (let n = 0; n < 500; n++) {
    if (test()) return;
    await sleep(20);
  }
  throw Error("wait deadline; held=" + waiting.size);
}
async function wave(stream) {
  peak = 0;
  const start = performance.now();
  const results = await Promise.all(
    Array.from({ length: limit }, () => chat(stream)),
  );
  report(stream ? "SSE" : "JSON", results, start);
}
function report(kind, results, start) {
  const seconds = (performance.now() - start) / 1000;
  const percentile = (field, q) =>
    +results
      .map((x) => x[field])
      .sort((a, b) => a - b)
      [Math.ceil(results.length * q) - 1].toFixed(1);
  console.log(
    JSON.stringify({
      kind,
      n: results.length,
      peak,
      rps: Math.round(results.length / seconds),
      first_p95_ms: percentile("first", 0.95),
      p50_ms: percentile("elapsed", 0.5),
      p95_ms: percentile("elapsed", 0.95),
      p99_ms: percentile("elapsed", 0.99),
    }),
  );
}
let proc;
try {
  fixture.listen(3419, host, 1024);
  await once(fixture, "listening");
  proc = spawn("target/release/modelharbor", [], {
    env: {
      ...process.env,
      MH_TEST: "1",
      MH_PROFILE: "production",
      MH_MAX_INFLIGHT: String(limit),
    },
    stdio: ["ignore", "pipe", "inherit"],
  });
  await Promise.race([
    once(proc.stdout, "data"),
    once(proc, "exit").then(() => {
      throw Error("canary startup failed");
    }),
  ]);
  await send("/livez", null, 204);
  await send("/healthz");
  await send("/admin/login", {
    password: readFileSync(".local/admin", "utf8").trim(),
  });
  const data = await send("/admin/data");
  assert(data.runtime.production && data.runtime.limit === limit);
  assert.deepEqual(data.bases, ["http://127.0.0.1:3419/v1"]);
  await send("/admin/gateway", { op: "get" }, 403);
  const provider =
    data.providers[0]?.id ??
    (await change("provider", { name: "fixture", base: data.bases[0] })).id;
  for (let i = 0; i < 2; i++) {
    if (!data.accounts.some((a) => a.name === "load-" + i))
      await change("account", {
        provider,
        name: "load-" + i,
        capacity: 256,
        secret: "synthetic-only",
      });
  }
  await change("route", { provider, alias, upstream: "local", priority: 1 });
  const app = await change("app", { alias, name: alias });
  key = app.key;
  await send("/readyz");
  const visible = await send("/v1/models");
  assert.equal(visible.data.length, 1);
  await send("/v1/chat/completions", { model: "different", messages: [] }, 403);
  // Prime the Magpie-side connection pool in batches below the host accept backlog.
  hold = true;
  const primed = [];
  for (let batch = 0; batch < limit / 32; batch++) {
    for (let i = 0; i < 32; i++) primed.push(chat(false));
    await Promise.race([
      waitFor(() => waiting.size === primed.length),
      ...primed,
    ]);
  }
  release();
  await Promise.all(primed);
  console.log("PASS ramped 512 connections");
  for (let n = 0; n < 3; n++) {
    await wave(false);
    await wave(true);
  }
  peak = 0;
  const samples = [];
  const start = performance.now();
  let continuousTokens = 0;
  await Promise.all(
    Array.from({ length: limit }, async (_, index) => {
      let stream = index % 2 === 0;
      do {
        samples.push(await chat(stream));
        continuousTokens += stream ? 5 : 3;
        stream = !stream;
      } while (performance.now() - start < 30000);
    }),
  );
  report("mixed-30s", samples, start);
  for (const stream of [false, true]) {
    peak = 0;
    hold = true;
    const held = Promise.all(Array.from({ length: limit }, () => chat(stream)));
    const arrived = waitFor(() => waiting.size === limit);
    await Promise.race([held, arrived]);
    assert.equal(waiting.size, limit);
    const full = await send("/admin/data");
    assert.equal(full.runtime.active, limit);
    assert.equal(
      full.accounts.reduce((sum, a) => sum + a.active, 0),
      limit,
    );
    const before = calls;
    await Promise.all(Array.from({ length: 128 }, () => chat(false, 503)));
    assert.equal(calls, before);
    await send("/admin/drain", { enabled: true });
    await send("/readyz", null, 503);
    await chat(false, 503);
    release();
    await held;
    await send("/admin/drain", { enabled: false });
    await send("/readyz");
    const after = await send("/admin/data");
    assert.equal(after.runtime.active, 0);
    assert.equal(after.stats[0].pending, 0);
    console.log(
      "PASS",
      stream ? "SSE" : "JSON",
      "held",
      peak,
      "rejected before forwarding 128, drained, resumed",
    );
  }
  const usage = (await send("/admin/data")).usage.filter(
    (r) => r.model === alias,
  );
  assert.equal(
    usage.reduce((s, r) => s + r.success, 0),
    calls,
  );
  assert.equal(
    usage.reduce((s, r) => s + r.tokens, 0),
    limit * 3 + 4 * limit * 8 + continuousTokens,
  );
  hold = true;
  const last = chat(true);
  await waitFor(() => waiting.size === 1);
  const exit = once(proc, "exit");
  proc.kill("SIGTERM");
  await sleep(100);
  release();
  await last;
  assert.equal((await exit)[0], 0);
  console.log(
    "PASS scoped application, metering, graceful SIGTERM, total forwarded",
    calls,
  );
} finally {
  release();
  agent.destroy();
  fixture.closeAllConnections();
  fixture.close();
  if (proc && proc.exitCode === null) proc.kill("SIGTERM");
}
