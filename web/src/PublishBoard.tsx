import { useEffect, useState } from "react";
import { RefreshCw } from "lucide-react";
import { api, type Account, type Data, type Snapshot } from "./api";
import { Catalog } from "./Catalog";

type Entry = { upstream: string; alias: string };

export function PublishBoard({
  data,
  single,
  onPublished,
  reload,
}: {
  data: Data;
  single: (account: Account, model: string) => void;
  onPublished: (count: number) => void;
  reload: () => Promise<void>;
}) {
  const { accounts, providers, routes } = data;
  const [id, pick] = useState(0);
  const [snapshot, setSnapshot] = useState<Snapshot>();
  const [error, fail] = useState("");
  const [pulling, setPulling] = useState(false);
  const [publishing, setPublishing] = useState(false);
  const [loading, wait] = useState(false);
  const busy = pulling || publishing;
  const chosen =
    accounts.find((a) => a.id === id) ??
    accounts.find((a) => a.catalog_at) ??
    accounts[0];
  const account = chosen?.id;
  const providerName = (pid: number) =>
    providers.find((p) => p.id === pid)?.name ?? "";

  useEffect(() => {
    setSnapshot(undefined);
    fail("");
    if (!chosen?.catalog_at) return;
    let cancelled = false;
    wait(true);
    api<Snapshot>("catalog", { id: chosen.id })
      .then((r) => {
        if (!cancelled) setSnapshot(r);
      })
      .catch((e) => {
        if (!cancelled) fail(e instanceof Error ? e.message : "读取目录失败");
      })
      .finally(() => {
        if (!cancelled) wait(false);
      });
    return () => {
      cancelled = true;
    };
  }, [account, chosen?.catalog_at, chosen?.catalog_failed]);

  async function refresh() {
    if (!chosen || busy) return;
    setPulling(true);
    fail("");
    try {
      setSnapshot(await api<Snapshot>("discover", { id: chosen.id }));
      await reload();
    } catch (e) {
      fail(e instanceof Error ? e.message : "拉取模型失败");
    } finally {
      setPulling(false);
    }
  }

  async function publish(rows: Entry[], priority: number) {
    if (!chosen) return;
    setPublishing(true);
    fail("");
    try {
      const result = await api<{ count: number }>("publish", {
        account: chosen.id,
        priority,
        routes: rows,
      });
      onPublished(result.count);
      await reload();
    } catch (e) {
      fail(e instanceof Error ? e.message : "批量发布失败");
      throw e;
    } finally {
      setPublishing(false);
    }
  }

  const models = snapshot?.models ?? snapshot?.items?.map((m) => m.id) ?? [];
  return (
    <section className="box publishBoard">
      <header>
        <div>
          <h2>拉取并批量发布</h2>
          <p>选择账号拉取上游模型目录，勾选后批量发布为模型别名。</p>
        </div>
        <div className="publishTools">
          <select
            aria-label="发布账号"
            value={account ?? ""}
            disabled={!accounts.length || busy}
            onChange={(e) => pick(Number(e.target.value))}
          >
            {accounts.map((a) => (
              <option key={a.id} value={a.id}>
                {providerName(a.provider)} · {a.name}
                {a.catalog_at ? "" : "（未拉取）"}
              </option>
            ))}
          </select>
          <button
            className="primary"
            disabled={!chosen || busy || loading}
            onClick={() => void refresh()}
          >
            <RefreshCw size={15} className={pulling ? "spin" : ""} />
            {pulling ? "拉取中…" : "拉取模型"}
          </button>
        </div>
      </header>
      {error && (
        <p role="alert" className="error publishError">
          {error}
        </p>
      )}
      <div className="publishBody">
        {!accounts.length ? (
          <div className="empty">请先在账号池添加账号</div>
        ) : loading ? (
          <div className="empty">正在读取本地目录…</div>
        ) : !chosen || !snapshot || !models.length ? (
          <div className="empty">
            {snapshot?.failed
              ? "上次拉取失败，暂无可用模型目录，请重试「拉取模型」。"
              : "暂无模型目录，点击「拉取模型」获取。"}
          </div>
        ) : (
          <Catalog
            key={account}
            account={chosen}
            provider={providerName(chosen.provider)}
            routes={routes}
            models={models}
            details={snapshot.items ?? []}
            busy={busy}
            single={(m) => single(chosen, m)}
            publish={publish}
          />
        )}
      </div>
    </section>
  );
}
