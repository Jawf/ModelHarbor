import { chromium } from "playwright-core";
import fs from "node:fs";
import assert from "node:assert/strict";
const browser = await chromium.launch({
  executablePath:
    process.env.CHROME ||
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
});
try {
  const p = await browser.newPage();
  p.setDefaultTimeout(15000);
  let gatewayCalls = 0;
  p.on("request", (r) => {
    if (r.url().endsWith("/admin/gateway")) gatewayCalls++;
  });
  const button = (name) => p.getByRole("button", { name, exact: true });
  await p.goto("http://127.0.0.1:3418");
  await p
    .locator("[name=password]")
    .fill(fs.readFileSync(".local/admin", "utf8").trim());
  await button("登录").click();
  await p.locator(".runtimeNotice").filter({ hasText: "单机灰度" }).waitFor();
  p.once("dialog", (d) => d.accept());
  await button("开始排空").click();
  try {
    await button("恢复接流").waitFor();
    assert.equal(
      (await p.request.get("http://127.0.0.1:3418/readyz")).status(),
      503,
    );
    await p.locator('.flowView[data-state="warn"]').waitFor();
  } finally {
    await button("恢复接流").click();
    await button("开始排空").waitFor();
  }
  assert.equal(
    (await p.request.get("http://127.0.0.1:3418/readyz")).status(),
    200,
  );
  await button("用量统计").click();
  await p.getByText("用量明细", { exact: true }).waitFor();
  await p.locator("table tbody tr").first().waitFor();
  await button("接入指南").click();
  await p.getByText(/灰度模式仅接受/).waitFor();
  assert.equal(gatewayCalls, 0);
  await button("退出").click();
  console.log("PASS canary drain, resume, usage and scoped-only access");
} finally {
  await browser.close();
}
