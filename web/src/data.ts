import openai from "@lobehub/icons-static-svg/icons/openai.svg";
import claude from "@lobehub/icons-static-svg/icons/claude-color.svg";
import gemini from "@lobehub/icons-static-svg/icons/gemini-color.svg";
import deepseek from "@lobehub/icons-static-svg/icons/deepseek-color.svg";
import qwen from "@lobehub/icons-static-svg/icons/qwen-color.svg";
import kimi from "@lobehub/icons-static-svg/icons/kimi-color.svg";
export const providers = [
  {
    name: "OpenAI",
    logo: openai,
    model: "gpt-4.1",
    count: 12,
    req: 42836,
    ms: 324,
    ok: 99.98,
  },
  {
    name: "Anthropic",
    logo: claude,
    model: "claude-sonnet-4",
    count: 10,
    req: 32640,
    ms: 468,
    ok: 99.92,
  },
  {
    name: "Google Gemini",
    logo: gemini,
    model: "gemini-2.5-pro",
    count: 8,
    req: 20532,
    ms: 386,
    ok: 99.95,
  },
  {
    name: "DeepSeek",
    logo: deepseek,
    model: "deepseek-chat",
    count: 8,
    req: 16524,
    ms: 276,
    ok: 99.84,
  },
  {
    name: "通义千问",
    logo: qwen,
    model: "qwen-plus",
    count: 6,
    req: 9640,
    ms: 218,
    ok: 99.96,
  },
  {
    name: "Kimi",
    logo: kimi,
    model: "moonshot-v1-32k",
    count: 4,
    req: 6256,
    ms: 359,
    ok: 99.9,
  },
];
export const states = ["可用", "冷却中", "异常", "已暂停"];
export const colors = ["#12b591", "#f3ab3b", "#ed6664", "#a6b2c6"];
export const reasons = [
  "健康检查通过，可接收新请求",
  "达到上游速率限制，等待下一次健康检查",
  "凭据需要更新，暂时停止分配",
  "运维人员暂停了新请求分配",
];
export const accounts = providers.flatMap((p, i) =>
  Array.from({ length: p.count }, (_, j) => {
    const status = [
      [0, 7],
      [1, 4],
      [3, 1],
      [4, 2],
    ].some(([x, y]) => x === i && y === j)
      ? 1
      : (i === 1 && j === 7) || (i === 3 && j === 4)
        ? 2
        : i === 5 && j === 3
          ? 3
          : 0;
    return {
      id:
        ["openai", "claude", "gemini", "deepseek", "qwen", "kimi"][i] +
        "-prod-" +
        String(j + 1).padStart(2, "0"),
      p,
      status,
      active: status ? 0 : (13 * i + 7 * j + 2) % 21,
      limit: 32,
    };
  }),
);
export type Account = (typeof accounts)[number];
export const windows = ["近 1 小时", "近 6 小时", "近 24 小时", "近 7 天"];
export const factor = [0.055, 0.298, 1, 6.5];
export const number = (v: number) => Math.round(v).toLocaleString("en-US");
