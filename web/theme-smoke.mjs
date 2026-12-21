import { chromium } from "playwright-core";
import fs from "node:fs";
import assert from "node:assert/strict";
const browser = await chromium.launch({
  executablePath:
    process.env.CHROME ||
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
});
const base = "http://127.0.0.1:3418";
try {
  for (const width of [1440, 390]) {
    const page = await browser.newPage({
      viewport: { width, height: width === 390 ? 720 : 900 },
    });
    page.setDefaultTimeout(6500);
    const button = (name) => page.getByRole("button", { name, exact: true });
    const click = (name) => button(name).click();
    const menu = async () => {
      if (width === 390 && !(await page.locator("aside").isVisible()))
        await click("打开导航");
    };
    const go = async (name) => {
      await menu();
      await page.locator("nav button").filter({ hasText: name }).click();
    };
    const check = async (theme) => {
      assert.equal(
        await page.locator("html").getAttribute("data-theme"),
        theme,
      );
      assert(
        await page.evaluate(
          () => document.documentElement.scrollWidth <= innerWidth,
        ),
      );
    };
    const errors = [];
    page.on("pageerror", (e) => errors.push(e.name));
    await page.goto(base);
    await page.locator(".login").waitFor();
    await check("light");
    await click("深色");
    await page.reload();
    await page.locator(".login").waitFor();
    await check("dark");
    await page
      .locator("[name=password]")
      .fill(fs.readFileSync(".local/admin", "utf8").trim());
    await click("登录");
    await page.locator(".dailyBars").waitFor();
    await check("dark");
    await page.screenshot({ path: ".tools/dark" + width + ".png" });
    await menu();
    const rect = await button("深色").boundingBox();
    assert(
      rect.x < 220 &&
        rect.y > 500 &&
        rect.y + rect.height <= page.viewportSize().height,
    );
    await click("浅色");
    await check("light");
    await click("深色");
    await go("账号池");
    await page.screenshot({ path: ".tools/pool-dark" + width + ".png" });
    await go("供应商");
    await click("添加供应商");
    await page.locator("dialog .providerGrid").waitFor();
    await page.screenshot({ path: ".tools/modal-dark" + width + ".png" });
    await page.keyboard.press("Escape");
    for (const n of [
      "计价倍率",
      "模型发布",
      "应用密钥",
      "请求日志",
      "用量统计",
      "操作审计",
      "性能基线",
      "接入指南",
    ]) {
      await go(n);
      await check("dark");
    }
    await page.reload();
    await page.locator(".dailyBars").waitFor();
    await check("dark");
    await menu();
    await click("浅色");
    await page.reload();
    await page.locator(".dailyBars").waitFor();
    await check("light");
    await click("退出");
    assert.deepEqual(errors, []);
    await page.close();
    console.log("PASS theme", width);
  }
} finally {
  await browser.close();
}
