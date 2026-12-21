import { Mark } from "./Status";
import { useState, useEffect, useRef, type FormEvent } from "react";
import { api } from "./api";
import { Copy, Send } from "lucide-react";
const url = location.origin + "/v1/chat/completions";
type Output = {
  body: string;
  status: string;
  elapsed: number;
  id?: string;
  tokens?: number;
  raw?: string;
};
export function QuickTest({
  aliases,
  scoped,
}: {
  aliases: string[];
  scoped: boolean;
}) {
  const [key, setKey] = useState("");
  const [gateway, setGateway] = useState("");
  const [revealed, reveal] = useState(false);
  const [getting, setGetting] = useState(!scoped);
  const [notice, setNotice] = useState("");
  async function access(reset = false) {
    if (
      reset &&
      !confirm("重置默认网关密钥？旧密钥将立即失效，已接入的客户端需要更新。")
    )
      return;
    setGetting(true);
    reveal(false);
    mark("");
    try {
      const r = await api<{ enabled: boolean; key?: string }>("gateway", {
        op: reset ? "reset" : "get",
      });
      setGateway(r.key ?? "");
      setKey(r.key ?? "");
      setNotice(r.enabled ? "" : "默认密钥已撤销，重置后可重新使用。");
    } catch {
      setNotice("未获取到默认密钥，请检查管理会话并重试。");
    } finally {
      setGetting(false);
    }
  }
  useEffect(() => {
    if (!scoped) void access();
  }, [scoped]);
  const [prompt, setPrompt] = useState("请只回复：连接成功");
  const [model, setModel] = useState("");
  const [busy, spin] = useState(false);
  const [result, setResult] = useState<Output>();
  const [copied, mark] = useState("");
  const active = useRef<AbortController | null>(null);
  useEffect(() => () => active.current?.abort(), []);
  const alias = aliases.includes(model) ? model : (aliases[0] ?? "");
  const body = JSON.stringify(
    {
      model: alias,
      messages: [{ role: "user", content: prompt }],
      stream: false,
    },
    null,
    2,
  );
  const example = [
    'curl "' + url + '"',
    '  -H "Authorization: Bearer $MH_API_KEY"',
    '  -H "Content-Type: application/json"',
    "  --data-binary '" + body.replaceAll("'", "'\\''") + "'",
  ].join(" \\" + "\n");
  async function copy(value: string, label: string) {
    try {
      await navigator.clipboard.writeText(value);
      mark(label);
    } catch {
      mark("请手动复制");
    }
  }
  async function submit(e: FormEvent) {
    e.preventDefault();
    if (active.current || !alias || !key.trim() || !prompt.trim()) return;
    const controller = new AbortController();
    active.current = controller;
    spin(true);
    setResult(undefined);
    const start = performance.now();
    const elapsed = () => Math.round(performance.now() - start);
    try {
      const resp = await fetch(url, {
        method: "POST",
        credentials: "omit",
        redirect: "error",
        headers: {
          "Content-Type": "application/json",
          Authorization: "Bearer " + key.trim(),
        },
        body,
        signal: controller.signal,
      });
      const data = await resp.json().catch(() => null);
      setResult({
        status: "HTTP " + resp.status,
        elapsed: elapsed(),
        id: resp.headers.get("x-request-id") || undefined,
        tokens: data?.usage?.total_tokens,
        body: String(
          data?.choices?.[0]?.message?.content ??
            data?.error?.message ??
            "接口未返回对话内容",
        ),
        raw: JSON.stringify(data, null, 2),
      });
    } catch {
      setResult({
        status: controller.signal.aborted ? "已取消" : "连接失败",
        elapsed: elapsed(),
        body: controller.signal.aborted
          ? "已停止等待响应，上游可能已计费。"
          : "请检查本机服务和网络连接。",
      });
    } finally {
      active.current = null;
      spin(false);
    }
  }
  return (
    <section className="box block quickTest">
      <h2>快速接入</h2>
      <div className="testUrl">
        <b>Base URL</b>
        <code>{location.origin}/v1</code>
        <button
          type="button"
          onClick={() => copy(location.origin + "/v1", "base")}
        >
          <Copy size={14} />
          {copied === "base" ? "已复制" : "复制地址"}
        </button>
      </div>
      {scoped ? (
        <p className="explain">
          灰度模式仅接受单模型密钥，请在应用密钥页签发并在下方填入。
        </p>
      ) : (
        <>
          <div className="testUrl">
            <b>默认网关密钥</b>
            <code>
              {getting
                ? "读取中…"
                : gateway
                  ? revealed
                    ? gateway
                    : gateway.slice(0, 3) + "••••••••••••" + gateway.slice(-4)
                  : "不可用"}
            </code>
            {gateway && (
              <>
                <button type="button" onClick={() => reveal(!revealed)}>
                  {revealed ? "隐藏" : "显示"}
                </button>
                <button type="button" onClick={() => copy(gateway, "key")}>
                  <Copy size={14} />
                  {copied === "key" ? "已复制" : "复制密钥"}
                </button>
              </>
            )}
            <button
              type="button"
              disabled={getting || busy}
              onClick={() => access(true)}
            >
              重置密钥
            </button>
          </div>
          {notice && <p role="alert">{notice}</p>}
          <p>
            默认密钥可调用当前及后续发布的全部模型。可在「应用密钥」撤销。为其他应用接入时，建议签发单模型密钥。
          </p>
        </>
      )}
      <h2>快速测试</h2>
      <div className="testUrl">
        <b>POST</b>
        <code>{url}</code>
        <button type="button" onClick={() => copy(url, "URL")}>
          <Copy size={14} />
          {copied === "URL" ? "已复制" : "复制 URL"}
        </button>
      </div>
      <form className="edit" onSubmit={submit}>
        <div className="testFields">
          <label>
            已发布模型
            <select
              disabled={busy}
              required
              value={alias}
              onChange={(e) => setModel(e.target.value)}
            >
              {!aliases.length && <option value="">请先发布模型</option>}
              {aliases.map((a) => (
                <option key={a}>{a}</option>
              ))}
            </select>
          </label>
          <label>
            {gateway && key === gateway
              ? "测试密钥 · 已填入默认密钥"
              : "测试密钥 · 自定义"}
            <input
              type="password"
              autoComplete="off"
              disabled={busy || getting}
              required
              pattern="mh-.+"
              placeholder="mh-… 仅用于本次页面测试"
              value={key}
              onChange={(e) => setKey(e.target.value)}
            />
          </label>
        </div>
        <label>
          提示词
          <textarea
            required
            rows={3}
            value={prompt}
            disabled={busy}
            onChange={(e) => setPrompt(e.target.value)}
          />
        </label>
        <div className="testActions">
          <small>
            可换用单模型应用密钥。发送会调用真实上游，可能产生费用。
          </small>
          {busy ? (
            <button type="button" onClick={() => active.current?.abort()}>
              取消请求
            </button>
          ) : (
            <button
              className="primary"
              disabled={!alias || !prompt.trim() || !key.trim()}
            >
              <Send size={15} />
              发送测试
            </button>
          )}
        </div>
      </form>
      {busy && (
        <p role="status">
          <Mark tone="warn" /> 等待模型响应…
        </p>
      )}
      {result && (
        <div className="testResult" role="status">
          <strong>
            <Mark
              tone={
                result.status === "HTTP 200"
                  ? "ok"
                  : result.status === "已取消"
                    ? "paused"
                    : "error"
              }
            />{" "}
            {result.status} · {result.elapsed} ms
            {result.tokens != null ? " · " + result.tokens + " tokens" : ""}
          </strong>
          {result.id && <small>请求 ID　{result.id}</small>}
          <pre>{result.body}</pre>
          <details>
            <summary>完整响应</summary>
            <pre>{result.raw}</pre>
          </details>
        </div>
      )}
      <details>
        <summary>查看请求示例 · cURL</summary>
        <p>将环境变量 MH_API_KEY 设置为应用密钥。当前地址仅本机可访问。</p>
        <pre>{example}</pre>
        <button onClick={() => copy(example, "cURL")}>
          {copied === "cURL" ? "已复制" : "复制 cURL"}
        </button>
      </details>
      {copied === "请手动复制" && <small>{copied}</small>}
    </section>
  );
}
