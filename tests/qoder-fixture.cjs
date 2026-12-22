// Only launched by MH_TEST. No network or user profile.
const assert = require("node:assert/strict");
const args = process.argv.slice(2);
assert.equal(process.cwd(), require("fs").realpathSync(process.env.HOME));
const fs = require("node:fs");
const auth = ".qoder-cn/.auth";
if (args[0] === "--sdk") {
  assert(!process.env.QODERCN_PERSONAL_ACCESS_TOKEN);
  let userId;
  require("node:readline")
    .createInterface({ input: process.stdin })
    .on("line", (line) => {
      const { request_id, request } = JSON.parse(line);
      if (request.subtype === "daemon.initialize") {
        assert.equal(request.daemon_protocol_version, 2);
        if (request.auth.type === "qodercli") {
          assert(fs.existsSync(auth + "/user"));
          userId = "cn-browser-007";
        } else {
          assert.equal(request.auth.type, "accessToken");
          assert.equal(request.auth.accessToken, "test-domestic-pat");
          userId = "cn-pat-008";
        }
      } else if (request.subtype === "daemon.get_usage_info") {
        console.log(
          JSON.stringify({
            type: "control_response",
            response: {
              subtype: "success",
              request_id,
              response: {
                usage: {
                  isQuotaExceeded: false,
                  totalUsagePercentage: 25,
                  userId: "private",
                  userQuota: { remaining: 75, total: 100 },
                },
              },
            },
          }),
        );
        return;
      } else if (request.subtype === "daemon.get_models") {
        assert.equal(request.fetchStrategy, "live");
        console.log(
          JSON.stringify({
            type: "control_response",
            response: {
              subtype: "success",
              request_id,
              response: {
                models: [
                  {
                    modelId: "auto",
                    displayName: "Auto",
                    priceFactor: 1.5,
                    isFree: true,
                    maxInputTokens: 64000,
                    originalPriceFactor: 2,
                  },
                  { modelId: "Test Model", isFree: true },
                ],
              },
            },
          }),
        );
        return;
      } else assert.equal(request.subtype, "daemon.account_info");
      console.log(
        JSON.stringify({
          type: "control_response",
          response: {
            subtype: "success",
            request_id,
            response:
              request_id === "init"
                ? {}
                : {
                    account: {
                      userId,
                      email: userId + "@example.org",
                      organization: "not-user",
                    },
                  },
          },
        }),
      );
    });
  return;
}
if (args[0] === "login") {
  assert(!process.env.QODERCN_PERSONAL_ACCESS_TOKEN);
  console.log(
    "https://qoder.cn/device/selectAccounts?nonce=test&challenge=mock&challenge_method=S256&client_id=fixture",
  );
  setTimeout(() => {
    fs.mkdirSync(auth, { recursive: true });
    fs.writeFileSync(auth + "/machine_id", "fixture-id");
    fs.writeFileSync(auth + "/user", "fixture-device-login");
  }, 400);
  return;
}
if (process.env.QODERCN_PERSONAL_ACCESS_TOKEN) {
  assert.equal(process.env.QODERCN_PERSONAL_ACCESS_TOKEN, "test-domestic-pat");
  assert(!fs.existsSync(auth + "/user"));
} else {
  assert.equal(fs.readFileSync(auth + "/machine_id", "utf8"), "fixture-id");
  const token = fs.readFileSync(auth + "/user", "utf8");
  if (args.includes("--list-models")) {
    assert(["fixture-device-login", "fixture-refreshed"].includes(token));
    fs.writeFileSync(auth + "/user", "fixture-refreshed");
  } else assert(["fixture-device-login", "fixture-refreshed"].includes(token));
}
if (args.includes("--list-models")) {
  console.log("MODEL\nauto\nTest Model");
} else {
  for (const flag of ["--no-session-persistence", "--strict-mcp-config"])
    assert(args.includes(flag));
  for (const [key, value] of Object.entries({
    "--tools": "",
    "--model": "auto",
    "--output-format": "stream-json",
    "--max-model-request-retries": "0",
  })) {
    assert.equal(args[args.indexOf(key) + 1], value);
  }
  const text = require("fs").readFileSync(0, "utf8");
  const emit = (o) => console.log(JSON.stringify(o));
  if (text.includes("badmodel")) {
    console.error("Invalid model fixture-secret");
    process.exitCode = 1;
  } else if (text.includes("unauthed"))
    emit({
      type: "assistant",
      error: "authentication_failed",
      message: { content: [{ type: "text", text: "fixture-secret" }] },
    });
  else if (text.includes("networkissue"))
    emit({
      type: "result",
      is_error: true,
      result: "fetch failed fixture-secret",
    });
  else if (text.includes("exhausted"))
    emit({
      type: "result",
      subtype: "error_during_execution",
      is_error: true,
      error_code: "112",
      errors: [
        'inference.remoteChat.stream failed (403): {"pricingUrl":"fixture-secret"}',
      ],
    });
  else if (text.includes("quota")) emit({ type: "error", status: 429 });
  else if (text.includes("expired")) emit({ type: "error", status: 401 });
  else {
    if (text.includes("delta"))
      emit({
        type: "stream_event",
        event: { delta: { type: "text_delta", text: "你好" } },
      });
    if (!text.includes("finalonly"))
      for (const t of ["你", "好"])
        emit({
          type: "assistant",
          message: { content: [{ type: "text", text: t }] },
        });
    if (!text.includes("truncated"))
      emit({
        type: "result",
        subtype: "success",
        result: "你好",
        total_cost_usd: 0.002,
        total_credits: 0.1,
        usage: {
          input_tokens:
            text.includes("nometer") || text.includes("estimated") ? 0 : 4,
          output_tokens:
            text.includes("nometer") || text.includes("estimated") ? 0 : 2,
          cache_read_input_tokens: 1,
          ...(text.includes("estimated") ? { context_usage_ratio: 0.001 } : {}),
        },
      });
  }
}
