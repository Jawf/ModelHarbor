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
    await go("供应商");
    const field = (k) => p.locator("dialog [name=" + k + "]");
    if (!(await p.getByText("Qoder CN · 国内版", { exact: true }).count())) {
      await button("添加供应商").click();
      await p
        .locator("dialog .providerGrid")
        .getByText("Qoder CN", { exact: true })
        .click();
      assert.equal(await field("name").inputValue(), "Qoder CN");
      await button("确认添加供应商").click();
      await field("provider").waitFor();
      await p.keyboard.press("Escape");
      await go("供应商");
    }
    await p.getByText("Qoder CN · 国内版", { exact: true }).waitFor();
    await go("账号池");
    await button("添加账号").click();
    await field("provider").selectOption({ label: "Qoder CN" });
    await p
      .getByText(/Qoder CN 个人访问令牌/)
      .first()
      .waitFor();
    assert.equal(await field("capacity").inputValue(), "1");
    assert.equal(await field("secret").getAttribute("type"), "password");
    assert(
      await p
        .locator("dialog")
        .evaluate((el) => el.scrollWidth <= el.clientWidth),
    );
    const name = id + "-" + width;
    await field("name").fill(name);
    await field("secret").fill("cn:test-domestic-pat");
    await button("确认添加账号").click();
    await p
      .locator("tbody tr")
      .filter({ hasText: name })
      .getByText("拉取模型")
      .click();
    await button("单独发布 auto").click();
    assert.equal(await field("upstream").inputValue(), "auto");
    assert.equal(
      await field("provider").locator("option:checked").innerText(),
      "Qoder CN",
    );
    await p.reload();
    await go("账号池");
    await button("添加账号").click();
    await field("provider").selectOption({ label: "Qoder CN" });
    await field("name").fill(name + "-browser");
    await button("浏览器登录").click();
    assert.equal(await field("secret").count(), 0);
    await button("获取登录链接").click();
    const link = p.locator("dialog .deviceAuth a");
    await link.waitFor();
    assert.equal(
      new URL(await link.getAttribute("href")).origin,
      "https://qoder.cn",
    );
    assert.equal(await link.getAttribute("rel"), "noopener noreferrer");
    assert(
      await p
        .locator("dialog")
        .evaluate((el) => el.scrollWidth <= el.clientWidth),
    );
    await p
      .locator("tbody tr")
      .filter({ hasText: name + "-browser" })
      .getByText("拉取模型")
      .click({ timeout: 6500 });
    await button("单独发布 auto").waitFor();
    // Simulate a large dynamic upstream catalog. The publish endpoint is real.
    await p.reload();
    await go("账号池");
    const idSearch = p.getByPlaceholder("搜索账号、登录名 或供应商");
    await idSearch.fill("cn-pat-008@example.org");
    await p.getByRole("columnheader", { name: "登录名" }).waitFor();
    await p
      .locator("tbody tr")
      .filter({ hasText: name })
      .getByText("cn-pat-008@example.org")
      .waitFor();
    assert.equal(await p.getByText("cn-browser-007@example.org").count(), 0);
    await idSearch.fill("");
    const first = name + "-north-a",
      second = name + "-north-b",
      third = name + "-south";
    const models = [
      "auto",
      first,
      first,
      second,
      third,
      ...Array.from({ length: 995 }, (_, i) => name + "-extra-" + i),
    ];
    await p.route("**/admin/discover", (route) =>
      route.fulfill({ json: { models: [...new Set(models)], items: [] } }),
    );
    const discover = () =>
      p
        .locator("tbody tr")
        .filter({ hasText: name + "-browser" })
        .getByText("拉取模型")
        .click();
    await discover();
    const search = p.getByRole("searchbox");
    await search.fill("north");
    await p.getByLabel("全选当前结果 (2)").check();
    await search.fill("south");
    await p.getByLabel(third, { exact: true }).check();
    await button("只看已选 (3)").click();
    const alias = p.getByLabel(third + " 的对外模型名");
    await alias.fill(first);
    assert(await button("发布已选 (3)").isDisabled());
    await alias.fill(third + "-alias");
    await p.getByLabel("统一优先级").fill("5");
    assert(
      await p
        .locator("dialog")
        .evaluate((el) => el.scrollWidth <= el.clientWidth),
    );
    await p
      .locator("dialog")
      .screenshot({ path: ".tools/batch-" + width + ".png" });
    await button("发布已选 (3)").click();
    await p.getByText("已发布 3 个模型", { exact: false }).waitFor();
    await p
      .getByRole("cell", { name: third + "-alias", exact: true })
      .waitFor();
    await go("账号池");
    await discover();
    await search.fill("north");
    assert(await p.getByLabel(first, { exact: true }).isDisabled());
    assert(await p.getByLabel("全选当前结果 (0)").isDisabled());
    await button("关闭").click();
    await p.unroute("**/admin/discover");
    await go("计价倍率");
    await button("Qoder CN").click();
    const data = await (await p.request.get(base + "/admin/data")).json();
    const chosen = data.accounts.find((a) => a.name === name + "-browser");
    await p.getByLabel("目录账号").selectOption(String(chosen.id));
    await p.getByText("1.5x", { exact: true }).waitFor();
    await p.getByText("免费", { exact: true }).waitFor();
    await p
      .locator(".rateBook")
      .screenshot({ path: ".tools/rates-" + width + ".png" });
    assert(
      await p.evaluate(
        () => document.documentElement.scrollWidth <= innerWidth,
      ),
    );
    await button("批量发布").click();
    await button("单独发布 auto").waitFor();
    await button("关闭").click();
    const change = async (payload) => {
      const r = await p.request.post(base + "/admin/change", { data: payload });
      assert(r.ok());
      return r.json();
    };
    await change({
      action: "route",
      alias: name + "-quick",
      provider: chosen.provider,
      upstream: "auto",
      priority: 5,
    });
    const app = await change({
      action: "app",
      name: name + "-quick",
      alias: name + "-quick",
    });
    try {
      await p.reload();
      await go("接入指南");
      await p.getByLabel("已发布模型").selectOption({ label: name + "-quick" });
      await button("复制密钥").waitFor();
      const defaultKey = await p
        .locator(".quickTest input[type=password]")
        .inputValue();
      assert(
        defaultKey.startsWith("mh-") &&
          !(await p.locator(".quickTest").textContent()).includes(defaultKey),
      );
      assert(
        (await p.locator(".quickTest").textContent()).includes(base + "/v1"),
      );
      await button("发送测试").click();
      await p
        .locator(".testResult")
        .getByText("你好", { exact: true })
        .waitFor();
      await p.locator(".quickTest input[type=password]").fill(app.key);
      await p.getByLabel("提示词").fill("hello ' test");
      await button("发送测试").click();
      await p
        .locator(".testResult")
        .getByText("你好", { exact: true })
        .waitFor();
      const output = await p.locator(".testResult").innerText();
      assert(
        output.includes("HTTP 200") &&
          output.includes("6 tokens") &&
          output.includes("请求 ID"),
      );
      assert(!(await p.locator(".quickTest").textContent()).includes(app.key));
      await p.locator(".quickTest input[type=password]").fill("mh-invalid");
      await button("发送测试").click();
      await p
        .locator(".testResult")
        .getByText(/HTTP 401/)
        .waitFor();
      await p.locator(".quickTest input[type=password]").fill("");
      await p
        .locator(".quickTest")
        .screenshot({ path: ".tools/quick-" + width + ".png" });
      assert(
        await p.evaluate(
          () => document.documentElement.scrollWidth <= innerWidth,
        ),
      );
    } finally {
      await change({ action: "revoke", id: app.id });
    }
    assert.deepEqual(errors, []);
    console.log("PASS Qoder CN", width);
    await p.close();
  }
} finally {
  await browser.close();
}
