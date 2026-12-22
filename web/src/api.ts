type Named = { id: number; name: string };
export type Account = Named & {
  catalog_at: string | null;
  catalog_failed: boolean | null;
  quota: {
    exceeded: boolean;
    percent: number | null;
    total: number | null;
    remaining: number | null;
    used?: number | null;
    shared?: boolean;
    personal?: boolean;
    expires: number | null;
  } | null;
  quota_at: string | null;
  quota_due: string | null;
  quota_failed: boolean;
  catalog_due: string | null;
  login_name: string | null;
  provider: number;
  state: string;
  enabled: boolean;
  capacity: number;
  active: number;
};
export type Data = {
  runtime: {
    production: boolean;
    limit: number;
    active: number;
    rejected: number;
    draining: boolean;
  };
  cli_limit: number;
  cli_free: number;
  usage: {
    model: string;
    app: string;
    account: string;
    total: number;
    success: number;
    tokens: number | null;
    input: number | null;
    output: number | null;
    cached: number | null;
    credits: number | null;
    usd: number | null;
    missing: number;
    estimated: number;
    first_ms: number | null;
  }[];
  providers: (Named & { base: string })[];
  accounts: Account[];
  routes: {
    id: number;
    provider: number;
    alias: string;
    upstream: string;
    enabled: boolean;
    priority: number;
  }[];
  apps: (Named & { gateway: boolean; alias: string; enabled: boolean })[];
  requests: {
    id: string;
    model: string;
    started: string;
    detail: string | null;
    account_id: number | null;
    account: string;
    app: string;
    streaming: boolean;
    status: number;
    tokens: number | null;
    first_ms: number | null;
    elapsed_ms: number | null;
  }[];
  events: { id: number; created: string; action: string; resource: number }[];
  stats: {
    total: number;
    missing: number;
    estimated: number;
    credits: number | null;
    usd: number | null;
    pending: number;
    success: number;
    first_ms: number | null;
    tokens: number | null;
  }[];
  bases: string[];
};
export class SessionExpired extends Error {}
export async function api<T>(path: string, body?: object): Promise<T> {
  const resp = await fetch(
    "/admin/" + path,
    body === undefined
      ? {}
      : {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(body),
        },
  );
  if (resp.status === 401 && path !== "login") throw new SessionExpired();
  if (resp.status === 204) return undefined as T;
  const data = await resp.json().catch(() => null);
  if (!resp.ok || !data)
    throw Error(
      data?.error?.message ||
        (resp.status === 405
          ? "服务版本不匹配，接口尚未启用（HTTP 405）"
          : "请求失败（HTTP " + resp.status + "），请检查本机服务"),
    );
  return data;
}

export type ModelItem = {
  id: string;
  name?: string;
  description?: string;
  isNew?: boolean | null;
  context?: number;
  rate?: string;
  original?: number;
  reference?: string;
};
export type Snapshot = {
  items: ModelItem[];
  models: string[];
  updated?: string;
  failed?: boolean;
  next?: string;
};
