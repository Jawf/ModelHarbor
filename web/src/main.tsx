import { Badge } from "./Status";
import { ThemeSwitch } from "./ThemeSwitch";
import { Dashboard, Quota } from "./Dashboard";
import { QuickTest } from "./QuickTest";
import { RateBook } from "./RateBook";
import type { Snapshot } from "./api";
import { Catalog } from "./Catalog";
import { PublishBoard } from "./PublishBoard";
import { createRoot } from "react-dom/client";
import {
  useState,
  useEffect,
  useRef,
  FormEvent,
  ReactNode,
  useCallback,
} from "react";
import {
  LayoutDashboard,
  Server,
  Network,
  KeyRound,
  History,
  BookOpen,
  Menu,
  RotateCw,
  LogOut,
  Plus,
  ArrowRight,
  CheckCircle2,
  ChevronRight,
  Gauge,
  Route,
  Copy,
  Database,
  Radio,
  ChartColumn,
  Library,
} from "lucide-react";
import { Logo, Modal, Baseline, Demo } from "./demo";
import { api, Data, SessionExpired } from "./api";
import "./live.css";
import "./providers.css";
import "./theme.css";
import { Providers, preset, Brand, cn as qoder } from "./Providers";
import {
  Search,
  Activity,
  CirclePause,
  CircleAlert,
  UsersRound,
} from "lucide-react";

const pages = [
  "网关总览",
  "供应商",
  "账号池",
  "模型发布",
  "应用密钥",
  "请求日志",
  "操作审计",
  "性能基线",
  "接入指南",
  "用量统计",
  "各平台模型 · 计价倍率",
];
const pageKey = "modelharbor.page";
const storedPage = () => {
  try {
    const value = Number(localStorage.getItem(pageKey));
    return Number.isInteger(value) && value >= 0 && value < pages.length
      ? value
      : 0;
  } catch {
    return 0;
  }
};
const icons = [
  LayoutDashboard,
  Network,
  Server,
  Route,
  KeyRound,
  Radio,
  History,
  Gauge,
  BookOpen,
  ChartColumn,
  Library,
];

const transport = (base: string) =>
  base === qoder ? "Qoder CN · 国内版" : (preset(base)?.title ?? base);
const actions = ["", "provider", "account", "route", "app"];
const labels: Record<string, string> = {
  provider: "添加供应商",
  account: "添加账号",
  route: "发布模型",
  delete_route: "删除模型线路",
  app: "签发密钥",
  rotate: "轮换凭据",
  capacity: "调整并发",
  revoke: "撤销密钥",
  drain: "开始排空",
  resume: "恢复接流",
  gateway_create: "生成默认网关密钥",
  gateway_reset: "重置默认网关密钥",
  "toggle_route:true": "上线模型",
  "toggle_route:false": "下线模型",
  "toggle_account:true": "启用账号",
  "toggle_account:false": "暂停账号",
};
const when = (s: string) =>
  new Date(s).toLocaleString("zh-CN", { hour12: false });
