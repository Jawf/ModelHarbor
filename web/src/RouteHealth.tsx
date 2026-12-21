import { Fragment, useState } from "react";
import { Network } from "lucide-react";
import { Mark, type Tone } from "./Status";
import { cn } from "./Providers";
import type { Data } from "./api";

type Signal = {
  active: number;
  status: number | null;
  started: string | null;
  elapsed_ms: number | null;
  id: string | null;
  detail: string | null;
};
export type Health = {
  signals: Record<string, Signal>;
  cli: boolean;
  adapters: boolean;
};
type Stage = { label: string; value: string; tone: Tone };
export function routeStates(data: Data, health?: Health) {
  const providers = new Map(data.providers.map((p) => [p.id, p]));
  const pools = new Map<number, Data["accounts"]>();
  for (const a of data.accounts) {
    if (!pools.has(a.provider)) pools.set(a.provider, []);
    pools.get(a.provider)!.push(a);
  }
  return data.routes
    .filter((r) => r.enabled)
    .map((route) => {
      const provider = providers.get(route.provider);
      const base = provider?.base ?? "";
      const pool = pools.get(route.provider) ?? [];
      const ready = pool.filter((a) => a.state === "可用");
      const free = ready.reduce(
        (n, a) => n + Math.max(0, a.capacity - a.active),
        0,
      );
      const signal = health?.signals?.[route.id];
      const running = signal?.active ?? 0;
      const blocked = !data.bases.includes(base)
        ? "地址未授权"
        : base === cn && health && !health.cli
          ? "CLI 未安装"
          : base.startsWith("cpa://") && health && !health.adapters
            ? "适配器未安装"
            : "";
      const full = base === cn && !data.cli_free;
      const poolReason = !pool.length
        ? "未添加账号"
        : pool.some((a) => a.state === "额度已达上限")
          ? "额度耗尽"
          : pool.some((a) => a.state === "授权异常")
            ? "授权失效"
            : pool.some((a) => a.state === "冷却中")
              ? "冷却中"
              : "已暂停";
      const capacity =
        ready.length === 0
          ? poolReason
          : !free
            ? "并发已满"
            : full
              ? "CLI 繁忙"
              : ready.length + " / " + pool.length + " 可用";
      const poolTone: Tone =
        !ready.length && poolReason !== "冷却中"
          ? "error"
          : !free || full
            ? "warn"
            : "ok";
      const status = signal?.status;
      const failure = !!status && status >= 400;
      const observed =
        !!status &&
        (status !== 429 ||
          !signal?.detail?.includes("112") ||
          pool.some((a) => a.state === "额度已达上限"));
      const unavailable = !!blocked || ready.length === 0;
      const response: Tone =
        unavailable && !running
          ? "unknown"
          : !observed
            ? "unknown"
            : failure
              ? status === 429
                ? "warn"
                : "error"
              : "ok";
      const stages: Stage[] = [
        {
          label: "网关服务",
          value: data.runtime.draining ? "排空中" : health ? "正常" : "待确认",
          tone: data.runtime.draining ? "warn" : health ? "ok" : "unknown",
        },
        {
          label: "模型路由",
          value: blocked || "已上线",
          tone: blocked ? "error" : "ok",
        },
        { label: "账号池", value: capacity, tone: poolTone },
        {
          label: "上游响应",
          value:
            unavailable && !running
              ? "等待恢复"
              : !observed
                ? running
                  ? "请求中"
                  : "待验证"
                : failure
                  ? "HTTP " + status
                  : "正常",
          tone: response,
        },
      ];
      const issue = data.runtime.draining
        ? "网关已暂停接收新请求，等待在途请求结束。"
        : blocked
          ? "检查服务商地址及适配器安装。"
          : poolTone !== "ok"
            ? !ready.length
              ? "检查账号池的授权、额度或启用状态。"
              : "当前没有空闲并发，请稍后重试。"
            : failure && observed
              ? signal?.detail || "上次调用失败，请检查上游连接。"
              : "";
      const tone: Tone = data.runtime.draining
        ? "warn"
        : !health
          ? "unknown"
          : blocked
            ? "error"
            : poolTone !== "ok"
              ? poolTone
              : response;
      return {
        blocked,
        upstreamFailed: response === "error" || response === "warn",
        busy: poolTone === "warn" && ready.length > 0,
        route,
        provider,
        signal,
        stages,
        tone,
        issue,
        running,
        observed,
      };
    });
}
export function RouteHealth({
  lines,
  failed,
  go,
}: {
  lines: ReturnType<typeof routeStates>;
  failed: boolean;
  go: (page: number) => void;
}) {
  const [pin, select] = useState(0);
  const current =
    lines.find((l) => l.route.id === pin) ??
    lines.find((l) => l.running) ??
    lines.find((l) => l.issue) ??
    lines.find((l) => l.observed) ??
    lines[0];
  const signal = current?.signal;
  const active = !!current?.running && !failed;
  const tone = failed ? "unknown" : (current?.tone ?? "unknown");
  return (
    <section className="box flowCard">
      <header>
        <h2>
          <Network />
          路由链路
        </h2>
        {current && (
          <select
            aria-label="查看模型线路"
            value={current.route.id}
            onChange={(e) => select(Number(e.target.value))}
          >
            {lines.map((l) => (
              <option key={l.route.id} value={l.route.id}>
                {l.route.alias} · {l.provider?.name} ·{" "}
                {l.busy
                  ? "满载"
                  : l.issue
                    ? "需检查"
                    : l.tone === "ok"
                      ? "正常"
                      : "待验证"}
              </option>
            ))}
          </select>
        )}
      </header>
      {!current ? (
        <p>
          暂无已上线线路。
          <button className="text" onClick={() => go(3)}>
            发布模型
          </button>
        </p>
      ) : (
        <div className="flowView" data-state={tone} data-active={active}>
          <div className="routeFlow">
            {current.stages.map((s, i) => (
              <Fragment key={s.label}>
                {i > 0 && <span className="flowRail" aria-hidden="true" />}
                <div className="flowNode" data-tone={s.tone}>
                  <Mark tone={s.tone} />
                  <span>{s.label}</span>
                  <b>{s.value}</b>
                </div>
              </Fragment>
            ))}
          </div>
          <div className="flowResult" role="status">
            <strong>
              <Mark tone={tone} />
              {failed
                ? "状态同步失败"
                : tone === "ok"
                  ? "链路正常"
                  : current.busy
                    ? "并发已满"
                    : current.issue
                      ? "需要检查"
                      : "待验证"}
            </strong>
            {active && <span>{current.running} 个请求处理中</span>}
            {current.issue && !failed ? (
              <span>{current.issue}</span>
            ) : !failed && current.observed && signal?.started ? (
              <span>
                最近响应{" "}
                {new Date(signal.started).toLocaleString("zh-CN", {
                  month: "2-digit",
                  day: "2-digit",
                  hour12: false,
                  hour: "2-digit",
                  minute: "2-digit",
                })}
                {signal.elapsed_ms != null
                  ? " · " + signal.elapsed_ms + " ms"
                  : ""}
              </span>
            ) : (
              !active &&
              !failed && <span>近 24 小时暂无有效响应，可在接入指南测试。</span>
            )}
          </div>
        </div>
      )}
    </section>
  );
}
