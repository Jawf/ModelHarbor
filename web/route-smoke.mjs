import { chromium } from "playwright-core";
import fs from "node:fs";
import assert from "node:assert/strict";
const browser = await chromium.launch({
  executablePath:
    process.env.CHROME ||
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
});
try {
  const p = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  p.setDefaultTimeout(5000);
  let posts = 0;
  p.on("request", (r) => {
    if (r.method() === "POST" && !r.url().endsWith("/login")) posts++;
  });
  let scenario = "normal";
  await p.route("**/admin/data", async (r) => {
    const res = await r.fetch();
    if (!res.ok()) return r.fulfill({ response: res });
    const d = await res.json();
    const q = d.providers.find((v) => v.base === "qodercn://cn");
    const account = d.accounts.find((v) => v.provider === q.id);
    d.providers = [q];
    d.routes = [1, 2].map((id) => ({
      id,
      alias: "model-" + id,
      enabled: true,
      provider: q.id,
    }));
    d.accounts = [
      {
        ...account,
        enabled: true,
        active: 0,
        capacity: 2,
        state: scenario === "quota" ? "额度已达上限" : "可用",
        quota_failed: false,
        catalog_failed: false,
        quota: {
          exceeded: scenario === "quota",
          shared: true,
          total: 20000,
          remaining: 13502,
          used: 6498,
          percent: 32.49,
        },
      },
    ];
    d.cli_free = 4;
    await r.fulfill({ response: res, json: d });
  });
  await p.route("**/admin/dashboard", async (r) => {
    const res = await r.fetch();
    const d = await res.json();
    const ok = {
      active: 0,
      status: 200,
      started: new Date().toISOString(),
      elapsed_ms: 321,
    };
    d.signals = {
      1: { ...ok, active: scenario === "running" ? 1 : 0 },
      2: { ...ok, status: scenario === "error" ? 502 : null },
    };
    await r.fulfill({ response: res, json: d });
  });
  await p.goto("http://127.0.0.1:3418");
  await p
    .locator("[name=password]")
    .fill(fs.readFileSync(".local/admin", "utf8").trim());
  await p.getByRole("button", { name: "登录", exact: true }).click();
  const flow = p.locator(".flowView");
  const picker = p.getByLabel("查看模型线路");
  const style = () =>
    p
      .locator(".flowRail")
      .first()
      .evaluate((el) => getComputedStyle(el, "::before").animationName);
  const show = async (value, state) => {
    scenario = value;
    await p.reload();
    await p.locator('.flowView[data-state="' + state + '"]').waitFor();
  };
  await flow.getByText("链路正常").waitFor();
  assert.equal(await p.locator(".noticeBox").count(), 0);
  assert.equal(await p.getByText("回放动画").count(), 0);
  assert.equal(await style(), "none");
  assert.equal(await flow.locator(".flowNode[data-tone=ok]").count(), 4);
  assert.equal(await p.locator(".checkList .stateMark").count(), 6);
  assert(
    (await p.locator(".quotaReadout").first().innerText()).includes(
      "13,502 / 20,000",
    ),
  );
  await p.locator(".dash").screenshot({ path: ".tools/current.png" });
  await picker.selectOption("2");
  assert.equal(await flow.getAttribute("data-state"), "unknown");
  await show("error", "error");
  assert.equal(await p.locator(".noticeBox").count(), 1);
  await picker.selectOption("1");
  assert.equal(await flow.getAttribute("data-state"), "ok");
  assert.equal(await p.locator(".noticeBox").count(), 1);
  await show("quota", "error");
  await p
    .locator(".noticeBox")
    .getByText(/额度已达/)
    .first()
    .waitFor();
  await show("running", "ok");
  assert.equal(await style(), "routeTravel");
  await p.getByRole("button", { name: "深色", exact: true }).click();
  await p.setViewportSize({ width: 390, height: 820 });
  await p
    .locator(".flowCard")
    .screenshot({ path: ".tools/current-mobile.png" });
  await p.emulateMedia({ reducedMotion: "reduce" });
  assert.equal(await style(), "none");
  assert.equal(posts, 0);
  console.log(
    "PASS health, icons, quota, unresolved alerts, in-flight only, reduced motion and no inference",
  );
} finally {
  await browser.close();
}
