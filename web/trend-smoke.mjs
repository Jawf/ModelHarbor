import { chromium } from "playwright-core";
import fs from "node:fs";
import assert from "node:assert/strict";
const b = await chromium.launch({
  executablePath:
    process.env.CHROME ||
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
});
try {
  for (const width of [1440, 390]) {
    const p = await b.newPage({ viewport: { width, height: 940 } });
    p.setDefaultTimeout(8000);
    const errors = [];
    p.on("pageerror", (e) => errors.push(e.message));
    await p.goto("http://127.0.0.1:3418");
    await p
      .locator("[name=password]")
      .fill(fs.readFileSync(".local/admin", "utf8").trim());
    const button = (name) => p.getByRole("button", { name, exact: true });
    await button("登录").click();
    const trend = p.locator(".liveTrend");
    await trend.locator(".plot").waitFor();
    for (const period of ["1 小时", "6 小时", "7 天", "24 小时"]) {
      await trend.getByRole("button", { name: period, exact: true }).click();
      await trend
        .locator(".trendNote")
        .filter({ hasText: "近 " + period })
        .waitFor();
      for (const metric of [
        "请求总量",
        "成功率",
        "平均首字延迟",
        "Token 用量",
      ]) {
        await trend.locator(".metric").filter({ hasText: metric }).click();
        const plot = trend.locator(".plot");
        await plot.press("ArrowLeft");
        await trend.locator(".cross").filter({ hasText: metric }).waitFor();
        await plot.press("Escape");
        assert.equal(await trend.locator(".cross").count(), 0);
      }
    }
    await trend.locator(".metric").first().click();
    await trend.screenshot({ path: ".tools/trend" + width + ".png" });
    assert(
      await p.evaluate(
        () => document.documentElement.scrollWidth <= innerWidth,
      ),
    );
    await p.route("**/admin/trend?hours=1", (r) =>
      r.fulfill({
        json: { start: 0, step: 60000, points: Array(120).fill(null) },
      }),
    );
    await trend.getByRole("button", { name: "1 小时", exact: true }).click();
    await trend.getByText("暂无请求", { exact: true }).waitFor();
    assert.deepEqual(await trend.locator(".metric strong").allTextContents(), [
      "0",
      "—",
      "—",
      "—",
    ]);
    assert.deepEqual(errors, []);
    await button("退出").click();
    console.log("PASS trend", width);
    await p.close();
  }
} finally {
  await b.close();
}
