import { useEffect, useState } from "react";
import { api, type Data } from "./api";

type Point = {
  calls: number;
  ok: number;
  finished: number;
  tokens: number | null;
  missing: number;
  estimated: number;
  latency: number | null;
  measured: number;
  plain_ms: number | null;
  plain_count: number;
};
type Trend = { start: number; step: number; points: (Point | null)[] };
const metrics = ["请求总量", "成功率", "平均首字延迟", "Token 用量"];
const windows = [1, 6, 24, 168];
const sum = (points: (Point | null)[]) => {
  const count = (field: keyof Point) =>
    points.reduce((n, p) => n + (p?.[field] ?? 0), 0);
  return {
    calls: count("calls"),
    ok: count("ok"),
    finished: count("finished"),
    tokens: points.some((p) => p?.tokens != null) ? count("tokens") : null,
    missing: count("missing"),
    estimated: count("estimated"),
    latency: count("latency"),
    measured: count("measured"),
    plain_count: count("plain_count"),
    plain_ms: count("plain_ms"),
  };
};
function value(p: Point | null, m: number) {
  if (m === 0) return p?.calls ?? 0;
  if (m === 1) return p?.finished ? (100 * p.ok) / p.finished : null;
  if (m === 2) return p?.measured ? (p.latency ?? 0) / p.measured : null;
  return p?.tokens ?? null;
}
function label(n: number | null, i: number) {
  if (n == null) return "—";
  return i === 1
    ? n.toFixed(2) + "%"
    : Math.round(n).toLocaleString("zh-CN") + (i === 2 ? " ms" : "");
}
function compare(a: Point, b: Point, i: number) {
  const x = value(a, i),
    y = value(b, i);
  if (
    x == null ||
    y == null ||
    !b.calls ||
    (i === 3 && (a.missing || b.missing))
  )
    return "暂无可比数据";
  if (i !== 1 && !y) return "上期为 0";
  const change = i === 1 ? x - y : (100 * (x - y)) / y;
  return (
    "较上期 " +
    (change > 0 ? "+" : "") +
    change.toFixed(2) +
    (i === 1 ? " 个百分点" : "%")
  );
}
const clock = new Intl.DateTimeFormat("zh-CN", {
  timeZone: "Asia/Shanghai",
  hour: "2-digit",
  minute: "2-digit",
  hourCycle: "h23",
});
const date = new Intl.DateTimeFormat("zh-CN", {
  timeZone: "Asia/Shanghai",
  month: "2-digit",
  day: "2-digit",
});
export function LiveTrend({ data }: { data: Data }) {
  const [hours, range] = useState(24);
  const [m, set] = useState(0);
  const [hover, focus] = useState<number | null>(null);
  const [result, update] = useState<Trend>();
  const [failed, fail] = useState(false);
  useEffect(() => {
    let live = true;
    api<Trend>("trend?hours=" + hours)
      .then((t) => {
        if (live) {
          update(t);
          fail(false);
        }
      })
      .catch(() => {
        if (live) fail(true);
      });
    return () => {
      live = false;
    };
  }, [hours, data]);
  const n = (result?.points.length ?? 0) / 2;
  const series = result?.points.slice(n) ?? [];
  const current = sum(series),
    previous = sum(result?.points.slice(0, n) ?? []);
  const values = series.map((p) => value(p, m));
  const max =
    m === 1
      ? 100
      : Math.ceil(Math.max(1, ...values.map((v) => v ?? 0)) / 4) * 4;
  const pos = (i: number) => (100 * (i + 0.5)) / n;
  const y = (v: number) => 100 - (100 * v) / max;
  // A missing reading breaks the line rather than implying a zero sample.
  const path = values
    .map((v, i) =>
      v == null
        ? ""
        : (values[i - 1] == null ? "M" : "L") + pos(i) + "," + y(v),
    )
    .join(" ");
  const time = (i: number) =>
    (result?.start ?? 0) + (n + i) * (result?.step ?? 0);
  const blank = !current.calls
    ? "暂无请求"
    : m === 2
      ? "暂无流式首字样本"
      : m === 3 && current.missing
        ? "上游未上报 Token"
        : "暂无有效样本";
  const selected = hover == null ? null : series[hover];
  const locate = (e: React.PointerEvent<HTMLDivElement>) => {
    const rect = e.currentTarget.getBoundingClientRect();
    focus(
      Math.max(
        0,
        Math.min(n - 1, Math.floor(((e.clientX - rect.left) * n) / rect.width)),
      ),
    );
  };
  return (
    <section className="trend box liveTrend">
      <header>
        <h2>请求趋势</h2>
        <div className="rangeBtns">
          {windows.map((h) => (
            <button
              key={h}
              aria-pressed={hours === h}
              onClick={() => {
                if (hours !== h) {
                  range(h);
                  update(undefined);
                  fail(false);
                  focus(null);
                }
              }}
            >
              {h === 168 ? "7 天" : h + " 小时"}
            </button>
          ))}
        </div>
      </header>
      {failed ? (
        <p role="alert">趋势加载失败，请刷新重试。</p>
      ) : !result ? (
        <p>正在读取请求记录…</p>
      ) : (
        <>
          <div className="tabs">
            {metrics.map((name, i) => (
              <button
                key={name}
                className={m === i ? "metric chosen" : "metric"}
                aria-pressed={m === i}
                onClick={() => {
                  set(i);
                  focus(null);
                }}
              >
                <span>{name}</span>
                <strong>
                  {i === 3 && current.missing && current.tokens == null
                    ? "未上报"
                    : label(value(current, i), i)}
                </strong>
                <small>
                  {i === 2 && !current.measured
                    ? current.plain_count
                      ? "非流式首段 " +
                        label(current.plain_ms / current.plain_count, 2)
                      : "暂无流式首字样本"
                    : i === 3 && (current.missing || current.estimated)
                      ? [
                          current.missing
                            ? current.missing + " 次成功请求缺失"
                            : "",
                          current.estimated
                            ? "含 " + current.estimated + " 次估算"
                            : "",
                        ]
                          .filter(Boolean)
                          .join(" · ")
                      : compare(current, previous, i)}
                </small>
              </button>
            ))}
          </div>
          <div className="chartWrap">
            <div
              className="plot"
              tabIndex={0}
              aria-label={metrics[m] + "趋势，方向键查看分时数据"}
              onPointerMove={locate}
              onPointerDown={locate}
              onPointerLeave={() => focus(null)}
              onBlur={() => focus(null)}
              onKeyDown={(e) => {
                if (e.key === "Escape") focus(null);
                if (e.key === "ArrowRight" || e.key === "ArrowLeft") {
                  e.preventDefault();
                  focus(
                    Math.max(
                      0,
                      Math.min(
                        n - 1,
                        (hover ?? (e.key === "ArrowLeft" ? n : -1)) +
                          (e.key === "ArrowLeft" ? -1 : 1),
                      ),
                    ),
                  );
                }
              }}
            >
              {[0, 1, 2, 3, 4].map((i) => (
                <div key={i} className="gridline" style={{ top: i * 25 + "%" }}>
                  <span>
                    {((max * (4 - i)) / 4).toLocaleString("zh-CN", {
                      notation: "compact",
                    })}
                    {m === 1 ? "%" : ""}
                  </span>
                </div>
              ))}
              {current.calls && values.some((v) => v != null) ? (
                <>
                  <svg
                    viewBox="0 0 100 100"
                    preserveAspectRatio="none"
                    aria-hidden="true"
                  >
                    <defs>
                      <linearGradient id="requestFill" x2="0" y2="1">
                        <stop stopColor="currentColor" stopOpacity=".22" />
                        <stop
                          offset="1"
                          stopColor="currentColor"
                          stopOpacity=".02"
                        />
                      </linearGradient>
                    </defs>
                    {m === 0 && (
                      <path
                        d={path + " V100 H" + pos(0) + " Z"}
                        fill="url(#requestFill)"
                      />
                    )}
                    <path
                      d={path}
                      stroke="currentColor"
                      fill="none"
                      strokeWidth="2.5"
                      vectorEffect="non-scaling-stroke"
                    />
                  </svg>
                  {values.map((v, i) =>
                    v == null || (!v && m === 0) ? null : (
                      <i
                        className="sampleDot"
                        key={i}
                        style={{ left: pos(i) + "%", top: y(v) + "%" }}
                      />
                    ),
                  )}
                </>
              ) : (
                <span className="emptyPlot">{blank}</span>
              )}
              {hover != null && (
                <div className="cross" style={{ left: pos(hover) + "%" }}>
                  <span
                    role="status"
                    style={hover >= n / 2 ? { right: 5 } : { left: 5 }}
                  >
                    {date.format(time(hover))} {clock.format(time(hover))}–
                    {clock.format(time(hover + 1))}
                    <br />
                    {metrics[m]} {label(values[hover], m)}
                    <br />
                    {selected?.calls ?? 0} 次 · 成功 {selected?.ok ?? 0} 次
                    {m === 3 && !!selected?.missing && (
                      <> · 缺失 {selected.missing}</>
                    )}
                  </span>
                </div>
              )}
              <div className="axis">
                {Array.from({ length: 7 }, (_, i) => (
                  <span key={i}>
                    {(hours === 168 ? date : clock).format(time((n * i) / 6))}
                  </span>
                ))}
              </div>
            </div>
          </div>
          <div className="trendNote">
            <small>
              上海时间 · 近 {hours === 168 ? "7 天" : hours + " 小时"} · 每{" "}
              {result.step / 60000} 分钟 · 上期为前一等长时段
            </small>
            <small>
              {
                [
                  current.finished +
                    " 次已结束 · " +
                    (current.calls - current.finished) +
                    " 次进行中",
                  "成功 " +
                    current.ok +
                    " / 已结束 " +
                    current.finished +
                    " 次，排除进行中请求",
                  "成功流式请求的首个非空文本 · " +
                    current.measured +
                    " 个样本" +
                    (current.plain_count
                      ? " · 非流式平均首段 " +
                        label(current.plain_ms / current.plain_count, 2)
                      : ""),
                  "仅累计上报值，缓存不重复计入 · " +
                    current.missing +
                    " 次成功请求缺失",
                ][m]
              }
            </small>
          </div>
        </>
      )}
    </section>
  );
}
