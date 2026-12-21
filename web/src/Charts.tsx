import { useState } from "react";
import { ArrowDownRight, ArrowUpRight, ChevronRight } from "lucide-react";
import { states, colors, Account, providers, factor, number } from "./data";
const sample = [
  30, 32, 28, 39, 34, 45, 42, 36, 41, 34, 32, 30, 24, 28, 20, 23, 22, 30, 25,
  29, 32, 42, 38, 57, 46, 53, 48, 51, 45, 40, 49, 58, 55, 64, 61, 68, 58, 51,
  56, 42, 40, 45, 39, 52, 60, 54, 65, 63, 75, 70, 85, 79, 73, 78, 67, 68, 59,
  62, 53, 46, 55, 51, 61, 67, 59, 62, 51, 57, 61, 73, 63, 65, 69,
];
const timeLabels = [
  ["17:00", "17:10", "17:20", "17:30", "17:40", "17:50", "18:00"],
  ["12:00", "13:00", "14:00", "15:00", "16:00", "17:00", "18:00"],
  ["18:00", "22:00", "02:00", "06:00", "10:00", "14:00", "18:00"],
  ["12/14", "12/15", "12/16", "12/17", "12/18", "12/19", "12/20", "12/21"],
];
const metrics = ["请求总量", "成功率", "平均首字延迟", "Token 用量"];
export function Trend({ period }: { period: number }) {
  const [m, set] = useState(0),
    [hover, focus] = useState<number | null>(null);
  const f = factor[period],
    total = providers.reduce((s, p) => s + Math.round(p.req * f), 0);
  const vals = [
    number(total),
    [99.96, 99.89, 99.93, 99.91][period],
    [328, 369, 356, 384][period],
    (84.6 * f).toFixed(1),
  ];
  const raw = sample.map(
    (_, i) =>
      sample[(i + sample.length + 9 * (period - 2) + 4 * m) % sample.length],
  );
  const sum = raw.reduce((a, b) => a + b);
  const v = raw.map(
    (x) =>
      [
        (total * x) / sum,
        Math.min(100, Number(vals[1]) + (x - sum / 73) * 0.001),
        Number(vals[2]) + (x - sum / 73) * 4,
        (84.6 * f * x) / sum,
      ][m],
  );
  const max = [
    Math.ceil(Math.max(...v) / 400) * 400,
    100,
    600,
    Math.ceil(Math.max(...v) * 2) / 2,
  ][m];
  const min = m === 1 ? 99.8 : 0;
  const pts = v.map((n, i) => [i * 10, 200 - (200 * (n - min)) / (max - min)]);
  let path = "M" + pts[0].join(",");
  for (let i = 1; i < pts.length; i++) {
    const [x, y] = pts[i];
    path +=
      " C" +
      (x - 6) +
      " " +
      pts[i - 1][1] +
      " " +
      (x - 4) +
      " " +
      y +
      " " +
      x +
      " " +
      y;
  }
  const label = (n: number) =>
    m === 1
      ? n.toFixed(2) + "%"
      : m === 3
        ? +n.toFixed(3) + "M"
        : n >= 1000
          ? +(n / 1000).toFixed(2) + "k"
          : number(n);
  const time = (i: number) => {
    const d = new Date(
      Date.UTC(2026, 11, 21, 18) -
        [1, 6, 24, 168][period] * 3600000 * (1 - i / 72),
    );
    return d
      .toISOString()
      .slice(period === 3 ? 5 : 11, 16)
      .replace("T", " ");
  };
  return (
    <section className="trend box">
      <div className="tabs">
        {metrics.map((name, i) => (
          <button
            key={name}
            className={i === m ? "metric chosen" : "metric"}
            aria-pressed={m === i}
            onClick={() => {
              set(i);
              focus(null);
            }}
          >
            <span>{name}</span>
            <strong>
              {vals[i]}
              <small>{["", "%", "ms", "M"][i]}</small>
            </strong>
            <span className={"delta " + (i === 2 ? "lower" : "")}>
              {i === 2 ? <ArrowDownRight /> : <ArrowUpRight />}
              {
                [
                  [6.8, 11.5, 18.6, 12.4],
                  [0.03, 0.06, 0.08, 0.05],
                  [4.7, 2.3, 6.2, 5.2],
                  [8.2, 15.7, 12.4, 18],
                ][i][period]
              }
              %<em>较上期</em>
            </span>
          </button>
        ))}
      </div>
      <div className="chartWrap">
        <div
          className="plot"
          tabIndex={0}
          aria-label={metrics[m] + "趋势，方向键查看采样点"}
          onKeyDown={(e) => {
            if (["ArrowLeft", "ArrowRight"].includes(e.key)) {
              e.preventDefault();
              focus(
                Math.max(
                  0,
                  Math.min(
                    72,
                    (hover ?? 36) + (e.key === "ArrowLeft" ? -1 : 1),
                  ),
                ),
              );
            }
            if (e.key === "Escape") focus(null);
          }}
          onBlur={() => focus(null)}
          onMouseMove={(e) => {
            const r = e.currentTarget.getBoundingClientRect();
            focus(
              Math.max(
                0,
                Math.min(72, Math.round(((e.clientX - r.x) * 72) / r.width)),
              ),
            );
          }}
          onMouseLeave={() => focus(null)}
        >
          {[0, 1, 2, 3, 4].map((i) => (
            <div key={i} className="gridline" style={{ top: i * 25 + "%" }}>
              <span>{label(max - ((max - min) * i) / 4)}</span>
            </div>
          ))}
          <svg viewBox="0 0 720 200" preserveAspectRatio="none">
            <defs>
              <linearGradient id="sea" x2="0" y2="1">
                <stop stopColor="#296afa" stopOpacity=".23" />
                <stop offset="1" stopColor="#296afa" stopOpacity=".015" />
              </linearGradient>
            </defs>
            <path d={path + " V200 H0 Z"} fill="url(#sea)" />
            <path
              d={path}
              stroke="#2866f4"
              strokeWidth="2.5"
              vectorEffect="non-scaling-stroke"
              fill="none"
            />
          </svg>
          {hover != null && (
            <div className="cross" style={{ left: (hover / 72) * 100 + "%" }}>
              <b style={{ top: pts[hover][1] / 2 + "%" }} />
              <span style={hover > 48 ? { right: 9 } : { left: 9 }}>
                {time(hover)}
                <br />
                {metrics[m]}　{label(v[hover])}
                {m === 2 ? "ms" : ""}
              </span>
            </div>
          )}
          <div className={period === 3 ? "axis week" : "axis"}>
            {timeLabels[period].map((l, i) => (
              <span key={i}>{l}</span>
            ))}
          </div>
        </div>
      </div>
    </section>
  );
}
export function Donut({
  rows,
  open,
}: {
  rows: Account[];
  open: (i: number) => void;
}) {
  const nums = states.map((_, i) => rows.filter((a) => a.status === i).length);
  return (
    <section className="box health">
      <header>
        <h2>账号健康</h2>
        <button className="text" onClick={() => open(-1)}>
          查看全部 <ChevronRight />
        </button>
      </header>
      <div className="ring">
        <svg viewBox="0 0 160 160">
          {nums.map(
            (n, i) =>
              n > 0 && (
                <circle
                  key={i}
                  cx="80"
                  cy="80"
                  r="68"
                  pathLength="100"
                  stroke={colors[i]}
                  fill="none"
                  strokeWidth="14"
                  strokeDasharray={
                    Math.max(0.1, (n / rows.length) * 100 - 0.7) + " 100"
                  }
                  strokeDashoffset={
                    (-nums.slice(0, i).reduce((a, b) => a + b, 0) /
                      rows.length) *
                    100
                  }
                  transform="rotate(-90 80 80)"
                />
              ),
          )}
        </svg>
        <div>
          <strong>{rows.length}</strong>
          <span>账号总数</span>
        </div>
      </div>
      <div className="legend">
        {nums.map((n, i) => (
          <button key={i} onClick={() => open(i)}>
            <i style={{ background: colors[i] }} />
            {states[i]}
            <b>{n}</b>
            <small>{((100 * n) / rows.length).toFixed(1)}%</small>
          </button>
        ))}
      </div>
    </section>
  );
}
