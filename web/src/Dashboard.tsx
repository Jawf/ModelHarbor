import { useEffect, useState } from "react";
import {
  AlertTriangle,
  AppWindow,
  CircleCheck,
  CircleX,
  Radio,
  RotateCcw,
  RefreshCw,
  Network,
  Database,
  Activity,
  Timer,
  Server,
  Layers3,
  ChartNoAxesColumn,
  ChevronRight,
} from "lucide-react";
import { api, type Data, type Account } from "./api";
import "./dashboard.css";
import { Brand } from "./Providers";

type Totals = {
  calls: number;
  ok: number;
  tokens: number | null;
  credits: number | null;
  usd: number | null;
  limited: number;
};
type Day = Totals & {
  date: string;
  errors: number;
  input: number | null;
  output: number | null;
  cached: number | null;
  priced: number;
  streams: number;
};
type Row = Totals & {
  model: string;
  provider: number | null;
  first_ms: number | null;
  elapsed_ms: number | null;
  pending: number;
  failures: number;
};
type Board = {
  history: Day[];
  channels: Row[];
  models: Row[];
  storage: string;
  uptime: number;
  cli: boolean;
  tasks: {
    id: number;
    task: string;
    created: string;
    account: string;
    automatic: boolean;
    outcome: string;
  }[];
  last_error: Data["requests"][number] | null;
};
const fmt = (n?: number | null) =>
  n == null ? "—" : n.toLocaleString("zh-CN", { maximumFractionDigits: 5 });
const stamp = (s: string) =>
  new Date(s).toLocaleString("zh-CN", {
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    hour12: false,
  });
const status = (n: number) => (n === 200 ? "成功" : n ? String(n) : "进行中");
const pct = (n: number, d: number) =>
  d ? ((n / d) * 100).toFixed(1) + "%" : "—";
const credits = (r: Totals) =>
  [
    r.credits != null ? fmt(r.credits) + " 积分" : "",
    r.usd != null ? "$" + fmt(r.usd) : "",
  ]
    .filter(Boolean)
    .join(" · ") || "—";
const limitText = "额度已达上限";
const names = (items: Account[]) =>
  items
    .slice(0, 3)
    .map((a) => a.name)
    .join("、") + (items.length > 3 ? " 等 " + items.length + " 个账号" : "");
export function Quota({ a }: { a: Account }) {
  const q = a.quota;
  const limited = a.state === limitText || q?.exceeded;
  return (
    <div className="quotaReadout">
      <b className={limited ? "badText" : ""}>
        {limited
          ? "额度已达上限"
          : q?.remaining != null
            ? "剩余 " + fmt(q.remaining) + " / " + fmt(q.total)
            : q?.percent != null
              ? "已用 " + fmt(q.percent) + "%"
              : q
                ? "未超额"
                : "未同步"}
      </b>
      {!limited && q?.percent != null && (
        <progress max="100" value={q.percent} aria-label="已用额度" />
      )}
      <small>
        {a.quota_failed ? "同步失败 · " : ""}
        {a.quota_at ? stamp(a.quota_at) : ""}
      </small>
    </div>
  );
}

