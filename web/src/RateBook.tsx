import { useState, useEffect } from "react";
import { api, type Data, type Snapshot } from "./api";
import { RefreshCw } from "lucide-react";

function date(raw?: string) {
  return raw
    ? new Date(raw).toLocaleString("zh-CN", { hour12: false })
    : "尚未同步";
}
export function RateBook({
  data,
  open,
  load,
}: {
  data: Data;
  open: (id: number, s: Snapshot) => void;
  load: () => Promise<void>;
}) {
  const { accounts, providers, routes } = data;
  const [provider, setProvider] = useState(0);
  const [id, pick] = useState(0);
  const [filter, setFilter] = useState("");
  const [snapshot, setSnapshot] = useState<Snapshot>();
  const [error, fail] = useState("");
  const [busy, spin] = useState(false);
  const [loading, wait] = useState(false);
  const pid =
    provider ||
    accounts.find((a) => a.catalog_at)?.provider ||
    accounts[0]?.provider ||
    providers[0]?.id;
  const choices = accounts.filter((a) => a.provider === pid);
  const selected =
    choices.find((a) => a.id === id) ??
    choices.find((a) => a.catalog_at) ??
    choices[0];
  const account = selected?.id;
  useEffect(() => {
    setSnapshot(undefined);
    fail("");
    if (!account) return;
    let cancelled = false;
    wait(true);
    api<Snapshot>("catalog", { id: account })
      .then((r) => {
        if (!cancelled) setSnapshot(r);
      })
      .catch((e) => {
        if (!cancelled) fail(e.message);
      })
      .finally(() => {
        if (!cancelled) wait(false);
      });
    return () => {
      cancelled = true;
    };
  }, [account, selected?.catalog_at, selected?.catalog_failed]);
  async function refresh() {
    if (!account || busy) return;
    spin(true);
    fail("");
    try {
      setSnapshot(await api<Snapshot>("discover", { id: account }));
    } catch (e) {
      fail(e instanceof Error ? e.message : "刷新失败");
    } finally {
      await load();
      spin(false);
    }
  }
  const aliases = new Map<string, string[]>();
  for (const r of routes)
    if (r.provider === pid && r.enabled)
      aliases.set(r.upstream, [...(aliases.get(r.upstream) ?? []), r.alias]);
  const items = snapshot?.items ?? [];
  const rows = items.filter((m) =>
    [m.id, m.name, ...(aliases.get(m.id) ?? [])]
      .join(" ")
      .toLowerCase()
      .includes(filter.toLowerCase().trim()),
  );
  return (
    <section className="box rateBook">
      <div className="rateTabs">
        {providers.map((p) => (
          <button
            key={p.id}
            disabled={busy}
            aria-pressed={p.id === pid}
            onClick={() => {
              setProvider(p.id);
              pick(0);
              setFilter("");
            }}
          >
            {p.name}
          </button>
        ))}
      </div>
      <div className="rateActions">
        <select
          aria-label="目录账号"
          disabled={busy || !choices.length}
          value={account ?? ""}
          onChange={(e) => pick(Number(e.target.value))}
        >
          {choices.map((a) => (
            <option key={a.id} value={a.id}>
              {a.name} · {a.state}
            </option>
          ))}
        </select>
        <input
          type="search"
          value={filter}
          placeholder="搜索模型、名称或别名"
          onChange={(e) => setFilter(e.target.value)}
        />
        <button disabled={busy || loading || !account} onClick={refresh}>
          <RefreshCw size={15} className={busy ? "spin" : ""} />
          {busy ? "刷新中…" : "刷新目录"}
        </button>
        <button
          className="primary"
          disabled={!account || busy || loading || !items.length}
          onClick={() => open(account, snapshot!)}
        >
          批量发布
        </button>
      </div>
      <p className="rateSummary">
        {rows.length} / {items.length} 个模型　更新于 {date(snapshot?.updated)}
        　
        {selected?.enabled && snapshot?.next
          ? "下次计划 " + date(snapshot.next)
          : "每 24 小时刷新可用账号"}
      </p>
      {error && (
        <p role="alert" className="error">
          {error}
        </p>
      )}
      {snapshot?.failed && (
        <p className="rateSummary">
          {items.length
            ? "上次刷新失败，以下为最近一次成功的快照。"
            : "尚未成功获取目录。"}
          自动重试间隔 6 小时。
        </p>
      )}
      <div className="scroll">
        <table>
          <thead>
            <tr>
              {[
                "模型 ID",
                "已发布调用名",
                "名称",
                "上下文 / 输入上限",
                "计价倍率",
                "官方参考价",
              ].map((c) => (
                <th key={c}>{c}</th>
              ))}
            </tr>
          </thead>
          <tbody>
            {rows.map((m) => (
              <tr key={m.id}>
                <td>
                  <code>{m.id}</code>
                </td>
                <td>{aliases.get(m.id)?.join("、") || "未发布"}</td>
                <td>{m.name || "—"}</td>
                <td>{m.context?.toLocaleString() ?? "—"}</td>
                <td>
                  <strong>{m.rate ?? "未提供"}</strong>
                  {m.original && m.rate !== m.original + "x" ? (
                    <small>原倍率 {m.original}x</small>
                  ) : null}
                </td>
                <td>{m.reference || "未提供"}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {!rows.length && (
        <div className="empty">
          {loading
            ? "正在读取本地目录…"
            : !account
              ? "请先在账号池添加账号"
              : items.length
                ? "没有匹配的模型"
                : "暂无缓存，点击「刷新目录」获取"}
        </div>
      )}
      <p className="rateSummary">
        倍率表示供应商标注的消耗速率。未提供倍率或价格时不推算费用。同一供应商的不同账号可能有不同权益。
      </p>
    </section>
  );
}
