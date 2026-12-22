import { chromium } from "playwright-core";
import fs from "node:fs";
import assert from "node:assert/strict";
const browser = await chromium.launch({
  executablePath:
    process.env.CHROME ||
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
});
const admin = fs.readFileSync(".local/admin", "utf8").trim();
const base = "http://127.0.0.1:3418";
const id = "ui-" + Date.now();
try {
  for (const width of [1440, 390]) {
    const p = await browser.newPage({ viewport: { width, height: 900 } });
    p.setDefaultTimeout(3500);
    const button = (name) => p.getByRole("button", { name, exact: true });
    const go = async (n) => {
      if (width === 390) await button("打开导航").click();
      await p.locator("nav button").filter({ hasText: n }).click();
    };
    const errors = [];
    p.on("pageerror", (e) => errors.push(e.message));
    p.on("dialog", (d) => d.accept());
    await p.goto(base);
    await p.locator("[name=password]").fill(admin);
    await button("登录").click();
    await p.locator(".summaryLive").waitFor();
    await p.locator(".dailyBars").waitFor();
    assert.equal(await p.locator(".dailyBars button").count(), 7);
    await button("30 天").click();
    assert.equal(await p.locator(".dailyBars button").count(), 30);
    await p.getByLabel("趋势指标").selectOption("tokens");
    assert.equal(await p.getByText("签到", { exact: false }).count(), 0);
    assert.equal(await p.getByText("快速接入", { exact: true }).count(), 0);
    await p.screenshot({ path: ".tools/live" + width + ".png" });
    assert(
      await p.evaluate(
        () => document.documentElement.scrollWidth <= innerWidth,
      ),
    );
    await go("账号池");
    if (width === 1440) {
      const field = (k) => p.locator("dialog [name=" + k + "]");
      await button("添加账号").click();
      await field("name").fill(id);
      await field("secret").fill("sample-ui");
      await button("确认添加账号").click();
      const row = p.locator("tbody tr").filter({ hasText: id });
      await button("调整并发 " + id).click();
      await field("capacity").fill("3");
      await button("确认调整并发").click();
      await row.getByText("0 / 3 · 调整").waitFor();
      await row.getByText("暂停", { exact: true }).click();
      await row.getByText("已暂停").waitFor();
      await p.reload();
      await go("账号池");
      await row.getByText("已暂停").waitFor();
      await go("模型发布");
      assert.equal(await button("发布模型").count(), 0);
      const snapshot = await (await p.request.get(base + "/admin/data")).json();
      const pool = snapshot.accounts.find((a) => a.name === id);
      const temp = "del-" + Date.now();
      for (const alias of [id, temp]) {
        const r = await p.request.post(base + "/admin/change", {
          data: {
            action: "route",
            alias,
            provider: pool.provider,
            upstream: "model-x",
            priority: 10,
          },
        });
        assert(r.ok());
      }
      await p.reload();
      await go("模型发布");
      await row.waitFor();
      const tempRow = p.locator("tbody tr").filter({ hasText: temp });
      await tempRow.waitFor();
      await tempRow.getByText("删除", { exact: true }).click();
      await tempRow.waitFor({ state: "detached" });
      await go("应用密钥");
      await button("签发密钥").click();
      await field("name").fill(id);
      await field("alias").selectOption({ label: id });
      await button("确认签发密钥").click();
      assert((await p.locator(".token").innerText()).startsWith("mh-"));
      await button("已保存").click();
      await row.getByText("撤销", { exact: true }).click();
      await row.getByText("已撤销").waitFor();
    }
    for (const n of [
      "供应商",
      "请求日志",
      "用量统计",
      "操作审计",
      "性能基线",
      "接入指南",
    ]) {
      await go(n);
      assert.equal(await p.locator("h1").innerText(), n);
      assert(
        await p.evaluate(
          () => document.documentElement.scrollWidth <= innerWidth,
        ),
      );
    }
    await go("请求日志");
    await p.reload();
    await p.locator("h1").waitFor();
    assert.equal(await p.locator("h1").innerText(), "请求日志");
    assert.equal(
      await p.locator('nav button[aria-current="page"]').innerText(),
      "请求日志",
    );
    await button("退出").click();
    await p.locator("[name=password]").waitFor();
    assert.deepEqual(errors, []);
    console.log("PASS", width);
    await p.close();
  }
} finally {
  await browser.close();
}
