import {
  CircleCheck,
  CircleAlert,
  CirclePause,
  Clock3,
  CircleHelp,
} from "lucide-react";
export type Tone = "ok" | "warn" | "error" | "paused" | "unknown";
const symbols = {
  ok: CircleCheck,
  warn: Clock3,
  error: CircleAlert,
  paused: CirclePause,
  unknown: CircleHelp,
};
const colors = {
  ok: "s0",
  warn: "s1",
  error: "s2",
  paused: "s3",
  unknown: "s3",
};
export function Mark({ tone }: { tone: Tone }) {
  const Icon = symbols[tone];
  return <Icon className={"stateMark " + tone} aria-hidden="true" />;
}
export function accountTone(text: string): Tone {
  if (["已暂停", "待启用", "已下线", "已撤销"].includes(text)) return "paused";
  if (["授权异常", "额度已达上限"].includes(text)) return "error";
  if (["可用", "已发布", "有效"].includes(text)) return "ok";
  return "warn";
}
export function Badge({
  text,
  tone = accountTone(text),
}: {
  text: string;
  tone?: Tone;
}) {
  return (
    <span className={"status " + colors[tone]}>
      <Mark tone={tone} />
      {text}
    </span>
  );
}
