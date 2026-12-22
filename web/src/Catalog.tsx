import { useState } from "react";
import { Search, ChevronRight } from "lucide-react";
import type { Account, Data, ModelItem } from "./api";

type Entry = { upstream: string; alias: string };
type Props = {
  account: Account;
  provider: string;
  routes: Data["routes"];
  models: string[];
  details: ModelItem[];
  busy: boolean;
  single: (model: string) => void;
  publish: (rows: Entry[], priority: number) => Promise<void> | void;
};

export function Catalog({
  account,
  provider,
  routes,
  models,
  details,
  busy,
  single,
  publish,
}: Props) {
  const [filter, setFilter] = useState("");
  const [only, setOnly] = useState(false);
  const [selected, setSelected] = useState(new Set<string>());
  const [names, setNames] = useState(new Map<string, string>());
  const [priority, setPriority] = useState("10");
  const rates = new Map(details.map((m) => [m.id, m.rate]));
  const described = new Map(details.map((m) => [m.id, m.name?.trim() ?? ""]));
  const info = new Map(details.map((m) => [m.id, m]));
  const defaultName = (m: string) => {
    const name = described.get(m);
    return name ? name.toLowerCase() : m;
  };
  const aliasOf = (m: string) => (names.get(m) ?? defaultName(m)).trim();
  const used = new Set(routes.map((r) => r.alias));
  const bound = new Map<string, string>();
  for (const r of routes) {
    if (
      r.provider === account.provider &&
      (!bound.has(r.upstream) || r.enabled)
    )
      bound.set(r.upstream, r.enabled ? "已发布" : "已下线");
  }
  const search = filter.trim().toLowerCase();
  const visible = models.filter(
    (m) => (!only || selected.has(m)) && m.toLowerCase().includes(search),
  );
  const selectable = visible.filter((m) => !bound.has(m) || selected.has(m));
  const checked = selectable.filter((m) => selected.has(m)).length;
  const all = checked > 0 && checked === selectable.length;
  const rows = Array.from(selected, (upstream) => ({
    upstream,
    alias: aliasOf(upstream),
  }));
  const counts = new Map<string, number>();
  for (const { alias } of rows) counts.set(alias, (counts.get(alias) ?? 0) + 1);
  const issues = new Map<string, string>();
  const encoder = new TextEncoder();
  for (const { alias, upstream } of rows) {
    if (!alias || encoder.encode(alias).length > 128 || /\p{Cc}/u.test(alias))
      issues.set(upstream, "名称须为 1–128 字节且不含控制字符");
    else if (used.has(alias)) issues.set(upstream, "名称已占用，请修改");
    else if (counts.get(alias)! > 1) issues.set(upstream, "批内重名，请修改");
  }
  function toggle(models: string[], add: boolean) {
    const next = new Set(selected);
    for (const m of models)
      if (add) next.add(m);
      else next.delete(m);
    setSelected(next);
    if (!next.size) setOnly(false);
  }
  function rename(m: string, value: string) {
    setNames(new Map(names).set(m, value));
    if (!selected.has(m)) setSelected(new Set(selected).add(m));
  }
  return (
    <form
      className="catalog"
      onSubmit={(e) => {
        e.preventDefault();
        if (!rows.length || issues.size || busy) return;
        void (async () => {
          try {
            await publish(rows, Number(priority));
            setSelected(new Set());
            setNames(new Map());
          } catch {}
        })();
      }}
    >
      <h2>上游模型目录</h2>
      <p>
        {provider} · {account.name} · 共 {models.length} 个模型
      </p>
      <fieldset disabled={busy}>
        <div className="catalogSearch">
          <Search size={17} />
          <input
            type="search"
            aria-label="搜索上游模型"
            placeholder="搜索上游模型"
            value={filter}
            onChange={(e) => setFilter(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") e.preventDefault();
            }}
          />
        </div>
        <div className="catalogBar">
          <label>
            <input
              type="checkbox"
              ref={(el) => {
                if (el) el.indeterminate = checked > 0 && !all;
              }}
              checked={all}
              disabled={!selectable.length}
              onChange={(e) => toggle(selectable, e.target.checked)}
            />
            全选当前结果 ({selectable.length})
          </label>
          <button
            type="button"
            className="text"
            disabled={!selected.size}
            onClick={() => {
              setOnly(!only);
              setFilter("");
            }}
          >
            {only ? "查看全部" : "只看已选"} ({selected.size})
          </button>
          <button
            type="button"
            disabled={!selected.size}
            onClick={() => toggle([...selected], false)}
          >
            清空
          </button>
        </div>
        <div className="catalogList">
          <div className="catalogHead">
            <span>上游模型</span>
            <span>名称 / 描述</span>
            <span>模型名</span>
            <span>配速</span>
            <span>操作</span>
          </div>
          {visible.map((m) => {
            const active = selected.has(m);
            const issue = issues.get(m);
            const detail = info.get(m);
            const title = detail?.name?.trim() ?? "";
            const desc = detail?.description?.trim() ?? "";
            return (
              <div className={"catalogRow" + (active ? " picked" : "")} key={m}>
                <label>
                  <input
                    type="checkbox"
                    checked={active}
                    disabled={!active && bound.has(m)}
                    onChange={(e) => toggle([m], e.target.checked)}
                  />
                  <span>{m}</span>
                </label>
                <div className="catalogMeta">
                  {title && <span className="catalogName">{title}</span>}
                  {desc && desc !== title && (
                    <span className="catalogDesc">{desc}</span>
                  )}
                  {detail?.isNew && (
                    <span className="catalogNew" title="isNew">
                      New
                    </span>
                  )}
                  {!title && !desc && !detail?.isNew && (
                    <span className="catalogDesc">—</span>
                  )}
                </div>
                {bound.has(m) && !active ? (
                  <span className="catalogBound">{bound.get(m)}</span>
                ) : (
                  <div className="catalogAlias">
                    <input
                      className="aliasInput"
                      aria-label={m + " 的对外模型名"}
                      aria-invalid={!!issue}
                      value={names.get(m) ?? defaultName(m)}
                      onChange={(e) => rename(m, e.target.value)}
                    />
                    {issue && <small>{issue}</small>}
                  </div>
                )}
                <span className="catalogRate">{rates.get(m) ?? "—"}</span>
                <button
                  type="button"
                  className="text"
                  disabled={!!selected.size}
                  aria-label={"单独发布 " + m}
                  onClick={() => single(m)}
                >
                  单独发布
                  <ChevronRight size={14} />
                </button>
              </div>
            );
          })}
          {!visible.length && (
            <div className="empty">
              {models.length ? "没有匹配的模型" : "该账号未返回可发布模型"}
            </div>
          )}
        </div>
        <p className="catalogHint">
          勾选后可修改模型名，默认取模型描述名称的小写；配速来自上游计费倍率或消耗速率。全选会跳过已发布和已下线的模型，复用已有别名请单独发布。
        </p>
        {issues.size > 0 && (
          <button
            type="button"
            className="catalogIssue"
            onClick={() => {
              setOnly(true);
              setFilter(issues.keys().next().value ?? "");
            }}
          >
            有 {issues.size} 个名称需要修改，查看冲突
          </button>
        )}
        <div className="catalogFooter">
          <label>
            统一优先级
            <input
              type="number"
              min="1"
              max="100"
              required
              value={priority}
              onChange={(e) => setPriority(e.target.value)}
            />
          </label>
          <button
            className="primary"
            disabled={!rows.length || !!issues.size || busy}
          >
            {busy ? "发布中…" : "发布已选 (" + rows.length + ")"}
          </button>
        </div>
      </fieldset>
    </form>
  );
}
