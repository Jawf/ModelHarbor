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
  await p.route("**/admin/data", async (r) => {
    const res = await r.fetch();
    if (!res.ok()) return r.fulfill({ response: res });
    const d = await res.json();
    const first = d.accounts[0];
    d.requests = [200, 0, 429, 503].map((status, i) => ({
      app: "开发助手",
      model: "demo-model",
      account_id: i === 3 ? null : first.id,
      account: i === 3 ? null : first.name,
      id: "preview-" + i,
      started: new Date().toISOString(),
      first_ms: status === 200 ? 134 : null,
      elapsed_ms: status ? 321 : null,
      status,
      streaming: true,
    }));
    await r.fulfill({ response: res, json: d });
  });
  await p.goto("http://127.0.0.1:3418");
  await p
    .locator("[name=password]")
    .fill(fs.readFileSync(".local/admin", "utf8").trim());
  await p.getByRole("button", { name: "登录", exact: true }).click();
  const flow = p.locator(".flowView");
  const picker = p.getByLabel("查看路由请求");
  const rail = p.locator(".outbound");
  const style = () =>
    rail.evaluate((el) => {
      const css = getComputedStyle(el, "::before");
      return [css.animationName, css.animationIterationCount];
    });
  await flow.waitFor();
  assert.equal(await flow.getAttribute("data-state"), "success");
  const replay = p.getByRole("button", { name: "回放动画" });
  await replay.click();
  assert.deepEqual(await style(), ["routeTravel", "1"]);
  await p.locator(".flowCard").screenshot({ path: ".tools/flow.png" });
  await picker.selectOption("preview-1");
  assert.deepEqual(await style(), ["routeTravel", "infinite"]);
  await p.getByRole("button", { name: "深色" }).click();
  await p.setViewportSize({ width: 390, height: 820 });
  await picker.selectOption("preview-2");
  await p.locator(".flowCard").screenshot({ path: ".tools/flow-mobile.png" });
  assert.equal(await flow.getAttribute("data-state"), "failed");
  await picker.selectOption("preview-3");
  assert.equal((await style())[0], "none");
  await p.emulateMedia({ reducedMotion: "reduce" });
  await picker.selectOption("preview-0");
  assert.equal((await style())[0], "none");
  assert.equal(await replay.isVisible(), false);
  assert.equal(posts, 0);
  console.log(
    "PASS route animation, pending, failed, unassigned, reduced motion and zero POSTs",
  );
} finally {
  await browser.close();
}
