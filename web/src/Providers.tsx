import codebuddy from "@lobehub/icons-static-svg/icons/codebuddy-color.svg";
import workbuddy from "@lobehub/icons-static-svg/icons/workbuddy-color.svg";
import qwen from "@lobehub/icons-static-svg/icons/qwen-color.svg";
import doubao from "@lobehub/icons-static-svg/icons/doubao-color.svg";
import trae from "@lobehub/icons-static-svg/icons/trae-color.svg";
import qoder from "@lobehub/icons-static-svg/icons/qoder-color.svg";
import openai from "@lobehub/icons-static-svg/icons/openai.svg";
import { ChevronRight } from "lucide-react";
import type { Data } from "./api";

export const cn = "qodercn://cn";
const presets: Record<
  string,
  {
    title: string;
    icon: string;
    hint: string;
    token?: string;
    browser?: boolean;
  }
> = {
  "cpa://workbuddy": {
    title: "WorkBuddy 国内版",
    icon: codebuddy,
    hint: "CodeBuddy · 浏览器登录",
    browser: true,
  },
  "cpa://workbuddy-intl": {
    title: "WorkBuddy 国际版",
    icon: workbuddy,
    hint: "WorkBuddy AI · 授权",
    browser: true,
  },
  "cpa://qwen": {
    title: "Qwen 通义",
    icon: qwen,
    hint: "chat.qwen.ai · 令牌导入",
    token: "Qwen 访问令牌",
  },
  "cpa://trae": {
    title: "Trae CN",
    icon: trae,
    hint: "豆包通行证 · 浏览器登录",
    browser: true,
  },
  "cpa://trae-legacy": {
    title: "Trae 旧版",
    icon: trae,
    hint: "独立账号 · 浏览器登录",
    browser: true,
  },
  [cn]: {
    title: "Qoder CN",
    icon: qoder,
    hint: "国内版 · 登录或 PAT",
    token: "Qoder CN 个人访问令牌（PAT）",
    browser: true,
  },
  "cpa://qoder-intl": {
    title: "Qoder 国际版",
    icon: qoder,
    hint: "国际版 · 登录或 PAT",
    token: "Qoder 国际版 PAT",
    browser: true,
  },
  "cpa://qwenwork": {
    title: "千问办公",
    icon: qwen,
    hint: "QwenWork · 钉钉扫码",
    browser: true,
  },
  "cpa://doubao": {
    title: "豆包 / 豆包工作",
    icon: doubao,
    hint: "豆包账号 · 扫码登录",
    browser: true,
  },
};
export function preset(base: string) {
  return presets[base];
}
export function Brand({ base }: { base: string }) {
  return (
    <img className="providerLogo" src={preset(base)?.icon ?? openai} alt="" />
  );
}
export function Providers({
  data,
  select,
  busy,
}: {
  data: Data;
  select: (base: string, id?: number) => void;
  busy: boolean;
}) {
  const list = [
    ...Object.keys(presets).filter((b) => data.bases.includes(b)),
    ...data.bases.filter((b) => !preset(b)),
  ];
  return (
    <div className="providerGrid">
      {list.map((base) => {
        const spec = preset(base),
          existing = data.providers.find((p) => p.base === base);
        return (
          <button
            type="button"
            key={base}
            disabled={busy}
            onClick={() => select(base, existing?.id)}
          >
            <Brand base={base} />
            <span>
              <strong>{spec?.title ?? "OpenAI 兼容"}</strong>
              <small>{spec?.hint ?? base}</small>
            </span>
            {existing ? <em>加账号</em> : <ChevronRight />}
          </button>
        );
      })}
    </div>
  );
}
