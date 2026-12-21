import { ThemeSwitch } from "./ThemeSwitch";
import { useEffect, useRef, useState, ReactNode } from "react";
import {
  LayoutDashboard,
  Server,
  Route,
  History,
  Gauge,
  Search,
  ChevronRight,
  ChevronDown,
  ArrowRight,
  Clock3,
  Bell,
  RotateCw,
  X,
  ArrowUpDown,
  Pause,
  Play,
  Check,
  Menu,
  FlaskConical,
} from "lucide-react";
import {
  accounts,
  Account,
  providers,
  states,
  colors,
  reasons,
  number,
  factor,
  windows,
} from "./data";
import { Trend, Donut } from "./Charts";
import bench from "../../benchmarks/results/rust-local.json";
import "./style.css";
const pages = ["网关总览", "账号池", "路由模拟", "事件记录", "性能基线"];
const icons = [LayoutDashboard, Server, Route, History, Gauge];
export const Logo = () => (
  <svg viewBox="0 0 40 40" width="36" height="36" aria-hidden="true">
    <path fill="#2361ed" d="M21 2 3 26l18-4z" />
    <path fill="#5294ff" d="M24 9v14l13 4z" />
    <path fill="#154ed8" d="m2 30 19-5 17 5-6 6H9z" />
    <path stroke="white" strokeWidth="2" d="m6 34 15-4 14 4" />
  </svg>
);
function Brand({ p }: { p: Account["p"] }) {
  return (
    <span className="brand">
      <img alt="" src={p.logo} />
      {p.name}
    </span>
  );
}
function Status({ s }: { s: number }) {
  return (
    <span className={"status s" + s}>
      <i style={{ background: colors[s] }} />
      {states[s]}
    </span>
  );
}
function Select({
  items,
  value,
  on,
  label,
}: {
  items: string[];
  value: number;
  on: (n: number) => void;
  label: string;
}) {
  return (
    <label className="select">
      {label === "时间范围" && <Clock3 />}
      <select
        aria-label={label}
        value={value}
        onChange={(e) => on(+e.target.value)}
      >
        {items.map((n, i) => (
          <option key={i} value={i}>
            {n}
          </option>
        ))}
      </select>
      <ChevronDown />
    </label>
  );
}
export function Modal({
  close,
  children,
}: {
  close: () => void;
  children: ReactNode;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    ref.current?.showModal();
  }, []);
  return (
    <dialog
      ref={ref}
      onCancel={close}
      onClick={(e) => {
        if (e.target === ref.current) close();
      }}
    >
      <article>
        <button className="icon close" aria-label="关闭" onClick={close}>
          <X />
        </button>
        {children}
      </article>
    </dialog>
  );
}
export function Baseline() {
  return (
    <section className="box block">
      <h2>Rust 回环测试</h2>
      <p>Apple M1 Pro · Release · 24,810 次合成请求 · 0 次失败</p>
      <div className="scroll">
        <table>
          <thead>
            <tr>
              {["请求", "路径", "并发", "吞吐 RPS", "首段 P99", "完成 P99"].map(
                (x) => (
                  <th key={x}>{x}</th>
                ),
              )}
            </tr>
          </thead>
          <tbody>
            {bench.rows
              .filter((r) => r.round === 1)
              .map((r) => {
                const group = bench.rows.filter(
                  (s) =>
                    s.clients === r.clients &&
                    s.path === r.path &&
                    s.stream === r.stream,
                );
                const mid = (k: "rps" | "first99" | "end99") =>
                  group.map((s) => s[k]).sort((a, b) => a - b)[1];
                return (
                  <tr key={JSON.stringify(r)}>
                    <td>{r.stream ? "SSE" : "JSON"}</td>
                    <td>{r.path === "proxy" ? "经代理" : "直接响应"}</td>
                    <td>{r.clients}</td>
                    <td>{mid("rps").toFixed(1)}</td>
                    <td>{mid("first99")} ms</td>
                    <td>{mid("end99")} ms</td>
                  </tr>
                );
              })}
          </tbody>
        </table>
      </div>
      <p>
        三个批次分别计算分位数后取中位数。模拟上游与网关共用主机，单并发 SSE
        每轮仅 15 个样本。未包含数据库、生产鉴权与模型推理。
      </p>
    </section>
  );
}
function Sim({ rows }: { rows: Account[] }) {
  const [pid, choose] = useState(0),
    [mode, change] = useState(0),
    [pos, run] = useState(0);
  const list = rows.filter(
    (a) => a.p === providers[pid] && !a.status && a.active < a.limit,
  );
  if (!mode) list.sort((a, b) => a.active / a.limit - b.active / b.limit);
  const pick = pos ? list[(mode ? pos - 1 : 0) % list.length] : null;
  return (
    <section className="box block">
      <h2>预览账号选择</h2>
      <p>
        在同一模型的可用账号中选路，仅使用当前演示快照，不发送模型请求。轮询会在每次模拟时前进一步。
      </p>
      <div className="tools">
        <Select
          label="模型"
          value={pid}
          on={(v) => {
            choose(v);
            run(0);
          }}
          items={providers.map((p) => p.model)}
        />
        <Select
          label="策略"
          value={mode}
          on={(v) => {
            change(v);
            run(0);
          }}
          items={["最低负载率", "轮询"]}
        />
        <button className="primary" onClick={() => run(pos + 1)}>
          模拟选路 <ArrowRight />
        </button>
      </div>
      {pos > 0 && (
        <div className="note">
          {pick
            ? "已选 " +
              pick.id +
              " · 当前并发 " +
              pick.active +
              " / " +
              pick.limit +
              " · 候选 " +
              list.length +
              " 个"
            : "暂无可用账号，模拟返回 503"}
        </div>
      )}
      {rows
        .filter((a) => a.p === providers[pid])
        .map((a) => (
          <div className="line" key={a.id}>
            <Status s={a.status} />
            <b>{a.id}</b>
            <span>
              {a.status
                ? reasons[a.status]
                : "负载 " + ((100 * a.active) / a.limit).toFixed(1) + "%"}
            </span>
            {a === pick && <Check color="#245df5" />}
          </div>
        ))}
    </section>
  );
}
export function Demo() {
  const [page, go] = useState(0),
    [rows, update] = useState(accounts),
    [period, range] = useState(2),
    [filter, byState] = useState(-1),
    [pid, byPool] = useState(-1),
    [query, type] = useState(""),
    [search, find] = useState(""),
    [modal, show] = useState(""),
    [sort, order] = useState(0),
    [asc, reverse] = useState(false),
    [nav, toggle] = useState(false),
    [confirm, ask] = useState(false),
    [stamp, stampAt] = useState("待检查"),
    [busy, spin] = useState(false);
  const [events, record] = useState(
    accounts
      .filter((a) => a.status !== 0)
      .map((a, i) => ({
        id: a.id,
        s: a.status,
        time: "17:" + String(58 - i * 6).padStart(2, "0") + ":21",
        message: reasons[a.status],
      })),
  );
  const selected = rows.find((a) => a.id === modal);
  const close = () => {
    show("");
    ask(false);
    find("");
  };
  const goto = (i: number) => {
    go(i);
    close();
    toggle(false);
    byState(-1);
    byPool(-1);
    type("");
    window.scrollTo(0, 0);
  };
  const open = (s = -1, p = -1) => {
    goto(1);
    byState(s);
    byPool(p);
  };
  useEffect(() => {
    fetch("/healthz")
      .then((r) => r.json())
      .then((data) =>
        stampAt(data.ok ? new Date().toTimeString().slice(0, 8) : "离线"),
      )
      .catch(() => stampAt("离线"));
  }, []);
  useEffect(() => {
    function keys(e: KeyboardEvent) {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        close();
        show("search");
      }
      if (e.key === "Escape") toggle(false);
    }
    window.addEventListener("keydown", keys);
    return () => window.removeEventListener("keydown", keys);
  }, []);
  const matches = (a: Account, q: string) =>
    [a.id, a.p.name, a.p.model]
      .join(" ")
      .toLowerCase()
      .includes(q.trim().toLowerCase());
  const pools = providers
    .map((p, i) => {
      const all = rows.filter((a) => a.p === p),
        ok = all.filter((a) => a.status === 0).length,
        req = Math.round(p.req * factor[period]);
      const rate = p.ok + [0.02, -0.04, 0, -0.02][period],
        ms = Math.round(p.ms * [0.92, 1.04, 1, 1.08][period]);
      return { i, p, ok, req, rate, ms, values: [req, ok / p.count, rate, ms] };
    })
    .sort((a, b) => (a.values[sort] - b.values[sort]) * (asc ? 1 : -1));
  const visible = rows.filter(
    (a) =>
      (pid < 0 || a.p === providers[pid]) &&
      (filter < 0 || a.status === filter) &&
      matches(a, query),
  );
  const now = () => new Date().toTimeString().slice(0, 8);
  function apply(a: Account) {
    const s = a.status ? 0 : 3;
    update(rows.map((x) => (x === a ? { ...x, status: s, active: 0 } : x)));
    record([
      {
        id: a.id,
        s,
        time: now(),
        message: s
          ? "手动暂停分配，演示请求排空"
          : "模拟健康检查通过，已恢复分配",
      },
      ...events,
    ]);
    close();
  }
  return (
    <>
      {nav && (
        <button
          className="shade"
          aria-label="收起导航"
          onClick={() => toggle(false)}
        />
      )}
      <aside className={nav ? "open" : ""}>
        <div className="logo">
          <Logo />
          <div>
            ModelHarbor<small>模型港</small>
          </div>
        </div>
        <nav>
          {pages.map((x, i) => {
            const Icon = icons[i];
            return (
              <div key={x}>
                {(i === 0 || i === 3) && (
                  <div className="group">{i ? "监测与分析" : "代理管理"}</div>
                )}
                <button
                  onClick={() => goto(i)}
                  aria-current={page === i ? "page" : undefined}
                >
                  <Icon />
                  {x}
                  {i === 1 && <small>{rows.length}</small>}
                </button>
              </div>
            );
          })}
        </nav>
        <div className="foot">
          <ThemeSwitch />
          <div>
            <i />
            本机演示
          </div>
          <span>ModelHarbor　v0.1.0</span>
        </div>
      </aside>
      <main>
        <div className="top">
          <button
            className="icon mobile"
            aria-label="打开导航"
            onClick={() => toggle(true)}
          >
            <Menu />
          </button>
          <div className="crumb">
            工作台 <ChevronRight />
            <b>{pages[page]}</b>
          </div>
          <button
            className="search"
            aria-label="全局搜索"
            onClick={() => show("search")}
          >
            <Search />
            搜索账号、模型或供应商<kbd>⌘ K</kbd>
          </button>
          <button
            aria-label="查看异常事件"
            className="icon bell"
            onClick={() => goto(3)}
          >
            <Bell />
            {rows.some((a) => a.status === 2) && <i />}
          </button>
          <div className="avatar">MH</div>
        </div>
        <div className="content">
          <div className="title">
            <h1>{pages[page]}</h1>
            <span className="demo">
              <FlaskConical />
              {page === 4 ? "本机实测" : "演示数据"}
            </span>
            {page === 0 && (
              <div className="tools end">
                <span className="muted">服务检查 · {stamp}</span>
                <Select
                  label="时间范围"
                  items={windows}
                  value={period}
                  on={range}
                />
                <button
                  className="square"
                  disabled={busy}
                  aria-label="刷新本机服务状态"
                  title="刷新本机服务状态"
                  onClick={async () => {
                    spin(true);
                    try {
                      const res = await fetch("/healthz");
                      stampAt((await res.json()).ok ? now() : "未连接");
                    } catch {
                      stampAt("离线");
                    } finally {
                      setTimeout(() => spin(false), 450);
                    }
                  }}
                >
                  <RotateCw className={busy ? "spin" : ""} />
                </button>
              </div>
            )}
          </div>
          {page === 0 && (
            <>
              <div className="summary">
                <Trend period={period} />
                <Donut rows={rows} open={open} />
              </div>
              <section className="box pools">
                <header>
                  <h2>
                    供应商池 <small>{providers.length}</small>
                  </h2>
                  <button className="text" onClick={() => open()}>
                    管理账号 <ChevronRight />
                  </button>
                </header>
                <div className="scroll">
                  <table>
                    <thead>
                      <tr>
                        <th>供应商</th>
                        {["请求量", "可用账号", "成功率", "首字延迟"].map(
                          (x, i) => (
                            <th
                              key={i}
                              aria-sort={
                                i === sort
                                  ? asc
                                    ? "ascending"
                                    : "descending"
                                  : "none"
                              }
                            >
                              <button
                                onClick={() => {
                                  reverse(sort === i ? !asc : false);
                                  order(i);
                                }}
                              >
                                {x}
                                <ArrowUpDown />
                              </button>
                            </th>
                          ),
                        )}
                        <th>池状态</th>
                        <th />
                      </tr>
                    </thead>
                    <tbody>
                      {pools.map(({ i, p, ok, req, rate, ms }) => (
                        <tr key={i} onClick={() => open(-1, i)}>
                          <td>
                            <Brand p={p} />
                          </td>
                          <td>{number(req)}</td>
                          <td>
                            <span className="bar">
                              <b
                                style={{ width: (ok / p.count) * 100 + "%" }}
                              />
                            </span>
                            {ok} <span className="muted">/ {p.count}</span>
                          </td>
                          <td>{rate.toFixed(2)}%</td>
                          <td>{ms} ms</td>
                          <td>
                            {ok === p.count ? (
                              <span className="status s0">
                                <i />
                                全部可用
                              </span>
                            ) : (
                              <span className={"status " + (ok ? "s1" : "s2")}>
                                <i />
                                {ok ? "部分可用" : "不可用"}
                              </span>
                            )}
                          </td>
                          <td>
                            <button
                              aria-label={"查看 " + p.name}
                              className="icon"
                            >
                              <ChevronRight />
                            </button>
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              </section>
            </>
          )}
          {page === 1 && (
            <section className="box block">
              <div className="tools">
                <label className="input">
                  <Search />
                  <input
                    aria-label="搜索账号"
                    placeholder="搜索账号或模型"
                    value={query}
                    onChange={(e) => type(e.target.value)}
                  />
                </label>
                <Select
                  label="供应商"
                  items={["全部供应商", ...providers.map((p) => p.name)]}
                  value={pid + 1}
                  on={(v) => byPool(v - 1)}
                />
                <Select
                  label="状态"
                  items={["全部状态", ...states]}
                  value={filter + 1}
                  on={(v) => byState(v - 1)}
                />
                <span className="muted">共 {visible.length} 个账号</span>
              </div>
              <div className="scroll">
                <table>
                  <thead>
                    <tr>
                      {[
                        "账号",
                        "供应商",
                        "模型",
                        "在途 / 上限",
                        "状态",
                        "",
                      ].map((x) => (
                        <th key={x}>{x}</th>
                      ))}
                    </tr>
                  </thead>
                  <tbody>
                    {visible.map((a) => (
                      <tr key={a.id} onClick={() => show(a.id)}>
                        <td>
                          <b>{a.id}</b>
                        </td>
                        <td>
                          <Brand p={a.p} />
                        </td>
                        <td>{a.p.model}</td>
                        <td>
                          {a.active} / {a.limit}
                        </td>
                        <td>
                          <Status s={a.status} />
                        </td>
                        <td>
                          <button className="text">详情</button>
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
              {!visible.length && (
                <p>
                  没有匹配的账号。
                  <button className="text" onClick={() => open()}>
                    清除条件
                  </button>
                </p>
              )}
            </section>
          )}
          {page === 2 && <Sim rows={rows} />}
          {page === 3 && (
            <section className="box block">
              <h2>账号状态变更</h2>
              {events.map((a, i) => (
                <button key={i} className="line" onClick={() => show(a.id)}>
                  <span>{a.time}</span>
                  <Status s={a.s} />
                  <b>{a.id}</b>
                  <span>{a.message}</span>
                  <ChevronRight />
                </button>
              ))}
            </section>
          )}
          {page === 4 && <Baseline />}
        </div>
      </main>
      {modal === "search" && (
        <Modal close={close}>
          <h2>全局搜索</h2>
          <label className="input">
            <Search />
            <input
              autoFocus
              placeholder="输入账号、模型或供应商"
              value={search}
              onChange={(e) => find(e.target.value)}
            />
          </label>
          <div className="matches">
            {rows
              .filter((a) => matches(a, search))
              .map((a) => (
                <button key={a.id} onClick={() => show(a.id)} className="line">
                  <img alt="" src={a.p.logo} />
                  {a.id}
                  <Status s={a.status} />
                </button>
              ))}
            {!rows.some((a) => matches(a, search)) && <p>没有匹配的账号</p>}
          </div>
        </Modal>
      )}
      {selected && (
        <Modal close={close}>
          <h2>{selected.id}</h2>
          <Brand p={selected.p} />
          <p>
            {selected.p.model}　·　并发 {selected.active} / {selected.limit}
          </p>
          <Status s={selected.status} />
          <p>{reasons[selected.status]}</p>
          <div className="note">
            {confirm
              ? selected.status
                ? "仅模拟检查通过与恢复分配，不会修改真实凭据。"
                : "仅停止分配新的演示请求，模拟在途请求正常结束。"
              : "此处为本地演示，刷新浏览器会重置所有变更。"}
          </div>
          <div className="tools">
            <button className="square" onClick={close}>
              取消
            </button>
            <button
              className="primary"
              onClick={() => (confirm ? apply(selected) : ask(true))}
            >
              {selected.status ? <Play /> : <Pause />}
              {confirm ? "确认" : ""}
              {selected.status ? "模拟恢复" : "暂停分配"}
            </button>
          </div>
        </Modal>
      )}
    </>
  );
}
