import { chromium } from "playwright-core";
import assert from "node:assert/strict";
const browser = await chromium.launch({
  executablePath:
    process.env.CHROME ||
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  headless: true,
});
try {
  for (const width of [1440, 1024, 390]) {
    const p = await browser.newPage({
      viewport: { width, height: width === 390 ? 844 : 960 },
    });
    p.setDefaultTimeout(2500);
    const errors = [];
    p.on("pageerror", (e) => errors.push(e.message));
    await p.goto("http://127.0.0.1:3416/?demo");
    await p.locator("h1").waitFor();
    await p.screenshot({
      path: ".tools/screen" + width + ".png",
      fullPage: true,
    });
    assert(
      await p.evaluate(
        () => document.documentElement.scrollWidth <= innerWidth,
      ),
    );
    const btn = (name) => p.getByRole("button", { name, exact: true });
    const goto = async (name) => {
      if (width <= 1030) await btn("打开导航").click();
      await p.locator("nav").getByText(name, { exact: false }).first().click();
    };
    await p.getByLabel("时间范围").selectOption("1");
    await p.locator(".metric").nth(2).click();
    await p.locator(".legend button").nth(2).click();
    assert.equal(await p.locator("tbody tr").count(), 2);
    await p.getByText("详情").first().click();
    await btn("模拟恢复").click();
    await btn("确认模拟恢复").click();
    assert.equal(await p.locator("tbody tr").count(), 1);
    await goto("事件记录");
    assert.match(await p.locator(".line").first().innerText(), /恢复/);
    await goto("路由模拟");
    await btn("模拟选路").click();
    assert.match(await p.locator(".note").innerText(), /已选/);
    await goto("性能基线");
    assert.equal(await p.locator("tbody tr").count(), 8);
    await p.locator(".search").click();
    await p.locator("dialog input").fill("openai-prod-01");
    await p.locator("dialog .line").first().click();
    await btn("暂停分配").click();
    await btn("确认暂停分配").click();
    await goto("网关总览");
    await p.locator(".pools tbody tr").first().click();
    assert.equal(await p.locator("tbody tr").count(), 12);
    assert.deepEqual(errors, []);
    console.log("OK", width);
    await p.close();
  }
} finally {
  await browser.close();
}