function Table({
  cols,
  rows,
  empty = "暂无记录",
}: {
  cols: string[];
  rows: ReactNode[][];
  empty?: string;
}) {
  return (
    <div className="scroll">
      <table>
        <thead>
          <tr>
            {cols.map((c) => (
              <th key={c}>{c}</th>
            ))}
          </tr>
        </thead>
        <tbody>
          {rows.map((row, i) => (
            <tr key={i}>
              {row.map((v, j) => (
                <td key={j}>{v}</td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
      {!rows.length && <div className="empty">{empty}</div>}
    </div>
  );
}
function Harbor() {
  const [data, set] = useState<Data | null>(null),
    [loading, wait] = useState(true),
    [error, fail] = useState(""),
    [page, pick] = useState(storedPage),
    [modal, show] = useState(""),
    [busy, spin] = useState(false),
    [menu, nav] = useState(false),
    [timestamp, time] = useState(""),
    [key, secret] = useState(""),
    [query, filter] = useState(""),
    [poolState, setPoolState] = useState("全部"),
    [poolProvider, setPoolProvider] = useState(0),
    [snapshot, list] = useState<Snapshot>(),
    [account, choose] = useState(0),
    [providerId, setProviderId] = useState(0),
    [base, setBase] = useState(""),
    [model, select] = useState("");
  const [browserAuth, setBrowserAuth] = useState(false);
  const [device, setDevice] = useState<{ id: string; url: string } | null>(
    null,
  );
  const [published, setPublished] = useState(0);
  const refresh = useRef(0);
  function close() {
    setDevice(null);
    setBrowserAuth(false);
    show("");
    fail("");
    secret("");
    select("");
    choose(0);
    setProviderId(0);
    setBase("");
    list(undefined);
  }
  function go(i: number) {
    setPublished(0);
    pick(i);
    nav(false);
    close();
    filter("");
    setPoolState("全部");
    setPoolProvider(0);
    window.scrollTo(0, 0);
  }
  function handle(e: unknown) {
    if (e instanceof SessionExpired) {
      close();
      set(null);
      pick(0);
    } else fail(e instanceof Error ? e.message : "请求失败");
  }
  const load = useCallback(async () => {
    const id = ++refresh.current;
    try {
      const d = await api<Data>("data");
      if (id === refresh.current) {
        set(d);
        time(new Date().toLocaleTimeString("zh-CN", { hour12: false }));
      }
    } catch (e) {
      if (id === refresh.current) handle(e);
    } finally {
      wait(false);
    }
  }, []);
  useEffect(() => {
    load();
  }, [load]);
  useEffect(() => {
    try {
      localStorage.setItem(pageKey, String(page));
    } catch {
      // The current tab still switches menus when storage is unavailable.
    }
  }, [page]);
  useEffect(() => {
    if (!data || busy || modal) return;
    const t = setInterval(() => {
      if (!document.hidden) load();
    }, 15000);
    return () => clearInterval(t);
  }, [!!data, busy, modal, load]);
  useEffect(() => {
    if (!device) return;
    let closed = false;
    let completed = false;
    let timer: number;
    const poll = async () => {
      try {
        const status = await api<{ pending?: boolean; id?: number }>(
          "authorize",
          { op: "poll", id: device.id },
        );
        if (closed) return;
        if (status.pending) {
          timer = window.setTimeout(poll, 1500);
          return;
        }
        completed = true;
        close();
        await load();
      } catch (e) {
        if (!closed) {
          setDevice(null);
          handle(e);
        }
      }
    };
    timer = window.setTimeout(poll, 1500);
    return () => {
      closed = true;
      clearTimeout(timer);
      if (!completed)
        void api("authorize", { op: "cancel", id: device.id }).catch(() => {});
    };
  }, [device, load]);
  async function run(task: () => Promise<void>) {
    if (busy) return;
    spin(true);
    fail("");
    try {
      await task();
    } catch (e) {
      handle(e);
    } finally {
      spin(false);
    }
  }
  async function login(e: FormEvent<HTMLFormElement>) {
    e.preventDefault();
    const password = new FormData(e.currentTarget).get("password");
    await run(async () => {
      await api("login", { password });
      await load();
    });
  }
  const warning = error && (
    <p role="alert" className="error">
      {error}
    </p>
  );
  if (loading) return <div className="empty">正在连接模型港…</div>;
  if (!data)
    return (
      <div className="landing">
        <ThemeSwitch />
        <form className="login box" onSubmit={login}>
          <div className="logo">
            <Logo />
            ModelHarbor 模型港
          </div>
          <h1>登录本机管理台</h1>
          <p>管理上游账号、发布模型和签发应用密钥。</p>
          <label>
            管理密码
            <input
              name="password"
              required
              type="password"
              autoComplete="current-password"
              placeholder="输入本机管理密码"
            />
          </label>
          {warning}
          <button className="primary" disabled={busy}>
            {busy ? "登录中…" : "登录"} <ArrowRight />
          </button>
          <div className="helper">
            密码保存在项目的 <code>.local/admin</code> 文件中
          </div>
          <a href="?demo">查看隔离演示</a>
        </form>
      </div>
    );
  const { providers, accounts, routes, apps, requests, events } = data;
  const stats = data.stats[0];
  const rt = data.runtime;
  const finished = stats.total - stats.pending;
  const quantity = (n: number | null) =>
    n?.toLocaleString("zh-CN", { maximumFractionDigits: 12 }) ?? "—";
  const name = (id: number) => providers.find((p) => p.id === id)?.name;
  const aliases = [
    ...new Set(routes.filter((r) => r.enabled).map((r) => r.alias)),
  ];

  const next =
    [
      providers.length,
      accounts.length,
      aliases.length,
      apps.filter((a) => a.enabled && !(rt.production && a.gateway)).length,
    ].findIndex((n) => !n) + 1;
  const target = accounts.find((a) => a.id === account);

  const selectedProvider = providerId || target?.provider || providers[0]?.id;
  const activeBase =
    providers.find((p) => p.id === selectedProvider)?.base ?? "";
  const spec = preset(activeBase);
  const isQoder = activeBase === qoder;
  const useLogin = !!spec?.browser && (browserAuth || !spec.token);
  function pickService(b: string, id?: number) {
    fail("");
    if (id) {
      go(2);
      setProviderId(id);
      show("account");
      return;
    }
    setBase(b);
    show("provider");
  }
  const category = (a: Data["accounts"][number]) =>
    a.state === "可用"
      ? "可用"
      : a.state === "已暂停" || a.state === "待启用"
        ? "已暂停"
        : "需处理";
  const filtered = accounts.filter(
    (a) =>
      (!poolProvider || a.provider === poolProvider) &&
      [a.name, a.login_name, name(a.provider)]
        .join(" ")
        .toLowerCase()
        .includes(query.trim().toLowerCase()),
  );
  const displayed = filtered.filter(
    (a) => poolState === "全部" || category(a) === poolState,
  );
  function submit(e: FormEvent<HTMLFormElement>) {
    e.preventDefault();
    const obj: Record<string, unknown> = Object.fromEntries(
      new FormData(e.currentTarget),
    );
    for (const k of ["provider", "capacity", "priority"])
      if (k in obj) obj[k] = Number(obj[k]);
    if (device) return;
    if (useLogin && ["account", "rotate"].includes(modal)) {
      run(async () =>
        setDevice(
          await api<{ id: string; url: string }>("authorize", {
            op: "start",
            action: modal,
            ...(modal === "rotate" ? { id: account } : obj),
          }),
        ),
      );
      return;
    }
    change({
      action: modal,
      ...obj,
      ...(["rotate", "capacity"].includes(modal) ? { id: account } : {}),
    });
  }
  function change(v: Record<string, unknown>) {
    run(async () => {
      const result = await api<{ key?: string; id: number }>("change", v);
      close();
      if (result.key) {
        secret(result.key);
        show("issued");
      }
      await load();
      if (v.action === "provider") {
        go(2);
        setProviderId(result.id);
        show("account");
      }
    });
  }
  function toggle(
    action: string,
    id: number,
    label: string,
    enabled?: boolean,
  ) {
    if (confirm(label + "？")) change({ action, id, enabled });
  }
  function syncQuota(id?: number) {
    run(async () => {
      try {
        const result = await api<{ count: number; failed: number }>(
          "quota",
          id ? { id } : {},
        );
        if (result.failed)
          throw Error(result.failed + " 个账号同步失败，已保留最近成功的配额");
      } finally {
        await load();
      }
    });
  }
  function openCatalog(id: number, s: Snapshot) {
    choose(id);
    list(s);
    show("catalog");
  }
  function discover(id: number, cached = false) {
    run(async () => {
      const s = await api<Snapshot>(cached ? "catalog" : "discover", { id });
      openCatalog(id, s);
      if (!cached) await load();
    });
  }
  const add = (i: number) => (
    <button
      disabled={busy}
      className="primary"
      onClick={() => {
        close();
        if (i === 2 && poolProvider) setProviderId(poolProvider);
        show(i === 2 && !providers.length ? "provider" : actions[i]);
      }}
    >
      <Plus />
      {labels[actions[i]]}
    </button>
  );
  const requestsTable = (count: number) => (
    <Table
      cols={[
        "时间",
        "应用",
        "模型",
        "账号",
        "类型",
        "状态",
        "诊断信息",
        "首段 / 总耗时",
        "Token",
        "请求 ID",
      ]}
      rows={requests
        .filter((r) =>
          [r.app, r.model, r.id, r.account, r.status, r.detail]
            .join(" ")
            .toLowerCase()
            .includes(query.trim().toLowerCase()),
        )
        .slice(0, count)
        .map((r) => [
          when(r.started),
          r.app,
          r.model,
          r.account ?? "—",
          r.streaming ? "SSE" : "JSON",
          <Badge
            text={String(r.status || "处理中")}
            tone={
              r.status === 200
                ? "ok"
                : !r.status || r.status === 429
                  ? "warn"
                  : r.status === 499
                    ? "paused"
                    : "error"
            }
          />,
          <span className="why">
            {r.detail ??
              (r.status === 499
                ? "客户端取消"
                : r.status === 598
                  ? "服务重启中断"
                  : r.status >= 400
                    ? "历史请求未记录原因"
                    : "—")}
          </span>,
          (r.first_ms ?? "—") + " / " + (r.elapsed_ms ?? "—") + " ms",
          r.tokens ?? "—",
          <code>{r.id}</code>,
        ])}
      empty="暂无请求。使用已签发的应用密钥调用 Chat 后，这里会显示处理结果。"
    />
  );
  return (
    <div className="live">
      {menu && (
        <button
          className="shade"
          aria-label="收起"
          onClick={() => nav(false)}
        />
      )}
      <aside className={menu ? "open" : ""}>
        <div className="logo">
          <Logo />
          <div>
            ModelHarbor<small>模型港</small>
          </div>
        </div>
        <nav>
          {[0, 1, 2, 10, 3, 4, 5, 9, 6, 7, 8].map((i) => {
            const n = i === 10 ? "计价倍率" : pages[i];
            const Icon = icons[i];
            return (
              <div key={n}>
                {[0, 5, 8].includes(i) && (
                  <div className="group">
                    {i === 0 ? "代理管理" : i === 5 ? "监测与分析" : "帮助"}
                  </div>
                )}
                <button
                  aria-current={page === i ? "page" : undefined}
                  onClick={() => go(i)}
                >
                  <Icon />
                  {n}
                  {i === 2 && <small>{accounts.length}</small>}
                </button>
              </div>
            );
          })}
        </nav>
        <div className="foot">
          <ThemeSwitch />
          <div>
            <i />
            本机实例
          </div>
          ModelHarbor　v0.2.0
        </div>
      </aside>
      <main>
        <div className="top">
          <button
            aria-label="打开导航"
            className="icon mobile"
            onClick={() => nav(true)}
          >
            <Menu />
          </button>
          <div className="crumb">
            工作台 <ChevronRight />
            <b>{pages[page]}</b>
          </div>
          <span className="sync">同步于 {timestamp}</span>
          <button
            aria-label="刷新数据"
            className="icon refresh"
            disabled={busy}
            onClick={() => run(load)}
          >
            <RotateCw />
          </button>
          <button
            onClick={() =>
              run(async () => {
                await api("logout", {});
                refresh.current++;
                set(null);
                go(0);
              })
            }
          >
            <LogOut />
            退出
          </button>
        </div>
        <div className="content">
          <div className="title">
            <h1>{pages[page]}</h1>
            <span className="demo">
              <Database /> {page === 7 ? "基线快照" : "本机数据库"}
            </span>
            {actions[page] && page !== 3 && (
              <div className="end">{add(page)}</div>
            )}
          </div>
          {!modal && warning}
          {(page === 0 || rt.draining) && (
            <div
              className="publishNotice runtimeNotice"
              data-draining={rt.draining}
              role="status"
            >
              {rt.production ? "单机灰度" : "本机开发"} ·{" "}
              {rt.draining ? "排空中，暂停接收新请求" : "网关在途"} {rt.active}{" "}
              / {rt.limit} · 本次启动以来过载拒绝 {rt.rejected}
              <button
                disabled={busy}
                onClick={() => {
                  if (
                    rt.draining ||
                    confirm("暂停接收新请求？在途请求将继续处理。")
                  )
                    void run(async () => {
                      await api("drain", { enabled: !rt.draining });
                      await load();
                    });
                }}
              >
                {rt.draining ? "恢复接流" : "开始排空"}
              </button>
            </div>
          )}
          {page === 3 && published > 0 && (
            <div className="publishNotice" role="status">
              <CheckCircle2 size={17} />
              已发布 {published} 个模型
              <button onClick={() => setPublished(0)}>知道了</button>
            </div>
          )}
          {page === 0 && (
            <>
              <Dashboard
                data={data}
                go={go}
                sync={syncQuota}
                busy={busy}
                search={(id) => {
                  go(5);
                  filter(id);
                }}
              />
              {!!next && (
                <section className="box setup">
                  <header>
                    <div>
                      <h2>{next ? "接通第一个模型" : "模型接入状态"}</h2>
                      <p>
                        客户端使用模型别名，账号凭据由模型港保管。内容安全由
                        Magpie 负责。
                      </p>
                    </div>
                    <button className="text" onClick={() => go(8)}>
                      接入指南 <ChevronRight />
                    </button>
                  </header>
                  <div className="steps">
                    {["连接供应商", "添加账号", "发布模型", "签发应用密钥"].map(
                      (label, i) => {
                        const done = [
                          providers.length,
                          accounts.length,
                          aliases.length,
                          apps.filter((a) => a.enabled).length,
                        ][i];
                        return (
                          <button
                            key={label}
                            className={next === i + 1 ? "current" : ""}
                            onClick={() => go(i + 1)}
                          >
                            {done ? <CheckCircle2 /> : <b>{i + 1}</b>}
                            <span>
                              {label}
                              <small>
                                {done
                                  ? done + " 项已配置"
                                  : [
                                      "选择允许的接口",
                                      "配置并发与凭据",
                                      "绑定上游模型",
                                      "限定调用范围",
                                    ][i]}
                              </small>
                            </span>
                            <ChevronRight />
                          </button>
                        );
                      },
                    )}
                  </div>
                </section>
              )}
              <section className="box">
                <header>
                  <h2>最近请求</h2>
                  <button className="text" onClick={() => go(5)}>
                    查看全部 <ChevronRight />
                  </button>
                </header>
                {requestsTable(6)}
              </section>
            </>
          )}
          {page === 1 && (
            <>
              <section className="box directory">
                <h2>内置服务商</h2>
                <p>选择服务商接入新实例，已接入的平台可直接添加账号。</p>
                <Providers data={data} select={pickService} busy={busy} />
              </section>
              <section className="box">
                <header>
                  <h2>已接入实例 · {providers.length}</h2>
                </header>
                <Table
                  cols={["供应商", "接口地址", "账号数", "发布线路", "操作"]}
                  rows={providers.map((p) => [
                    <span className="serviceName">
                      <Brand base={p.base} />
                      {p.name}
                    </span>,
                    transport(p.base),
                    accounts.filter((a) => a.provider === p.id).length,
                    routes.filter((r) => r.provider === p.id && r.enabled)
                      .length,
                    <button
                      className="text"
                      onClick={() => {
                        go(2);
                        setPoolProvider(p.id);
                      }}
                    >
                      管理账号
                    </button>,
                  ])}
                  empty="从上方选择服务商，接入第一个实例"
                />
              </section>
            </>
          )}
          {page === 2 && (
            <div className="accountPage">
              <div className="poolMetrics" aria-label="账号状态筛选">
                {["全部", "可用", "需处理", "已暂停"].map((label, i) => {
                  const Icon = [UsersRound, Activity, CircleAlert, CirclePause][
                    i
                  ];
                  return (
                    <button
                      key={label}
                      aria-pressed={poolState === label}
                      onClick={() => setPoolState(label)}
                    >
                      <Icon />
                      <span>{i === 0 ? "全部账号" : label}</span>
                      <b>
                        {i === 0
                          ? filtered.length
                          : filtered.filter((a) => category(a) === label)
                              .length}
                      </b>
                    </button>
                  );
                })}
              </div>
              <section className="box accountList">
                <header>
                  <label className="input">
                    <Search />
                    <input
                      placeholder="搜索账号、登录名 或供应商"
                      value={query}
                      onChange={(e) => filter(e.target.value)}
                    />
                  </label>
                  <select
                    aria-label="按供应商筛选"
                    value={poolProvider}
                    onChange={(e) => setPoolProvider(Number(e.target.value))}
                  >
                    <option value={0}>全部供应商</option>
                    {providers.map((p) => (
                      <option key={p.id} value={p.id}>
                        {p.name}
                      </option>
                    ))}
                  </select>
                  <span className="muted">
                    {displayed.length} 个账号 ·{" "}
                    {displayed.reduce((n, a) => n + a.active, 0)} 个在途请求
                  </span>
                  {(query || poolProvider !== 0 || poolState !== "全部") && (
                    <button
                      className="text"
                      onClick={() => {
                        filter("");
                        setPoolProvider(0);
                        setPoolState("全部");
                      }}
                    >
                      重置筛选
                    </button>
                  )}
                </header>
                <Table
                  cols={[
                    "账号",
                    "登录名",
                    "在途 / 上限",
                    "配额",
                    "状态",
                    "操作",
                  ]}
                  rows={displayed.map((a) => [
                    <div className="poolIdentity">
                      <Brand
                        base={
                          providers.find((p) => p.id === a.provider)?.base ?? ""
                        }
                      />
                      <div>
                        <b>{a.name}</b>
                        <small>{name(a.provider)}</small>
                      </div>
                    </div>,
                    a.login_name ? (
                      <code className="loginName">{a.login_name}</code>
                    ) : (
                      <span className="muted">
                        {providers.find((p) => p.id === a.provider)?.base ===
                        qoder
                          ? "待获取"
                          : "—"}
                      </span>
                    ),
                    <button
                      className="text capacityBar"
                      aria-label={"调整并发 " + a.name}
                      onClick={() => {
                        choose(a.id);
                        show("capacity");
                      }}
                    >
                      <span>
                        {a.active} / {a.capacity} · 调整
                      </span>
                      <progress value={a.active} max={a.capacity} />
                    </button>,
                    providers.find((p) => p.id === a.provider)?.base ===
                    qoder ? (
                      <div className="accountQuota">
                        <Quota a={a} />
                        <button
                          className="text"
                          disabled={busy}
                          onClick={() => syncQuota(a.id)}
                        >
                          同步配额
                        </button>
                      </div>
                    ) : (
                      "—"
                    ),
                    <Badge text={a.state} />,
                    <div className="poolActions">
                      {a.catalog_at && (
                        <button
                          className="text"
                          onClick={() => discover(a.id, true)}
                        >
                          查看目录
                        </button>
                      )}
                      <button className="text" onClick={() => discover(a.id)}>
                        拉取模型
                      </button>
                      <button
                        onClick={() => {
                          choose(a.id);
                          show("rotate");
                        }}
                      >
                        轮换凭据
                      </button>
                      <button
                        onClick={() =>
                          toggle(
                            "toggle_account",
                            a.id,
                            (a.enabled ? "暂停分配 " : "启用 ") + a.name,
                            !a.enabled,
                          )
                        }
                      >
                        {a.enabled ? "暂停" : "启用"}
                      </button>
                    </div>,
                  ])}
                  empty={
                    accounts.length
                      ? "没有匹配的账号"
                      : "还没有账号，点击「添加账号」开始接入"
                  }
                />
              </section>
            </div>
          )}
          {page === 3 && (
            <>
              <PublishBoard
                data={data}
                single={(a, m) => {
                  choose(a.id);
                  select(m);
                  show("route");
                }}
                onPublished={setPublished}
                reload={load}
              />
              <section className="box">
                <header>
                  <h2>已发布线路 · {routes.length}</h2>
                </header>
                <Table
                  cols={[
                    "对外模型名",
                    "上游模型",
                    "供应商",
                    "优先级",
                    "状态",
                    "操作",
                  ]}
                  rows={routes.map((r) => [
                    r.alias,
                    r.upstream,
                    name(r.provider),
                    r.priority,
                    <Badge text={r.enabled ? "已发布" : "已下线"} />,
                    <div className="poolActions">
                      <button
                        className="text"
                        onClick={() =>
                          toggle(
                            "toggle_route",
                            r.id,
                            (r.enabled ? "下线" : "上线") +
                              "此线路 " +
                              r.alias,
                            !r.enabled,
                          )
                        }
                      >
                        {r.enabled ? "下线" : "上线"}
                      </button>
                      <button
                        className="text"
                        onClick={() =>
                          toggle(
                            "delete_route",
                            r.id,
                            "删除模型线路 " +
                              r.alias +
                              (apps.some((a) => a.alias === r.alias && a.enabled)
                                ? "（已签发的对应应用密钥将无法继续调用）"
                                : ""),
                          )
                        }
                      >
                        删除
                      </button>
                    </div>,
                  ])}
                  empty="尚未发布模型。可在上方拉取目录并批量发布。"
                />
              </section>
            </>
          )}
          {page === 4 && (
            <section className="box">
              <Table
                cols={["应用", "授权模型", "状态", "操作"]}
                rows={apps.map((a) => [
                  a.name,
                  a.gateway ? "全部已发布模型" : a.alias,
                  <Badge
                    text={
                      !a.enabled
                        ? "已撤销"
                        : a.gateway && rt.production
                          ? "灰度禁用"
                          : "有效"
                    }
                  />,
                  a.enabled ? (
                    <button
                      onClick={() =>
                        toggle(
                          "revoke",
                          a.id,
                          "撤销 " + a.name + " 的密钥，原密钥将永久失效",
                        )
                      }
                    >
                      撤销
                    </button>
                  ) : (
                    "—"
                  ),
                ])}
                empty="普通应用密钥只允许调用一个已绑定的模型别名。默认网关密钥可在接入指南获取。"
              />
            </section>
          )}
          {page === 5 && (
            <section className="box">
              <header>
                <label className="input">
                  <input
                    placeholder="搜索最近 100 条请求"
                    value={query}
                    onChange={(e) => filter(e.target.value)}
                  />
                </label>
                <span className="muted">未返回用量时显示 —</span>
              </header>
              {requestsTable(100)}
            </section>
          )}
          {page === 6 && (
            <section className="box">
              <Table
                cols={["时间", "操作", "资源 ID", "操作者"]}
                rows={events.map((r) => [
                  when(r.created),
                  labels[r.action] ?? r.action,
                  r.resource,
                  "本机管理员",
                ])}
              />
            </section>
          )}
          {page === 7 && <Baseline />}
          {page === 9 && (
            <>
              <section className="box summaryLive">
                <div>
                  <span>近 24 小时已结束</span>
                  <strong>{quantity(finished)}</strong>
                  <small>进行中 {stats.pending}</small>
                </div>
                <div>
                  <span>成功率</span>
                  <strong>
                    {finished
                      ? ((100 * stats.success) / finished).toFixed(1) + "%"
                      : "—"}
                  </strong>
                  <small>成功 {stats.success} 次</small>
                </div>
                <div>
                  <span>已上报 Token</span>
                  <strong>
                    {stats.tokens == null && stats.missing
                      ? "未上报"
                      : quantity(stats.tokens)}
                  </strong>
                  <small>
                    {stats.missing} 次成功请求缺少 Token
                    {stats.estimated
                      ? " · 含 " + stats.estimated + " 次估算"
                      : ""}
                  </small>
                </div>
                <div>
                  <span>已上报积分</span>
                  <strong>{quantity(stats.credits)}</strong>
                  <small>已上报美元 {quantity(stats.usd)}</small>
                </div>
              </section>
              <section className="box block">
                <h2>用量明细</h2>
                <Table
                  cols={[
                    "应用",
                    "模型",
                    "账号",
                    "已结束",
                    "成功",
                    "总 Token",
                    "输入",
                    "输出",
                    "缓存",
                    "积分",
                    "美元",
                    "缺 Token",
                    "平均首段",
                  ]}
                  rows={data.usage.map((r) => [
                    r.app,
                    r.model,
                    r.account,
                    r.total,
                    r.success,
                    r.tokens == null && r.missing
                      ? "未上报"
                      : quantity(r.tokens),
                    quantity(r.input),
                    quantity(r.output),
                    quantity(r.cached),
                    quantity(r.credits),
                    quantity(r.usd),
                    r.missing,
                    r.first_ms == null ? "—" : r.first_ms + " ms",
                  ])}
                  empty="尚无已结束的请求"
                />
                <p className="explain">
                  汇总覆盖近 24 小时全部记录，明细按已结束请求量显示前 200
                  组。仅累计上游实际上报值，缓存不重复计入总量。积分和美元独立统计，缺失值不按零计算。网关准入前的拒绝不计入请求量。
                </p>
              </section>
            </>
          )}
          {page === 10 && (
            <RateBook data={data} open={openCatalog} load={load} />
          )}
          {page === 8 && <QuickTest scoped={rt.production} aliases={aliases} />}
          {page === 8 && (
            <section className="box block">
              <h2>从 Magpie 接入</h2>
              <p>
                在 Magpie 添加 OpenAI 兼容供应商，Base URL 填写{" "}
                <code>{location.origin}/v1</code>
                ，密钥使用应用密钥，模型选择已发布的别名。当前仅支持 Chat
                Completions 和模型列表。
              </p>
              <h2>允许的上游</h2>
              <p>
                {rt.production
                  ? "单机灰度仅允许显式配置的上游。"
                  : "默认允许本机 LiteLLM。"}
                请在项目 <code>.local/upstreams</code> 每行配置一个受信任的
                HTTPS 完整 API
                根地址，包含版本路径。修改后重启。不要将网关指向自身。
              </p>
              <p>
                添加账号后，点击「拉取模型」验证上游目录权限。只有明确授权的供应商才能使用。请勿把模型港管理密码填入上游凭据。Qoder
                CN 支持浏览器登录或国内版
                PAT，仅支持文本对话，多轮消息合并为单条输入。
              </p>
              <h2>调度与日志</h2>
              <p>
                优先级数值越小越先分配，同级按并发占比选择。普通 429
                进入冷却；Qoder CN
                额度限制（112）在配额同步确认恢复后重新参与调度。401 和 403
                暂停账号。当前请求不自动重放。499 代表客户端取消，598
                代表服务重启时请求未完成。用量缺失不会自动计为零。
              </p>
              <a href="?demo">打开隔离演示界面</a>
            </section>
          )}
        </div>
      </main>
      {modal && (
        <Modal
          close={() => {
            if (!busy) close();
          }}
        >
          {modal === "issued" ? (
            <>
              <h2>应用密钥已签发</h2>
              <p>密钥只显示一次，请立即存入密钥管理器。</p>
              <code className="token">{key}</code>
              <div className="tools">
                <button
                  onClick={() =>
                    run(async () => {
                      await navigator.clipboard.writeText(key);
                    })
                  }
                >
                  <Copy />
                  复制
                </button>
                <button className="primary" onClick={close}>
                  已保存
                </button>
              </div>
            </>
          ) : modal === "catalog" && target && snapshot ? (
            <Catalog
              account={target}
              provider={name(target.provider) ?? ""}
              routes={routes}
              models={snapshot.models}
              details={snapshot.items ?? []}
              busy={busy}
              single={(m) => {
                select(m);
                show("route");
              }}
              publish={(rows, priority) =>
                run(async () => {
                  try {
                    const result = await api<{ count: number }>("publish", {
                      account: target.id,
                      priority,
                      routes: rows,
                    });
                    go(3);
                    setPublished(result.count);
                  } finally {
                    await load();
                  }
                })
              }
            />
          ) : (
            <>
              <h2>
                {modal === "provider" ? "接入上游服务商实例" : labels[modal]}
              </h2>
              {modal === "provider" && !base ? (
                <>
                  <p className="muted">
                    选择平台后配置实例。已有实例将直接进入账号授权。
                  </p>
                  <Providers data={data} select={pickService} busy={busy} />
                </>
              ) : modal === "account" && !providers.length ? (
                <button onClick={() => go(1)}>
                  先添加供应商 <ArrowRight />
                </button>
              ) : modal === "route" && !accounts.length ? (
                <button onClick={() => go(2)}>
                  先添加账号 <ArrowRight />
                </button>
              ) : modal === "app" && !aliases.length ? (
                <button onClick={() => go(3)}>
                  先发布模型 <ArrowRight />
                </button>
              ) : (
                <form className="edit" onSubmit={submit}>
                  {modal === "provider" && (
                    <>
                      <input type="hidden" name="base" value={base} />
                      <div className="selectedService">
                        <Brand base={base} />
                        <div>
                          <b>{preset(base)?.title ?? "OpenAI 兼容"}</b>
                          <small>{preset(base)?.hint ?? base}</small>
                        </div>
                        <button
                          type="button"
                          className="text"
                          disabled={busy}
                          onClick={() => {
                            setBase("");
                            fail("");
                          }}
                        >
                          更换
                        </button>
                      </div>
                      <small>
                        保存后将进入账号授权，凭据由模型港加密保管。
                      </small>
                    </>
                  )}
                  {["provider", "account", "app"].includes(modal) && (
                    <label>
                      {modal === "provider"
                        ? "供应商名称"
                        : modal === "app"
                          ? "应用名称"
                          : "账号名称"}
                      <input
                        key={modal === "provider" ? base : modal}
                        defaultValue={
                          modal === "provider"
                            ? (preset(base)?.title ??
                              (base === "http://127.0.0.1:4000/v1"
                                ? "LiteLLM"
                                : ""))
                            : ""
                        }
                        required
                        maxLength={80}
                        disabled={busy || !!device}
                        name="name"
                      />
                    </label>
                  )}
                  {(modal === "account" || modal === "route") && (
                    <label>
                      供应商
                      <select
                        name="provider"
                        defaultValue={providerId || target?.provider}
                        disabled={busy || !!device}
                        onChange={(e) => {
                          setProviderId(Number(e.target.value));
                          setBrowserAuth(false);
                        }}
                      >
                        {providers
                          .filter(
                            (p) =>
                              modal === "account" ||
                              accounts.some((a) => a.provider === p.id),
                          )
                          .map((p) => (
                            <option key={p.id} value={p.id}>
                              {p.name}
                            </option>
                          ))}
                      </select>
                    </label>
                  )}
                  {spec?.browser &&
                    spec.token &&
                    ["account", "rotate"].includes(modal) && (
                      <div
                        className="authChoice"
                        role="group"
                        aria-label="授权方式"
                      >
                        <button
                          type="button"
                          aria-pressed={!browserAuth}
                          disabled={busy || !!device}
                          onClick={() => setBrowserAuth(false)}
                        >
                          手动填写 PAT
                        </button>
                        <button
                          type="button"
                          aria-pressed={browserAuth}
                          disabled={busy || !!device}
                          onClick={() => setBrowserAuth(true)}
                        >
                          浏览器登录
                        </button>
                      </div>
                    )}
                  {["account", "rotate"].includes(modal) && !useLogin && (
                    <label>
                      {spec?.token ?? "上游 API Key"}
                      <input
                        key={selectedProvider}
                        name="secret"
                        required
                        type="password"
                        autoComplete="off"
                      />
                      {isQoder && (
                        <small>
                          支持国内版 PAT、cn: 前缀或含 pat / api_key 的
                          JSON。保存后请拉取模型验证授权。
                        </small>
                      )}
                    </label>
                  )}
                  {["account", "capacity"].includes(modal) && (
                    <label>
                      {modal === "capacity" ? target?.name + " · " : ""}并发上限
                      <input
                        disabled={busy || !!device}
                        name="capacity"
                        type="number"
                        min="1"
                        max="256"
                        key={selectedProvider}
                        defaultValue={target?.capacity ?? (spec ? 1 : 4)}
                        required
                      />
                      <small>
                        {isQoder
                          ? "Qoder CN 默认 1。额度正常且响应稳定后可试 2。全部账号与后台任务共享 " +
                            data.cli_limit +
                            " 个 CLI 进程名额，超过这个值不会增加吞吐。"
                          : spec
                            ? "建议从 1 开始，根据服务商限制逐步调整。"
                            : "OpenAI 兼容账号默认 4，请按上游并发和限流规则调整。"}
                        降低上限不会中断在途请求。
                      </small>
                    </label>
                  )}
                  {modal === "rotate" && (
                    <p>
                      更换 {target?.name}{" "}
                      的凭据后将暂停分配，请验证模型目录后再启用。
                    </p>
                  )}
                  {modal === "route" && (
                    <>
                      <label>
                        上游模型
                        <input name="upstream" required defaultValue={model} />
                      </label>
                      <label>
                        对外模型名
                        <input name="alias" required defaultValue={model} />
                      </label>
                      <label>
                        优先级（1 最优先）
                        <input
                          type="number"
                          name="priority"
                          min="1"
                          max="100"
                          required
                          defaultValue={10}
                        />
                      </label>
                      <small>
                        相同别名的不同供应商共享调用权限，请确认模型与数据处理边界一致。
                      </small>
                    </>
                  )}
                  {modal === "app" && (
                    <label>
                      授权模型
                      <select name="alias">
                        {aliases.map((a) => (
                          <option key={a}>{a}</option>
                        ))}
                      </select>
                    </label>
                  )}
                  {useLogin && ["account", "rotate"].includes(modal) ? (
                    device ? (
                      <div className="deviceAuth">
                        <a
                          href={device.url}
                          target="_blank"
                          rel="noopener noreferrer"
                          referrerPolicy="no-referrer"
                        >
                          打开 {spec?.title}{" "}
                          {activeBase === "cpa://doubao" ? "扫码页" : "登录页"}{" "}
                          ↗
                        </a>
                        <small role="status">
                          等待授权中，请保留此窗口。登录后自动
                          {modal === "rotate"
                            ? "轮换凭据并暂停账号"
                            : "保存账号"}
                          。链接最多有效 5 分钟，请勿转发。
                        </small>
                        <button type="button" onClick={() => setDevice(null)}>
                          取消授权
                        </button>
                      </div>
                    ) : (
                      <>
                        <small>
                          {spec?.hint}
                          。请在本机浏览器完成授权，模型港会自动加密保存会话。
                        </small>
                        <button className="primary" disabled={busy}>
                          {busy ? "正在生成…" : "获取登录链接"}
                        </button>
                      </>
                    )
                  ) : (
                    <button className="primary" disabled={busy}>
                      {busy ? "保存中…" : "确认" + labels[modal]}
                    </button>
                  )}
                </form>
              )}
            </>
          )}
          {warning}
        </Modal>
      )}
    </div>
  );
}
createRoot(document.getElementById("root")!).render(
  location.search === "?demo" ? <Demo /> : <Harbor />,
);