function History({ days }: { days: Day[] }) {
  const [period, range] = useState(7);
  const [metric, measure] = useState<"calls" | "tokens" | "errors">("calls");
  const [hover, select] = useState("");
  const visible = days.slice(0, period).reverse();
  const max = Math.max(1, ...visible.map((d) => d[metric] || 0));
  const point = visible.find((d) => d.date === hover) ?? days[0];
  return (
    <section className="box">
      <header>
        <h2>历史用量趋势</h2>
        <div className="rangeBtns">
          {[7, 30].map((n) => (
            <button
              key={n}
              aria-pressed={period === n}
              onClick={() => range(n)}
            >
              {n} 天
            </button>
          ))}
        </div>
      </header>
      <div className="historyPanel">
        <div className="historyControls">
          <select
            aria-label="趋势指标"
            value={metric}
            onChange={(e) => measure(e.target.value as typeof metric)}
          >
            <option value="calls">请求数</option>
            <option value="tokens">Token</option>
            <option value="errors">异常数</option>
          </select>
          <span>
            {point.date} ·
            <b>{fmt(point[metric] ?? (point.calls ? null : 0))}</b>
          </span>
        </div>
        <div className="dailyBars">
          {visible.map((day) => (
            <button
              key={day.date}
              aria-label={day.date + " " + fmt(day[metric])}
              aria-pressed={day.date === point.date}
              onMouseEnter={() => select(day.date)}
              onFocus={() => select(day.date)}
              onClick={() => select(day.date)}
            >
              <span
                style={{
                  height:
                    Math.max(
                      day[metric] ? 4 : 1,
                      (100 * (day[metric] || 0)) / max,
                    ) + "%",
                }}
              />
            </button>
          ))}
        </div>
        <div className="historyControls">
          <small>{visible[0].date.slice(5)}</small>
          <small>上海时间 · 今日</small>
        </div>
        <details>
          <summary>每日明细</summary>
          <div className="scroll">
            <table>
              <thead>
                <tr>
                  {["日期", "请求", "异常", "Token", "消耗"].map((s) => (
                    <th key={s}>{s}</th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {visible
                  .slice()
                  .reverse()
                  .map((d) => (
                    <tr key={d.date}>
                      <td>{d.date.slice(5)}</td>
                      <td>{d.calls || 0}</td>
                      <td>{d.errors || 0}</td>
                      <td>{fmt(d.tokens)}</td>
                      <td>{credits(d)}</td>
                    </tr>
                  ))}
              </tbody>
            </table>
          </div>
        </details>
      </div>
    </section>
  );
}

function Breakdown({
  rows,
  channel,
  data,
}: {
  rows: Row[];
  channel?: boolean;
  data: Data;
}) {
  const [all, expand] = useState(false);
  return (
    <section className="box">
      <header>
        <h2>{channel ? "渠道质量" : "模型调用分布"}</h2>
        <small>近 24 小时</small>
      </header>
      <div className="scroll">
        <table>
          <thead>
            <tr>
              {[
                channel ? "供应商" : "模型",
                "请求",
                "成功率",
                ...(channel
                  ? ["429", "5xx", "平均耗时"]
                  : ["Token", "消耗", "平均首段"]),
              ].map((n) => (
                <th key={n}>{n}</th>
              ))}
            </tr>
          </thead>
          <tbody>
            {rows.slice(0, all ? rows.length : 6).map((r) => (
              <tr key={channel ? r.provider : r.model}>
                <td>
                  {channel
                    ? (data.providers.find((p) => p.id === r.provider)?.name ??
                      "未分配")
                    : r.model}
                </td>
                <td>{r.calls}</td>
                <td>{pct(r.ok, r.calls - r.pending)}</td>
                <td>{channel ? r.limited : fmt(r.tokens)}</td>
                <td>{channel ? r.failures : credits(r)}</td>
                <td>
                  {(channel ? r.elapsed_ms : r.first_ms) == null
                    ? "—"
                    : fmt(channel ? r.elapsed_ms : r.first_ms) + " ms"}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {!rows.length && <p>暂无请求记录</p>}
      {rows.length > 6 && (
        <button className="text expandRows" onClick={() => expand(!all)}>
          {all ? "收起" : "展开 " + rows.length + " 项"}
        </button>
      )}
    </section>
  );
}

export function Dashboard({
  data,
  go,
  sync,
  busy,
  search,
}: {
  data: Data;
  go: (page: number) => void;
  sync: (id?: number) => void;
  busy: boolean;
  search: (id: string) => void;
}) {
  const [board, set] = useState<Board>();
  const [failed, fail] = useState(false);
  const [rid, choose] = useState("");
  const [replay, animate] = useState(0);
  useEffect(() => {
    let live = true;
    api<Board>("dashboard")
      .then((r) => {
        if (live) {
          set(r);
          fail(false);
        }
      })
      .catch(() => {
        if (live) fail(true);
      });
    return () => {
      live = false;
    };
  }, [data]);
  const { accounts, providers, requests, routes } = data;
  const day = board?.history[0];
  const ready = accounts.filter((a) => a.state === "可用");
  const limited = accounts.filter((a) => a.enabled && a.state === limitText);
  const alerts = accounts.filter(
    (a) =>
      a.state === "授权异常" ||
      (a.enabled && (a.quota_failed || a.catalog_failed)),
  );
  const qoder = providers.find((p) => p.base === "qodercn://cn");
  const qAccounts = accounts.filter(
    (a) => a.provider === qoder?.id && a.enabled,
  );
  const recent = requests.slice(0, 20);
  const pinned = recent.find((r) => r.id === rid);
  const request = pinned ?? recent[0];
  const flowState = !request
    ? "empty"
    : request.status === 0
      ? "pending"
      : request.status === 200
        ? "success"
        : "failed";
  const StateIcon =
    flowState === "success"
      ? CircleCheck
      : flowState === "failed"
        ? CircleX
        : Radio;
  const selected = accounts.find((a) => a.id === request?.account_id);
  const source = providers.find((p) => p.id === selected?.provider);
  const last = board?.last_error;
  const aliases = new Set(routes.filter((r) => r.enabled).map((r) => r.alias));
  const jobs = board?.tasks ?? [];
  const checks = [
    ["数据库", board?.storage ?? "连接中"],
    [
      "网关运行时间",
      board
        ? Math.floor(board.uptime / 3600) +
          " 小时 " +
          Math.floor((board.uptime % 3600) / 60) +
          " 分钟"
        : "—",
    ],
    [
      "模型线路",
      aliases.size +
        " 个别名 · " +
        routes.filter((r) => r.enabled).length +
        " 条已上线",
    ],
    [
      "Qoder CN CLI",
      board?.cli ? "空闲 " + data.cli_free + " / " + data.cli_limit : "未安装",
    ],
    [
      "模型目录",
      "每 24 小时 · " +
        accounts.filter((a) => a.catalog_at).length +
        " 个账号有缓存",
    ],
    [
      "配额巡检",
      "每 6 小时 · " +
        qAccounts.filter((a) => a.quota_at).length +
        " / " +
        qAccounts.length +
        " 已同步",
    ],
  ];
  return (
    <div className="dash">
      {failed && <p role="alert">仪表盘同步失败，请刷新本机服务状态。</p>}
      {(limited.length > 0 || alerts.length > 0 || last) && (
        <div className="noticeBox" role="status">
          <AlertTriangle size={20} />
          <div>
            <b>
              {limited.length
                ? limited.length + " 个账号额度已达上限"
                : alerts.length
                  ? alerts.length + " 个账号需要检查"
                  : "近 24 小时最近一次异常"}
            </b>
            {limited.length > 0 && (
              <span>
                {names(limited)} · Qoder CN 额度限制（112） ·
                已停止向这些账号分配请求。额度恢复后可立即同步，或启用其他有额度的账号。
              </span>
            )}
            {last && (
              <span>
                {stamp(last.started)} · {last.model} · HTTP {last.status} ·
                {last.detail ?? "历史记录未保存具体原因"}
              </span>
            )}
            {alerts.length > 0 && (
              <span>检查授权或同步状态 · {names(alerts)}</span>
            )}
          </div>
          <div>
            {last && (
              <button
                onClick={() =>
                  search(requests.some((r) => r.id === last.id) ? last.id : "")
                }
              >
                查看请求
              </button>
            )}
            <button onClick={() => go(2)}>
              账号池 <ChevronRight size={14} />
            </button>
          </div>
        </div>
      )}
      <section className="summaryLive box">
        <div>
          <span>
            <Activity />
            今日请求
          </span>
          <strong>{day?.calls ?? 0}</strong>
          <small>
            成功 {day?.ok || 0} · 异常 {day?.errors || 0} · SSE{" "}
            {day?.streams || 0}
          </small>
        </div>
        <div>
          <span>
            <ChartNoAxesColumn />
            今日 Token
          </span>
          <strong>{fmt(day?.tokens)}</strong>
          <small>
            输入 {fmt(day?.input)} · 输出 {fmt(day?.output)} · 缓存{" "}
            {fmt(day?.cached)}
          </small>
        </div>
        <div>
          <span>
            <Layers3 />
            今日消耗
          </span>
          <strong>{day ? credits(day) : "—"}</strong>
          <small>只累计上游上报值 · {day?.priced || 0} 次有美元成本</small>
        </div>
        <div>
          <span>
            <Server />
            可用账号
          </span>
          <strong>
            {ready.length} / {accounts.length}
          </strong>
          <small>
            {providers.length} 家供应商 ·{" "}
            {accounts.reduce((n, a) => n + a.active, 0)} 个在途请求
          </small>
        </div>
      </section>
      <div className="dashColumns">
        <div>
          <section className="box flowCard">
            <header>
              <h2>
                <Network size={17} />
                路由链路
              </h2>
              {requests.length > 0 && (
                <select
                  aria-label="查看路由请求"
                  value={pinned?.id ?? ""}
                  onChange={(e) => choose(e.target.value)}
                >
                  <option value="">跟随最新请求</option>
                  {recent.map((r) => (
                    <option key={r.id} value={r.id}>
                      {stamp(r.started)} · {r.model} · {status(r.status)}
                    </option>
                  ))}
                </select>
              )}
            </header>
            <div className="flowView" data-state={flowState}>
              <div
                className="routeFlow"
                key={JSON.stringify([request?.id, flowState, replay])}
              >
                <div className="flowNode">
                  <span>
                    <AppWindow />
                    调用应用
                  </span>
                  <b>{request?.app ?? "等待请求"}</b>
                  <small>
                    {request
                      ? request.streaming
                        ? "SSE 流式"
                        : "JSON"
                      : "暂无记录"}
                  </small>
                </div>
                <span className="flowRail" aria-hidden="true" />
                <div className="flowNode hub">
                  <span>
                    <Layers3 />
                    模型港
                  </span>
                  <b>{request?.model ?? "模型路由"}</b>
                  <small>
                    {request?.first_ms != null
                      ? "首段 " + fmt(request.first_ms) + " ms"
                      : "模型别名"}
                  </small>
                </div>
                <span
                  className={
                    "flowRail outbound" + (selected ? "" : " disconnected")
                  }
                  aria-hidden="true"
                />
                <div className="flowNode">
                  <span>
                    {source ? <Brand base={source.base} /> : <Server />}
                    {source?.name ?? "上游账号"}
                  </span>
                  <b>{request?.account ?? "未分配"}</b>
                  <small>
                    {selected ? "当前" + selected.state : "等待分配"}
                  </small>
                </div>
              </div>
              {request && (
                <div className="flowResult">
                  <strong>
                    <StateIcon />
                    {flowState === "failed"
                      ? "失败 · " + request.status
                      : status(request.status)}
                  </strong>
                  <time dateTime={request.started}>
                    {stamp(request.started)}
                  </time>
                  {request.elapsed_ms != null && (
                    <span>总耗时 {fmt(request.elapsed_ms)} ms</span>
                  )}
                  {flowState !== "pending" && (
                    <button
                      type="button"
                      onClick={() => animate((n) => n + 1)}
                      title="仅回放动画，不发送请求"
                    >
                      <RotateCcw />
                      回放动画
                    </button>
                  )}
                </div>
              )}
            </div>
            {request?.detail ? (
              <p>{request.detail}</p>
            ) : (
              !request && (
                <p>
                  首次调用后，这里会显示应用、模型和上游账号之间的路由链路。
                </p>
              )
            )}
          </section>
          <section className="box">
            <header>
              <h2>供应商配额与容量</h2>
              <button
                className="text"
                disabled={busy || !qAccounts.length}
                onClick={() => sync()}
              >
                <RefreshCw size={14} />
                同步配额
              </button>
            </header>
            <div className="providerList">
              {providers.map((p) => {
                const list = accounts
                  .filter((a) => a.provider === p.id)
                  .sort((a, b) => Number(b.enabled) - Number(a.enabled));
                const free = list.reduce(
                  (n, a) =>
                    n +
                    (a.state === "可用"
                      ? Math.max(0, a.capacity - a.active)
                      : 0),
                  0,
                );
                const cn = p.id === qoder?.id;
                return (
                  <div key={p.id} className="providerItem">
                    <div>
                      <b>{p.name}</b>
                      <small>
                        配置上限 {list.reduce((n, a) => n + a.capacity, 0)} ·
                        在途 {list.reduce((n, a) => n + a.active, 0)} · 还可接入{" "}
                        {cn ? Math.min(data.cli_free, free) : free}
                      </small>
                    </div>
                    {list.map((a) => (
                      <div key={a.id} className="poolLine">
                        <div>
                          <b>{a.name}</b>
                          <small>
                            {a.login_name ?? "—"} · {a.state}
                          </small>
                        </div>
                        {cn ? <Quota a={a} /> : <small>未接入配额查询</small>}
                        <span>
                          {a.active} / {a.capacity}
                        </span>
                      </div>
                    ))}
                  </div>
                );
              })}
              {!providers.length && <p>添加供应商后查看可调度容量</p>}
            </div>
            <p>
              Qoder CN 每账号默认 1，可从 2 开始试调。账号和后台任务共享{" "}
              {data.cli_limit} 个 CLI 名额。
            </p>
          </section>
          {board && (
            <>
              <Breakdown data={data} rows={board.models} />
              <Breakdown data={data} rows={board.channels} channel />
            </>
          )}
        </div>
        <div>
          <section className="box">
            <header>
              <h2>
                <Database size={16} />
                服务巡检
              </h2>
              <small>{failed ? "同步异常" : "本机实例"}</small>
            </header>
            <div className="checkList">
              {checks.map(([label, val]) => (
                <div key={label}>
                  <span>{label}</span>
                  <b>{val}</b>
                </div>
              ))}
            </div>
          </section>
          {board && <History days={board.history} />}
          <section className="box">
            <header>
              <h2>
                <Timer size={16} />
                任务记录
              </h2>
              <small>最近 30 条</small>
            </header>
            <div className="jobList">
              {jobs.map((j) => (
                <div key={j.id}>
                  <div>
                    <b>
                      {j.task} · {j.account}
                    </b>
                    <small>
                      {stamp(j.created)} · {j.automatic ? "自动" : "手动"}
                    </small>
                  </div>
                  <span
                    className={
                      j.outcome === "同步成功" ? "goodText" : "badText"
                    }
                  >
                    {j.outcome}
                  </span>
                </div>
              ))}
            </div>
            {!jobs.length && <p>尚无目录或配额同步记录</p>}
          </section>
        </div>
      </div>
    </div>
  );
}
