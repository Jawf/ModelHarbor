import { chromium } from "playwright-core";
import fs from "node:fs";
import assert from "node:assert/strict";
const browser = await chromium.launch({
  executablePath:
    process.env.CHROME ||
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
});
try {
  for (const width of [1440, 390, 1024]) {
    const page = await browser.newPage({ viewport: { width, height: 880 } });
    page.setDefaultTimeout(5000);
    const click = (name) =>
      page.getByRole("button", { name, exact: true }).click();
    const go = async (n) => {
      if (await page.getByRole("button", { name: "打开导航" }).isVisible())
        await click("打开导航");
      await page.locator("nav button").filter({ hasText: n }).click();
    };
    // Simulate a first registration even on a reused fixture database.
    let registered = false;
    const target = "cpa://qwenwork";
    await page.route("**/admin/data", async (route) => {
      const response = await route.fetch();
      if (!response.ok()) return route.fulfill({ response });
      const data = await response.json();
      if (!registered)
        data.providers = data.providers.filter((p) => p.base !== target);
      await route.fulfill({ response, json: data });
    });
    await page.route("**/admin/change", async (route) => {
      assert.deepEqual(route.request().postDataJSON(), {
        action: "provider",
        name: "千问办公",
        base: target,
      });
      const snapshot = await (
        await page.request.get("http://127.0.0.1:3418/admin/data")
      ).json();
      registered = true;
      await route.fulfill({
        json: { id: snapshot.providers.find((p) => p.base === target).id },
      });
    });
    await page.goto("http://127.0.0.1:3418");
    await page
      .locator("[name=password]")
      .fill(fs.readFileSync(".local/admin", "utf8").trim());
    await click("登录");
    await page.locator(".summaryLive").waitFor();
    await go("供应商");
    const grid = page.locator(".directory .providerGrid");
    assert.equal(await grid.locator("button").count(), 10);
    await grid.getByText("千问办公").click();
    await click("确认添加供应商");
    await page.getByText("获取登录链接", { exact: true }).waitFor();
    assert.equal(
      await page.locator("dialog [name=provider] option:checked").innerText(),
      "qwenwork",
    );
    await page.keyboard.press("Escape");
    await go("供应商");
    await page.screenshot({ path: ".tools/services" + width + ".png" });
    await click("添加供应商");
    const modal = page.locator("dialog .providerGrid");
    assert.equal(await modal.locator("button").count(), 10);
    await modal.getByText("豆包 / 豆包工作").click();
    await page.getByText("获取登录链接", { exact: true }).waitFor();
    assert.equal(await page.locator("dialog [name=secret]").count(), 0);
    await page.keyboard.press("Escape");
    await go("供应商");
    await grid.getByText("Qwen 通义").click();
    await page.getByText("Qwen 访问令牌", { exact: false }).first().waitFor();
    await page.keyboard.press("Escape");
    await go("账号池");
    await page.getByLabel("按供应商筛选").selectOption({ label: "workbuddy" });
    await page.screenshot({ path: ".tools/account" + width + ".png" });
    assert((await page.locator(".accountList tbody tr").count()) > 0);
    await page
      .locator(".poolMetrics button")
      .filter({ hasText: "可用" })
      .click();
    assert.equal(await page.locator(".accountList tbody tr").count(), 1);
    await click("重置筛选");
    assert(
      await page.evaluate(
        () =>
          document.documentElement.scrollWidth <= innerWidth &&
          document.querySelector(".accountList .scroll").scrollWidth <=
            document.querySelector(".accountList .scroll").clientWidth,
      ),
    );
    await click("退出");
    await page.close();
    console.log("PASS providers", width);
  }
} finally {
  await browser.close();
}
