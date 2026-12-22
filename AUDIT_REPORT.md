# ChinaCPA (Go) → ModelHarbor (Rust) 全量双向 Diff Audit 报告

- 审计日期：2026-12-22
- 原仓库：`/Users/jawf/Development/sourceCode/OpenSource/ChinaCPA`
- 新仓库：`/Users/jawf/Development/sourceCode/OpenSource/ModelHarbor-main`
- 范围：API 契约、数据模型、并发/后台任务、配置/环境变量、外部依赖、TODO/占位符扫描，以及供应商/视频/翻译器/控制台等业务能力。
- 状态口径：
  - 【已迁移】：主要行为与契约等价，或已有更严格的等价实现。
  - 【部分缺失】：主路径存在，但仍有字段、分支、边界、能力或契约差异。
  - 【完全遗漏】：新仓库没有对应能力/接口。
  - 反向差异（Rust 新增或有意改变）集中列在第 4 节，不混入遗漏清单。
- 说明：本报告只记录静态审计结果与证据，**未修改任何业务代码**。行号基于当前工作区快照。

## 架构映射说明

| Go (ChinaCPA) | Rust (ModelHarbor) | 结论 |
|---|---|---|
| 单二进制 + `config.json` + `data/` 文件/bbolt/JSONL | axum + PostgreSQL + `.local` 文件 + `mh-providers` Go 适配器子进程 + Qoder CN Node CLI | 架构性替换；需核对能力与契约，不能按 URL 逐字映射 |
| 管理面板 `/api/*` + 内嵌 SPA | `/admin/*` JSON API + `web/dist` 静态前端 | 管理面重新设计；大量面板能力缺失 |
| 单网关 API Key（可置空关闭鉴权） | 应用级密钥（`mh-*`、digest 存库、按 alias 作用域）+ 默认网关密钥 | 鉴权模型有意改变；但缺少 Go 的开放模式与单密钥语义 |
| 内存账号池 + 供应商接口（配额/签到/任务/图片/视频） | 数据库路由/账号 + 供应商 IPC 子集 + 仅 Qoder CN 的 CLI | 供应商能力裁剪明显 |
| SQLite/bbolt 请求日志 + 本地计价（USD/CNY） | PostgreSQL `requests` 表 + Qoder credits/usd 估算 | 请求日志统计、保留清理、CNY 成本未迁移 |
| Redis | 无 | 两边均未使用 Redis，无差异 |

---

## 1. API 路由与契约层

| ID | 功能点 | 状态 | Go 证据（文件:行） | Rust 目标/证据 | 差异与影响 | 优先级 |
|---|---|---|---|---|---|---|
| A01 | 对话主路由 `/v1/chat/completions` | 已迁移 | `internal/gateway/gateway.go:98` | `src/main.rs:288`, `src/proxy.rs:1156-1360` | 路径、POST、流式/非流式均存在 | — |
| A02 | Responses 路由 `/v1/responses` | 部分缺失 | `internal/gateway/translate.go:38-106` | `src/main.rs:289`, `src/proxy.rs:1160-1360` | 路由存在；请求体上限、错误 envelope、翻译边缘差异见 A08/A12/T 系列 | P2 |
| A03 | Claude Messages 路由 `/v1/messages` | 部分缺失 | `internal/gateway/translate.go:110-180` | `src/main.rs:290`, `src/proxy.rs:1367-1372`, `src/proxy.rs:1140-1154` | 路由与 Anthropic 错误格式存在；body 上限与翻译边缘差异 | P2 |
| A04 | 图片生成路由 `/v1/images/generations`、`/api/v3/images/generations` | 部分缺失 | `internal/gateway/media.go:38-39,57-121,192-244` | `src/main.rs:291-292`, `src/proxy.rs:1374-1894` | 已支持 OpenAI/Ark 路径、远端通用供应商与豆包原生适配器、b64 转存/透传；但豆包每日图片计数/配额限制、Go 错误提示分支与全部 ImageGenerator 供应商覆盖未齐 | P1 |
| A05 | 视频生成/查询路由 `/api/v3/contents/generations/tasks`、`/tasks/{id}`、`/v1/videos`、`/v1/videos/{id}` | 完全遗漏 | `internal/gateway/media.go:40-43,357-603` | 无（`src/main.rs:285-293` 未注册） | 视频创建、异步任务、5s 轮询 20min、任务查看、计费/失败处理全部缺失 | **P0** |
| A06 | 媒体端点错配校验 | 部分缺失 | `internal/gateway/gateway.go:675-679`, `internal/gateway/media.go:83,410` | `src/proxy.rs:1376` 仅 `IMAGE_UNSUPPORTED` | 对话/图片/视频互相调用时的错误提示与路由前拦截不完整；视频类型不存在 | P1 |
| A07 | 鉴权方式（Bearer / x-api-key、关闭鉴权） | 部分缺失 | `internal/gateway/gateway.go:115-131` | `src/proxy.rs:69-88` | Rust 支持 Bearer/x-api-key，但仅接受 `mh-` 且必须查库；无 Go 的空密钥开放调用/固定单密钥热更新语义；作用域模型不同 | P1 |
| A08 | 请求体大小限制 | 部分缺失 | `gateway.go:642+` 16MB chat/responses/messages；`media.go:57-121` 8MB image；`media.go:357-457` 4MB video；`internal/panel/panel.go:1059+` | `src/main.rs:272-275` publish 1MB、`src/main.rs:293` API 4MB、`src/main.rs:296` login 16KB；`src/proxy.rs:1160-1166` 15s 读取 | Rust API 统一 4MB，低于 Go 对话 16MB/图片 8MB；Go `LimitReader` 静默截断，Rust 超大返回 413/400 语义不同 | P1 |
| A09 | 请求超时/读取超时 | 部分缺失 | `internal/config/config.go:77-81`, `cmd/chinacpa/main.go:179-184`；provider 各自超时 | `src/main.rs:252-257` connect 5s/total 300s；`src/proxy.rs:1156-1166` body 15s；`src/proxy.rs:276-348` 60s chunk | Rust 无 Go `ReadTimeout/WriteTimeout` 配置；Go 超时可 0=不限，Rust 硬编码且各路径不同（qodercn/native 60s、图片 600s） | P2 |
| A10 | 路由解析：发布模型 / `provider:model` / 裸名 / 别名 | 完全遗漏（直连/别名/策略） | `internal/pool/pool.go:736-871`；`gateway.go:579-640` | `src/proxy.rs:1190-1211` 只查 `routes` 表 | Rust 仅支持已发布 alias；无法 `provider:model` 直连、无法裸模型名唯一匹配、无 `model_aliases`、无 channel `priority/round_robin` 选择、无账号白名单/渠道类型；`/v1/models` 只返回 enabled routes | **P0** |
| A11 | 会话键与亲和路由 | 完全遗漏 | `internal/gateway/gateway.go:213-258`；`internal/pool/pool.go:309-356` | `src/proxy.rs:28-66` | Rust 无 `sessionKeyOfRequest`（X-Conversation-ID/prompt_cache_key/conversation id/user+system+首条 user 哈希），无 24h sticky 亲和；影响上游前缀缓存命中与同会话账号稳定 | **P0** |
| A12 | 错误 envelope 与状态映射 | 部分缺失 | `gateway.go:1019-1029` `{"error":{"message","type","code"}}`；`translate.go` Anthropic 分支 | `src/main.rs:60-76` 增 `param:null,code:null`；`src/proxy.rs:646-651` 状态收敛 | Go 透传更多上游状态；Rust 最终状态只保留 400/422/429/503/504，其余 502；错误文案/type 映射不同；Anthropic 错误格式另走 `messages_error` | P2 |
| A13 | HTTP 方法校验（405 JSON） | 部分缺失 | 各 handler 显式返回 JSON 405（如 `gateway/translate.go:39-42,111-114`） | axum `post/get` 路由由框架返回 405；`images` 使用 `any` | 方法不匹配时 Rust 多为空/文本 405，不是统一 JSON envelope | P2 |
| A14 | 管理面认证与 Cookie | 部分缺失 | `internal/panel/panel.go:151-184` 无状态 `ccpa_session` SHA-256，7 天 | `src/admin.rs:12-45` 内存 session、8h、最多 32；`/admin/logout:47-56` | Rust 重启即失效、最多 32 客户端；Go 跨重启/多客户端可用；无登录失败限速 | P1 |
| A15 | 管理面板 SSE 实时事件 `/api/stream/events` | 完全遗漏 | `internal/panel/panel.go:186-242`（20s ping；usage/quota/accounts 广播） | 无 | 桌面浮栏/前端无法实时收到用量、额度、账号变化 | **P0**（面板核心） |
| A16 | 面板 live/实时链路统计 `/api/live` 与请求统计 `/api/requests` | 完全遗漏 | `internal/panel/panel.go:1253-1307`；`internal/reqlog/reqlog.go:48+` | 无；`src/admin.rs:63-127` 只有最新 100 条 requests/events 与 24h 聚合 | 缺少 live links、分页过滤、Stats 分位数/按模型/状态/客户端/成本/延迟缺口 | P1 |
| A17 | 面板账号列表/删除 | 部分缺失 | `internal/panel/panel.go:461-481` GET/DELETE | `src/admin.rs:63-127` 返回账号；`src/admin.rs:218-402` 无删除账号 action | 不能删除账号；`rotate` 会重置启用状态，但没有显式删除/清理入口 | P1 |
| A18 | 面板账号动作 checkin/quota/refresh_token/toggle/resume | 部分缺失 | `internal/panel/panel.go:483-551` | `src/admin.rs:354-369` 仅 `toggle_account`；无 checkin/quota/refresh_token/resume；`rotate` 重置 `enabled=false,reason='待启用'` | 普通用户无法手动签到、刷新额度/token、恢复 `NeedsRelogin` 账号 | **P0**（业务运维） |
| A19 | 盘批量操作 checkin_all / refresh_all_quotas | 完全遗漏 | `internal/panel/panel.go:553-575` | 无（仅 `/admin/quota` 针对 Qoder CN） | 无法全账号签到/额度刷新 | P1 |
| A20 | 面板凭证导入 `/api/import` | 部分缺失 | `internal/panel/panel.go:1059-1092`（任意 provider，60s，导入后异步签到） | `src/admin.rs:218-231`, `src/providers.rs:129-151` | Rust `account` action 仅允许 native `providers::import` 支持的 qwen/qoder-intl（及 qodercn PAT 经 credential 处理）；workbuddy/trae/qwenwork/doubao 导入被拒绝；导入后不自动签到 | **P0** |
| A21 | 面板登录流程 callback/QR/mode/超时 | 部分缺失 | `internal/panel/panel.go:617-976`：login start/poll、callback_base/mode、35s、Trae callback、Doubao QR 页/图/status、ticket 30m 清理 | `src/admin.rs:405-494`：仅 start/poll/cancel，URL 由适配器返回，5m TTL，忽略 callback/mode；无 QR 页/图/status 路由 | Trae/Doubao 特殊回调与扫码体验缺失；pending 仅单 owner/单条；超时/错误形态不同 | P1 |
| A22 | 面板模型聚合 `/api/models`（按 provider、force refresh、doubao 兜底） | 部分缺失 | `internal/panel/panel.go:579-615` | `src/catalog.rs:143-150`, `src/admin.rs`（discover/catalog） | Rust 只有单账号发现/缓存，无按 provider 聚合、无 `refresh=1` 全量失效、无豆包未实例化目录兜底；模型字段也不齐（见 M 表） | P1 |
| A23 | 用量历史 `/api/usage`（days/range/history/rows/totals/CostCNY） | 完全遗漏 | `internal/panel/panel.go:1096-1171`；`internal/usage/usage.go:17-45,68-196` | `src/admin.rs:63-127` 仅 24h 聚合；无本地定价/CNY | 无法按 1-90 天、today/7d/30d/all 查看历史与成本 | **P0**（计费/运营） |
| A24 | 发布模型 `/api/publish`（models/usd_cny/channel_stats） | 部分缺失 | `internal/panel/panel.go:1183-1213`；`internal/pubmodel/pubmodel.go` | `src/admin.rs:498-551` 批量仅新建 routes；`src/admin.rs:314-325` 单条 `route` | 不支持更新已有路由/渠道列表/策略/类型/价格/USDCNY，不支持渠道统计；批量冲突整批回滚 | P1 |
| A25 | 运行设置 `/api/settings`（API key 热更新+持久化） | 部分缺失 | `internal/panel/panel.go:1219-1249`；`config.go:126-151` | `src/admin.rs:555-619` 默认网关密钥 get/reset，仅 local 可用；无 `config.json` 回写 | 生产禁止默认网关密钥；无法修改 Go 单 API Key/面板密码等设置 | P2 |
| A26 | 面板概览 `/api/overview` | 部分缺失 | `internal/panel/panel.go:400-457` | `src/dashboard.rs:112-127`, `overview.sql` | Rust 概览字段重新设计，缺 Go 的网关 URL/密钥状态/历史成本/签到状态等 | P2 |
| A27 | 安全头/Origin/Host 防护 | 反向差异 | Go 无统一 Host/Origin 校验与 CSP | `src/main.rs:104-124` | Rust 更严格，本地管理 API 绑定 Host/Origin | — |
| A28 | CORS | 已迁移（两边均无） | 无 CORS 中间件 | 无 CORS 中间件 | 一致；无缺口 | — |
| A29 | Panic/异常恢复 | 部分缺失 | Go `net/http` 连接级 recover；流 pump 有 defer 清理 | axum/hyper 无全局 catch-panic；`Trace`/`Ticket` 用 Drop 清理 | 单个 handler panic 会中止该连接；无统一 500 JSON；流式中断依赖 Drop | P2 |
| A30 | 流式响应 headers | 部分缺失 | `gateway/translate.go:184-190` `Content-Type/Cache-Control/Connection/X-Accel-Buffering` | `src/proxy.rs` SSE response header 设置（stream 分支） | 需核对 `Connection`/`X-Accel-Buffering` 是否与 Go 一致；Rust 额外 `x-request-id` | P2 |
| A31 | 上游错误透传与首帧错误检测 | 已迁移（且 Rust 更严） | `gateway.go:135-202, 364-552`；`media.go:461-496` | `src/proxy.rs:276-651`；`src/providers.rs:95-128` | 均有首帧/流中错误检测、账号轮换、risk-gate 3s 整链重试；Rust 还能中断流并记录 499 | — |
| A32 | Qoder CN 专属状态接口 | 反向/部分缺失 | Go 面板操作 qoder CN 配额/签到/刷新 | `src/dashboard.rs:94-110` 仅有 Qoder CN quota; `src/admin.rs:431-433` 登录 | 仅 Qoder CN 有独立巡检；签到/刷新 token 缺失 | P1 |

---

## 2. 数据模型与序列化

| ID | 功能点 | 状态 | Go 证据（文件:行） | Rust 目标/证据 | 差异与影响 | 优先级 |
|---|---|---|---|---|---|---|
| M01 | `Account` 账号结构 | 部分缺失 | `internal/model/types.go:5-50`（provider/uid/昵称/邮箱/access/refresh/expires/workbuddy 企业/域/realm/device token/trae machine/device/ug/private key/client/host/qwen resource/web cookie/doubao seed/source/disabled/needs_relogin/created/last_used，均 omitempty） | `migrations/001.sql` accounts 表（base/name/secret/sealed/capacity/enabled/cooldown/reason/upstream_id/quota/quota_at/quota_due/quota_failed/login_name）；`src/admin.rs:232-402` | Rust 供应商专属字段只在 sealed secret JSON 内，不落列、不暴露；缺 `needs_relogin` 独立语义（由 enabled/reason 近似）、`last_used_at`、`source` 等；Go 序列化字段不能直接对等 | P1 |
| M02 | `QuotaInfo` 额度结构 | 部分缺失 | `internal/model/types.go:53-75`（归一化 used/limit/remaining/unit/daily/healthy + provider 原始 credits/ide/work/requests_today/detail/fetched_at） | `migrations/001.sql` accounts.quota jsonb；`src/dashboard.rs:22-68` 仅 Qoder CN CLI 解析；`src/qodercn/identity.rs` | 仅 Qoder CN 有巡检；native provider 的配额快照不刷新、不存；Go 全平台 quota 能力缺失 | **P0** |
| M03 | `CheckinResult` 签到结构 | 完全遗漏 | `internal/model/types.go:78-86`（ok/already/info/message/credits_earned） | 无对应表/结构 | 签到结果无法表达/持久化/展示 | **P0** |
| M04 | `ModelInfo` 模型结构 | 部分缺失 | `internal/model/types.go:89-101`（id/provider/name/description/context_window/max_tokens/supports_tools/supports_images/credits/kind） | `src/catalog.rs:90-128` 存 `id/name/description/isNew/context/rate/original/reference`；`src/adapters/providers/main.go` 只输出 `Kind` 等有限字段 | `provider/max_tokens/supports_tools/supports_images/credits` 结构化字段丢失；`kind` 在 Rust 目录归一化后被丢弃，无法区分 chat/image/video 做端点校验和分组 | **P0** |
| M05 | `LoginSession` / `PollResult` | 部分缺失 | `internal/model/types.go:103-130`（URL/user_code/state/callback；PollResult status/message/account/qr_version） | `src/admin.rs:405-494` pending 只返回 `{id,url}`/`{pending:true}`/`{cancelled:true}` | 缺 `userCode`、`qr_version`、失败状态/错误消息、账号摘要；前端无法展示设备码/二维码刷新 | P1 |
| M06 | 请求日志 `Entry`/`Stats` | 部分缺失 | `internal/reqlog/reqlog.go:24-148,480-540`（ts/id/protocol/model/provider/account/stream/tokens/cache/costCNY/first/total/ok/error/attempts/reported_model/finish/client；Stats 分位数、按模型/状态/客户端/成本/延迟/缺口/UsageRows） | `migrations/001.sql` requests（id/app/model/account/streaming/status/tokens/meter/detail/created_at）；`src/proxy.rs:133-211` `Trace` | Rust 缺 `attempts` 链路、`reported_model`、`finish_reason`、client 分类、CNY cost、分页查询与 Stats；只有 detail/meter 的有限字段 | P1 |
| M07 | 用量 `usage.Record`/`Pricing`/历史 | 完全遗漏 | `internal/usage/usage.go:17-45,69-196`（JSONL 日文件、今日内存恢复、HistoryDays、默认价格表、USD/CNY Cost/CostCalls/CostFull） | 无等价模块；仅 `src/qodercn.rs:372-417` credits/usd 估算 | 无本地计价、无 CNY、无日/范围历史、无按模型 cost；面板/成本审计能力缺失 | **P0** |
| M08 | 发布模型/渠道统计模型 | 部分缺失 | `internal/pubmodel/pubmodel.go:28-180`（Models/Channels/Accounts/Strategy/Type/Pricing/USDCNY/channel stats 10s flush） | routes 表（alias/provider/upstream/priority/enabled）+ `model_catalogs` 缓存；`src/admin.rs:498-551` | 缺多渠道路由配置模型（一个 alias 多 provider/账号白名单/strategy/type）、价格表、渠道统计持久化 | **P0** |
| M09 | `Config` 结构/缺省/序列化 | 完全遗漏（等价配置） | `internal/config/config.go:12-105` | `src/runtime.rs:19-36` 仅 `MH_PROFILE`/`MH_MAX_INFLIGHT`；`src/main.rs:131-180` 硬编码 DB host/port/roles/.local | 所有业务配置项未迁移（详见第 4 节） | **P0** |
| M10 | 错误结构/JSON 字段 | 部分缺失 | `gateway.go:1019-1035` | `src/main.rs:44-76` | `param/code` 字段差异、状态码映射差异；见 A12 | P2 |
| M11 | 敏感信息序列化/不泄露 | 已迁移（Rust 更安全） | Go `/api/accounts` 直接序列化 Account（含 token 字段） | Rust secret 用 AES-GCM Vault；`/admin/data` 不返回 secret；`src/secret.rs:1-53`；`runtime.rs:123-129` 启动校验解密 | Rust 明显改进；Go 的明文 JSON 契约不照搬 | — |
| M12 | Qoder CN CLI `result_usage` 估算/credits | 已迁移 | Go qoder 直接解析上游 usage | `src/qodercn.rs:372-417,458-539` | 零 token 占位时按 context ratio 估算并标记 estimated；属于 Rust 新增实现 | — |
| M13 | 供应商适配器 IPC 请求/响应结构 | 部分缺失 | `internal/provider/provider.go:105-132` 完整接口；provider 特有 Account/Quota/Chat 行为 | `src/adapters/providers/main.go:47-65` `Request{ID,Op,Token,Account,Body}`；`src/providers.rs:95-127` 仅 frame/refresh/secret CAS | 无 session_key、无 quota/checkin/tasks/video 操作；适配器只能输出子集模型字段 | **P0** |
| M14 | 媒体任务内存模型 | 完全遗漏 | `internal/gateway/media.go:266-311` video task store | 无 | 无 video task ID/状态/结果/错误/轮询模型 | **P0** |

---

## 3. 后台任务、并发控制与资源生命周期

| ID | 功能点 | 状态 | Go 证据（文件:行） | Rust 目标/证据 | 差异与影响 | 优先级 |
|---|---|---|---|---|---|---|
| B01 | 定时调度器（1min tick：额度/签到/token 保活/任务） | 完全遗漏（除 Qoder CN/catalog） | `internal/scheduler/scheduler.go:53-96,107-262`；`cmd/chinacpa/main.go:160-174` | `src/dashboard.rs:80-93` 仅 Qoder CN 配额每 900s；`src/catalog.rs:206-217` 目录每 900s | 无 native provider 配额刷新、签到窗口、token 保活、WorkBuddy 任务自动完成 | **P0** |
| B02 | 签到调度去重/在途/重试/历史清理 | 完全遗漏 | `scheduler.go:107-216`；store 清理 7 天签到历史（Go store） | 无 | 无签到能力/幂等/失败下轮重试/历史 | **P0** |
| B03 | 登录后自动额度刷新/签到 | 部分缺失 | `panel.go:617-772,774-897,918-976`（登录完成异步 quota+checkin） | `src/admin.rs:431-494` 仅完成授权入库；native 无 quota/checkin | 新账号需人工依赖不存在的手动动作 | P1 |
| B04 | Token 刷新与多账号并发串行化 | 部分缺失 | `pool.go:873-902` 单账号 `refreshMu` 串行；scheduler token keepalive | `src/adapters/providers/main.go` 内 provider RefreshToken 在 adapter 内；`src/providers.rs:95-127` 进程内 CAS 更新 secret；无账号级 mutex/timer | 并发请求可能同时触发 refresh；WorkBuddy 防重放类上游可能拒绝；无定时保活 | P1 |
| B05 | 账号池选号/最少负载/轮询/软冷却 | 部分缺失 | `pool.go:22-27,301-400,522-575`；账号/模型粒度软冷却、全冷却仍尝试、`NeedsRelogin` | `src/proxy.rs:28-66` 按 priority/route/busy 比例轮转；SQL `src/proxy.rs:1190-1200` 硬过滤 `enabled`/`quota`/`cooldown` | Rust 无 session 黏性、无每账号实时 inflight 计数（busy 仅账号 id）、无模型级冷却、硬过滤导致全冷却时直接 503；`busy` map 在 Drop 只减不删键（长时间低基数但未 GC） | **P0** |
| B06 | 跨渠道失败转移/risk-gate 整链重试 | 已迁移（部分） | `gateway.go:364-552`；`media.go:461-496` | `src/proxy.rs:1246-1292`；`src/providers.rs:177-201`；`src/proxy.rs:506-651` | 风险闸门 3s pass 重试、账号轮换已实现；但无 Go channel 多目标/白名单/策略，且 qodercn/native 分支硬编码 60s 冷却忽略 Retry-After（`src/proxy.rs:536,558`） | P1 |
| B07 | 上游冷却规则/Retry-After | 部分缺失 | `pool.go:22-27,540-575`；provider error 分类 | `src/proxy.rs:351-403,536,558,590-593` | generic 分支解析 Retry-After；qodercn/native 分支固定 60s；认证失败是否禁用/恢复语义不如 Go 细化；无 30m auth cooldown/needs_relogin 持久化 | P1 |
| B08 | 请求日志保留清理（90 天/6h） | 完全遗漏 | `cmd/chinacpa/main.go:138-158`；`reqlog.go` DeleteBefore | 无（`migrations/001.sql` 无清理任务/保留策略） | `requests`/`audit`/`inspections` 无限增长，长期磁盘/索引风险 | **P0**（资源泄漏） |
| B09 | Qwen 今日计数恢复/豆包计数持久化 | 完全遗漏 | `main.go:102-136`；`provider/qwen`、`provider/doubao` counters | `src/adapters/providers/main.go` qwen/doubao 构造限流为 `New(0)`，无持久化/恢复 | 本地每日配额限制失效或重启归零；可能放大上游风险/超限 | **P0** |
| B10 | 发布模型渠道统计 flusher | 完全遗漏 | `main.go:81-100`；`pubmodel.go:173-185` 10s flush | 无 | 渠道使用统计丢失 | P1 |
| B11 | 管理面板 SSE 广播（usage/quota/accounts） | 完全遗漏 | `main.go:168-174`；`panel.go:186-242` | 无 | 实时面板刷新依赖轮询，且无 usage 事件源 | P1 |
| B12 | 供应商并发上限 | 部分缺失 | provider 各自 semaphore/limit（qwen daily、doubao image/video、qoder CLI）；`adapters/providers` 无统一 worker 池 | `src/providers.rs:26` 全局 12 worker slot；`src/qodercn.rs:19-31` CLI_LIMIT=4；`src/runtime.rs:25-56` 网关并发 512/64 | Rust 全局 worker 上限更严格、环境隔离；但缺 Go provider 内部配额/限流器（qwen/doubao） | P1 |
| B13 | 缓存/临时状态 GC | 部分缺失 | `pool.go:336-343` sticky >256 清理/24h TTL；`pool.go:562-570` cooldown >128 清理 | `src/proxy.rs:12-26` busy 只增键；`src/admin.rs` pending 5m TTL；`src/catalog.rs:152-193` lease 1min；dashboard `INSPECT` 串行 | Rust pending/目录有 TTL；busy map 无 prune；无 sticky/cooldown 内存表（改 DB 过滤，无 GC 问题）；login 并发只允许单 pending/owner | P2 |
| B14 | Qoder CN CLI 进程/登录并发 | 已迁移（实现不同） | Go Qoder 直接 HTTP，无 CLI 进程 | `src/qodercn.rs:19-31,169-269` temp HOME/env_clear/4MB/32KB stderr/kill_on_drop；`src/qodercn/login.rs` 2 login slots | CLI 隔离和取消策略较完善；但 CLI 能力限制导致工具/图片/会话不齐（见 T 表） | P1 |
| B15 | 启动时 pending request 修复 | 已迁移（Rust 新增） | Go 无对应 | `src/main.rs:237-239` status=0→598 | Rust 进程崩溃后遗留请求有标记 | — |
| B16 | 单实例互斥与优雅停机 | 反向差异 | Go 无 advisory lock/graceful deadline | `src/runtime.rs:95-130,131-163` advisory lock、guard ping、60s shutdown | Rust 更完善；可视为新需求，不是缺口 | — |
| B17 | 请求级 admission/排空 | 反向差异 | Go 无 | `src/runtime.rs:48-56`, `src/proxy.rs:1158-1173`；`/admin/drain` | Rust 新增 | — |
| B18 | 模型目录后台刷新 | 部分缺失 | Go 面板按需/缓存刷新；provider Models | `src/catalog.rs:152-217` 每 900s、失败 6h/成功 24h、lease 1min | Rust 自动目录有；但缺 Go 模型字段、视频模型和 doubao fallback，且刷新会覆盖为空保护有 | P1 |

---

## 4. 配置项与环境变量

| ID | 功能点 | 状态 | Go 证据（文件:行） | Rust 目标/证据 | 差异与影响 | 优先级 |
|---|---|---|---|---|---|---|
| C01 | `-config config.json` 加载/示例生成/启动缺省 | 完全遗漏 | `cmd/chinacpa/main.go:32-44`；`config.go:108-124,206+` | 无 CLI 参数解析；`src/main.rs:131-180` 从 `.local/*` 读取 | Rust 无 config.json 兼容/自动示例；部署配置方式完全不同 | P1 |
| C02 | `listen`/监听地址 | 部分缺失 | `config.go:15,85-89` 默认 `:8313`；`main.go:179-186` | `src/main.rs:94-103` `MH_HOST` 默认 `127.0.0.1:3416`；`MH_TEST` 3418 | 仅地址配置方式不同；Rust 与前端本地绑定策略一致；不要求逐字段兼容但需文档化 | P2 |
| C03 | API Key/面板密码配置与缺省 | 部分缺失 | `config.go:16-19,86-89,154-166` 默认 sk-chinacpa.../123456；面板设置热更 + Save | `src/main.rs:136-140` `.local/admin` 64hex；`admin.rs:12-45` 内存 session；无 config 回写 | 无 Go 开放网关模式/单固定 key/面板改密持久化；Rust 更安全但运维接口不齐 | P1 |
| C04 | Schedule 配置（签到小时/开关/任务/额度刷新/token 刷新） | 完全遗漏 | `config.go:41-53,90-96,167-172` | 无配置结构；`src/dashboard.rs:80-93` Qoder 900s 硬编码；catalog 900s 硬编码 | 无法配置签到窗口、刷新间隔、任务开关；所有 native 定时能力缺失 | **P0** |
| C05 | Qwen/Doubao 配额配置 | 完全遗漏 | `config.go:55-67,97-98,173-181`（qwen 2000/天；doubao image 50/video 10） | `src/adapters/providers/main.go:27-44` `qwen.New(0)`、`doubao.New(0,0)`；无配置 | 本地免费额度/每日限量保护完全失效 | **P0** |
| C06 | ModelAliases 配置 | 完全遗漏 | `config.go:29-31`；`main.go:73`；`pool.go:701-704` | 无；只有 routes alias | 客户端固定模型名无法映射到实际 provider 模型 | **P0** |
| C07 | Pricing 配置（file/usd_cny） | 完全遗漏 | `config.go:33,69-75,99-102,190-204`；`main.go:76-100` | 无；`src/qodercn.rs` 仅内置 credits/usd 估算 | 无价格表/汇率/CNY/PerCall/Cache 计价 | **P0** |
| C08 | `request_log_days` | 完全遗漏 | `config.go:35-36,103,185-187`；`main.go:143-157` | 无 | 请求日志保留策略缺失（见 B08） | P1 |
| C09 | Server read/write timeout | 完全遗漏 | `config.go:77-81,104`；`main.go:182-183` | `src/main.rs:252-257` 固定 client 超时；`src/proxy.rs` 固定各阶段超时 | 无法按部署配置 0=无限制或自定义 timeout | P2 |
| C10 | 供应商环境变量透传/调试 | 部分缺失 | `provider/qoder/qauth/qauth.go:202` `QODER_SIGNATURE_SECRET`；`provider/doubao/cdp_login.go:197,327` `CHINACPA_DOUBAO_CLIENT`/`CHINACPA_BROWSER`；`provider/trae/trae.go:1274` `TRAE_DEBUG`；qwenwork 测试 `CHINACPA_QW_DUMP` | `src/providers.rs:50-54` `env_clear()` 仅保留 HOME/TMPDIR/current_dir；`src/qodercn.rs:169-269` 同样 env_clear 仅 PATH/CI/BROWSER 等 | `CHINACPA_BROWSER` 指定的浏览器/CDP 调试不可用；Qoder 签名覆盖/Trae debug/测试 dump 均无法通过环境注入；属于适配器能力差异 | P1 |
| C11 | 数据库连接/运行 profile | 反向/架构差异 | Go 本地文件 `DataDir`/bbolt | `src/main.rs:154-180` DB 固定 `127.0.0.1:15486`、角色/repo 名按 profile；`src/runtime.rs:19-36` `MH_PROFILE` | Rust 生产安全校验更严，但无法配置 DB host/port/role/库名；部署灵活性下降 | P1 |
| C12 | 测试模式开关 | 已迁移 | Go 测试使用 httptest/临时 data | `src/main.rs:91-103,167-218` `MH_TEST=1` 固定端口/上游/fixture | 仅测试行为，不影响生产 | — |

---

## 5. 外部依赖交互（DB/事务、HTTP/RPC、超时、Redis）

| ID | 功能点 | 状态 | Go 证据（文件:行） | Rust 目标/证据 | 差异与影响 | 优先级 |
|---|---|---|---|---|---|---|
| D01 | 持久化存储与迁移 | 已迁移（架构替换） | `internal/store` 文件/凭证；`internal/reqlog` bbolt/JSONL；`internal/usage` JSONL | `migrations/001.sql` PostgreSQL 全量表；`src/main.rs:229-235` 本地自动建表；生产由外部迁移 | Rust 事务一致性更好；但缺 Go 的账号/签到/配额/usage/渠道统计等价表结构 | P1 |
| D02 | DB 事务边界/并发写 | 已迁移（Rust 更强） | Go 内存池+文件定时/回调写；锁粒度内存 | `src/admin.rs:236-395` config 写锁 + tx；`src/catalog.rs:152-193` lease 避免长事务；`src/runtime.rs` advisory lock | Rust 原子性/并发可靠性更好；注意 `busy` 内存状态非跨实例 | — |
| D03 | Redis/TTL | 已迁移（两边均无） | 无 Redis | 无 Redis | 无差异 | — |
| D04 | 第三方 HTTP 超时/连接参数 | 部分缺失 | provider 各自 http.Client timeout；gateway 首帧/流式；media 90s/600s/5s poll | `src/main.rs:252-257` connect 5s/total 300s；`src/proxy.rs:258-348` chunk 60s；`src/providers.rs:143-176,203-266`；`src/qodercn.rs:274-299` | 关键 provider 自身上游超时可能不同；Go 可配置 server timeout 无对应；图片 600s 与 Go 有些 provider 超时需逐项验证 | P2 |
| D05 | 上游模型目录请求 | 部分缺失 | provider Models 缓存；panel `/api/models?refresh=1` | `src/catalog.rs:26-46` generic GET `/models` 10s/4MB；`src/qodercn.rs:274-299` SDK catalog 优先/CLI list 20s；native via adapter | 泛化上游支持更广；但缺 Go 的 provider 特有模型元数据与 force refresh 语义 | P1 |
| D06 | Qoder CN 调用官方 CLI/身份接口 | 部分缺失（实现替换） | Go Qoder 直接 HTTP provider（`internal/provider/qoder/qoder.go:296-1120` 含 tools/thinking/session_id）；Go Qoder qauth 签名 | `src/qodercn.rs:33-634` 调 `qoderclicn`；`src/qodercn/identity.rs` SDK daemon catalog/account/usage；`src/qodercn/login.rs` OAuth device PKCE | 架构已按之前确认切换为 CLI；但 CLI 路径限制 text-only/no tools/no images/no session persistence，且不再能通过 env 注入签名；详见 S 表 | P1 |
| D07 | native provider 适配器子进程 IPC | 部分缺失 | Go 进程内 provider 全方法；`internal/provider/provider.go:105-132` | `src/providers.rs:19-128` worker per op，frame 协议，`src/adapters/providers/main.go:71-134` 仅 login/import/models/chat/image | quota/checkin/tasks/video/QR/import 多 provider 缺失；token refresh 只依赖 adapter chat/models 内刷新帧 | **P0** |
| D08 | 上游请求头/协议透传 | 部分缺失 | provider 特定头（WorkBuddy X-Conversation-ID/prompt_cache_key、Trae/Doubao/Qoder 协议、Qwen session_id） | `src/providers.rs` 仅透传 `account/body` 给 adapter；adapter 直接复用 Go provider 代码（说明大多 provider 内部逻辑已带） | 适配器 provider 代码基本照搬，但 gateway 无 sessionKey，导致 `WorkBuddy` 会话头/`QwenWork session_id`/`Doubao` 会话语义退化为无会话；adapter Request 结构无 session key 字段（`adapters/providers/main.go:47-65`） | **P0** |
| D09 | 上游错误识别/风控 | 部分缺失 | `internal/provider/provider.go:69-90` 错误类型；`gateway.go` risk gate 11128/illegal api invocation | `src/providers.rs:177-201`; `src/proxy.rs:506-651` | 核心 risk gate 已迁移；native/qoder 分支 Retry-After、错误 status 分类与 Go 不完全一致；generic 分支保持 400/422/429/503/504 其余 502 | P1 |
| D10 | 访问凭证存储安全 | 已迁移（Rust 更强） | Go 明文 data/accounts JSON、config.json | `src/secret.rs` AES-GCM Vault；secret bytea；启动校验；env_clear | 无缺口；仅需迁移账号时注意字段映射 | — |

---

## 6. TODO / 占位符 / Mock / 注释逻辑扫描

| ID | 扫描项 | 状态 | Go 证据 | Rust 证据 | 结论 | 优先级 |
|---|---|---|---|---|---|---|
| Q01 | 生产代码 `todo!`/`unimplemented!`/空实现 | 已迁移（Rust 无） | 未发现生产 TODO mock（provider 的 placeholder 为协议/占位图） | `grep` 无 `todo!`/`unimplemented!`；`src/bin/fixture.rs` 为 fixture 二进制 | Rust 生产无 TODO/unimplemented | — |
| Q02 | 测试/夹具 Mock | 已迁移（仅测试） | Go httptest/测试 provider | `src/bin/fixture.rs:25,74-77,97`；`src/providers.rs:44` MH_TEST mock-providers；`src/qodercn.rs:185` tests/qoder-fixture.cjs；`src/admin.rs:61` fixture flag | 仅测试/测试模式入口，不进入生产路由 | — |
| Q03 | 占位符/空壳业务分支 | 部分缺失（非 TODO） | Go `doubao/qrlogin.go:621-637` 透明 1x1 占位图、qoder qauth panic；均有意/边界 | `src/translate/responses.rs:496-533,1616` shell_call_placeholder（协议正常占位）；`src/qodercn.rs:372` 说明 CLI 零 token 占位 | 未发现未完成业务空壳；翻译器中有死代码/被禁用分支（`src/translate/claude.rs:199` `&& false`，`apply_patch.rs` 可能未用 `wrap_input`） | P2 |
| Q04 | 注释掉的逻辑/隐藏降级 | 部分缺失 | Go 部分 translator/utils 有占位注释但为算法 | Rust `claude.rs:199` signature 判定恒 false；`claude.rs:352` `redacted_thinking => {}` | 翻译器签名保留/redacted_thinking 分支近似禁用；需确认是否符合当前 preserveThinking 路径（Go gateway 使用 preserve=true，签名包多不可达） | P2 |
| Q05 | Go 供应商代码照搬完整性 | 已迁移（大量复用） | `internal/provider/**` 约 31 文件 | `src/adapters/providers/internal/provider/**` 与 Go 基本同源（仅 import/ID shim） | 供应商协议实现高度复用；缺口在 IPC 暴露操作与 gateway/调度调用链，而非 provider 算法本身 | — |

---

## 7. 补充业务能力清单（供应商/视频/翻译器/控制台）

### 7.1 供应商能力对照

| ID | 能力 | 状态 | Go 证据 | Rust 目标/证据 | 差异/影响 | 优先级 |
|---|---|---|---|---|---|---|
| S01 | 供应商注册：workbuddy(cn/global)、qwen、trae、trae-legacy、qoder-intl、qwenwork、doubao | 已迁移（适配器） | `cmd/chinacpa/main.go:51-63`；`internal/provider/...` | `src/providers.rs:9-18` 8 个 cpa:// base；`src/adapters/providers/main.go:27-44` | 全部适配器存在，协议代码基本同源 | — |
| S02 | 登录/导入凭证（全部供应商） | 部分缺失 | `provider.go:105-132` 每 provider ImportCredential/StartLogin/PollLogin；panel 登录/导入 | `src/providers.rs:129-167`；`adapters/providers/main.go:71-134`；`src/qodercn/login.rs` | native adapter 仅 qwen/qoder-intl 支持 `import`；workbuddy/trae/qwenwork/doubao 导入不可达；login 流程 provider 特有能力不齐 | **P0** |
| S03 | 凭证刷新/临时刷新 | 部分缺失 | 每 provider RefreshToken；pool EnsureFreshToken 30m auth cooldown | `adapters/providers` 内 provider `RefreshToken` 在 adapter chat/models 路径可能触发；`src/providers.rs:95-127` refresh frame secret CAS；无统一 refresh 接口/定时器 | 无显式刷新 action/保活；并发刷新无串行化；`NeedsRelogin` 等价字段缺 | P1 |
| S04 | 配额查询（WorkBuddy/Qwen/Trae/Qoder/ QwenWork/Doubao） | 完全遗漏（除 Qoder CN） | `provider/.../Quota`（各 provider 文件：workbuddy:587, trae:935, qwen:215, qoder:592, qwenwork:536, doubao:974） | `src/dashboard.rs:22-68` 仅 qodercn::usage；`src/adapters/providers/main.go` 无 quota op | 面板无法查看/刷新 native 账号配额，账号健康度与耗尽状态无法更新 | **P0** |
| S05 | 每日签到 | 完全遗漏 | 各 provider Checkin：`workbuddy.go:689, qwen.go:273, trae/checkin.go:106, qoder.go:648, qwenwork.go:596, doubao/checkin.go:64` | 无 op/无 scheduler/无 UI/无存储 | 免费积分/额度获取能力全失 | **P0** |
| S06 | WorkBuddy 任务中心 RunTasks | 完全遗漏 | `workbuddy.go:756`；scheduler `scheduler.go:199-209` | 无 | 自动接受任务/领奖缺失 | P1 |
| S07 | Qwen 每日请求计数/上限 2000 | 完全遗漏 | `config.go:55-58`；`main.go:102-107`；`qwen/qwen.go` counters | `adapters/providers/main.go` `qwen.New(0)`；`src/gateway` 无 SetQwenCounter | 计数未持久化/未限制/重启归零 | **P0** |
| S08 | Doubao 图片/视频每日计数 + 跨重启持久化 | 完全遗漏 | `config.go:61-67`；`main.go:109-136`；`doubao/mediagen.go:38-174` | `adapters/providers/main.go` `doubao.New(0,0)`；`src/proxy.rs` image 无 counts；无 video | 本地计数/上限/持久化缺失；视频全缺 | **P0** |
| S09 | Doubao CDP/浏览器登录与二维码 | 部分缺失 | `provider/doubao/qrlogin.go`、`cdp_login.go`、panel QR routes | `adapters/providers/main.go` 有 login 本地回调/QR 端点；`src/admin.rs` 无 QR 页面/图片/状态 route；`CHINACPA_BROWSER`/`CHINACPA_DOUBAO_CLIENT` env 被清除 | 登录链路部分可用但无二维码 UI/浏览器配置注入 | P1 |
| S10 | 图片生成（多 provider） | 部分缺失 | `media.go:57-121,192-244`；`doubao/mediagen.go:38` | `src/proxy.rs:1374-1894` | Rust 图片路径支持通用远程 base 与 doubao native，但无 counts/limits、无全部 Go ImageGenerator 语义与错误分支 | P1 |
| S11 | 视频生成/查询 | 完全遗漏 | `media.go:266-603`；`doubao/mediagen.go:132-174` | 无 | 全部缺失 | **P0** |
| S12 | 视频模型类型识别/端点错配 | 完全遗漏 | `media.go:83,410,461-520` | 无 video route/type | 无法区分/拒绝错误端点 | **P0** |
| S13 | 模型元数据（kind/max_tokens/supports_*） | 部分缺失 | `model/types.go:89-101`；各 provider Models | `src/catalog.rs:90-128`；`adapters/providers/main.go` models 输出 | 字段丢失；无法做 kind 校验/能力展示 | **P0** |
| S14 | Qoder CN（CLI 路径）工具调用/思考/多模态/会话持久化 | 部分缺失（架构替换后的能力缺口） | `internal/provider/qoder/qoder.go:296-1120`：OAuth、Quota/Checkin、tools、enable_thinking、session_id、stream、模型目录 | `src/qodercn.rs:322-634`：`-p` text-only，拒绝图片/tools/非标准 role，`--tools ""`，`--no-session-persistence`，流式包装 SSE；`src/qodercn/login.rs` | 之前已选择 CLI 方案；但该路径不支持 Go Qoder 的工具调用/多模态/会话续接；若业务依赖 Claude Code/Codex 工具流，仅 Qoder CN 渠道会受限 | P1（若 Qoder CN 承载工具流量则 P0） |
| S15 | Qoder CN PAT/OAuth 登录、设备授权、配额巡检 | 已迁移（CLI/OAuth 实现） | `provider/qoder/qoder.go:296-648`；panel qoder actions | `src/qodercn.rs:33-89,91-167`；`src/qodercn/identity.rs`；`src/qodercn/login.rs`；`src/dashboard.rs:22-110` | 登录、PAT、配额解析/巡检已具备；缺 Go checkin/多渠道 cron 语义见 S05 | — |
| S16 | 翻译器（Responses/Claude/OpenAI、流式/非流式、apply_patch） | 部分缺失（主体已迁移） | `internal/translator/openai/{claude,responses}`；`internal/util/translator.go`；`internal/signature`；`internal/thinking`；`internal/util/gemini_schema.go` | `src/translate.rs`、`src/translate/{claude,responses,util,apply_patch}.rs` | 主体/apply_patch 与流式/非流式路由已有并通过既往测试；边缘差异：signature 判定 `&& false`（`claude.rs:199`）、redacted_thinking 空处理（`claude.rs:352`）、reasoning effort 简化探测（`responses.rs:891-906`）、Go 的 thinking/signature 兼容层与更多 schema 清理/兼容分支未 1:1 迁移（Go Claude 请求 `openai_claude_request.go:74-120,199-218,508+`；Rust `claude.rs:199,352`） | P2（若需要 Claude/Codex 复杂工具/思考缓存兼容则 P1） |
| S17 | 翻译器流式聚合/上游错误检测 | 已迁移（Rust 更严格） | `gateway.go:135-202,650-866` | `src/proxy.rs:653-1138` | 聚合 SSE/16MB/首帧/流中错误/499 记录 | — |
| S18 | Gemini schema/translator | 未迁移（Go 仅工具函数/可能未接线） | `internal/util/gemini_schema.go`、`internal/translator/common/gemini.go`、`internal/translator/openai/...` | 无 Gemini 路由/模块 | 需确认是否业务使用；当前 gateway 无 Gemini 端点，属于潜在技术债而非当前阻断 | P2 |

### 7.2 控制台/面板能力对照

| ID | 能力 | 状态 | Go 证据 | Rust 目标/证据 | 影响 | 优先级 |
|---|---|---|---|---|---|---|
| P01 | 登录认证/会话 | 部分缺失 | `panel.go:151-184,131` | `admin.rs:12-56,295` | 见 A14 | P1 |
| P02 | 概览/用量/请求/live/SSE | 部分缺失/缺失 | `panel.go:400-457,1096-1171,1253-1307,186-242` | `admin.rs:63-127`（有限 data）、`dashboard.rs:112-151`（overview/trend） | 缺历史、成本、请求过滤/统计、live、SSE | P1/P0 |
| P03 | 账号管理/导入/登录/动作/批量 | 部分缺失/缺失 | `panel.go:458-575,617-1092` | `admin.rs:218-494` | 缺 delete/checkin/quota/refresh_token/resume/checkin_all/refresh_all_quotas/QR/callback/mode/多 provider import | **P0** |
| P04 | 模型聚合/发布/设置 | 部分缺失 | `panel.go:579-615,1183-1249` | `admin.rs:496-551,314-325,555-619`, `catalog.rs` | 缺聚合模型、更新发布/价格/渠道统计、热改单密钥/settings | P1 |
| P05 | 静态 SPA/前端 | 已迁移（架构替换） | `panel/static` 内嵌 | `main.rs:302` `ServeDir("web/dist")`；`web/dist` 构建产物 | 由单独前端提供；无内嵌 SPA 兼容需求 | — |

---

## 8. 反向差异（Rust 新增/有意改变，非遗漏）

| ID | Rust 新增/差异 | 证据 | 说明 |
|---|---|---|---|
| R01 | 应用级密钥 + alias 作用域 + digest 存储 | `src/proxy.rs:69-127`；`src/admin.rs:326-340,555-619`；`migrations/001.sql` apps | 替代 Go 单 API Key；更安全但破坏 Go 的单 key/开放模式兼容 |
| R02 | AES-GCM Vault 加密凭据 | `src/secret.rs:1-53`；`src/main.rs:136-140`；`runtime.rs:123-129` | Go 明文账号/配置文件；Rust 启动校验解密 |
| R03 | PostgreSQL 存储 + 迁移/视图 | `migrations/001.sql`；`src/main.rs:154-180,229-235` | 替代 Go data 文件/bbolt/JSONL；有 `metered_requests` 视图、audit、inspections |
| R04 | 单实例 advisory lock / 优雅停机 / admission / drain | `src/runtime.rs:48-163`；`src/main.rs:269` | Go 无；增强并发安全与运维 |
| R05 | 健康检查 `/livez`/`/readyz`/`/healthz` | `src/main.rs:298-300`；`runtime.rs:58-81`；`admin.rs:59-61` | Rust 新增 |
| R06 | `/v1/models/{model}` 单模型查询 | `src/main.rs:287`；`src/proxy.rs:101-127` | Rust 新增 alias scope 校验 |
| R07 | 安全响应头 / Host-Origin 本地防护 / CSP | `src/main.rs:104-124` | Rust 新增；Go 无 |
| R08 | 请求 ID、流中错误状态 499、SSE 中断识别 | `src/proxy.rs:128-131,145-211,276-348,851-1138` | Go 日志有 first/error，但 Rust 更强资源回收与状态落账 |
| R09 | 通用远程图片 base 支持、原生豆包图片适配器 | `src/proxy.rs:1374-1894`；`src/providers.rs:245-266` | 架构扩展；仍需补 counts/limits |
| R10 | Qoder CN CLI 子进程隔离、OAuth snapshot、配额巡检/目录刷新 | `src/qodercn.rs`、`src/qodercn/{identity,login}.rs`、`src/dashboard.rs` | 已确认的架构选择；能力缺口见 S03/S04/S05/S14 |
| R11 | 管理 API 重新设计（catalog/trend/dashboard/gateway/authorize/qodercn/drain） | `src/main.rs:264-284` | 新控制面；前端需按新 API 适配 |
| R12 | 面板认证二进制 `.local/admin` + runtime 密码 + 生产角色权限校验 | `src/main.rs:136-180`；`runtime.rs:109-122` | 更严格的部署安全模型 |
| R13 | 请求日志写入 499/598、总请求上限 admission | `src/proxy.rs:145-211`；`main.rs:237-239`；`runtime.rs:48-56` | 新可靠性语义 |

---

## 9. 缺失清单（按修复优先级汇总）

### P0：核心业务阻断（先修）
1. **视频生成全链路缺失**：4 个视频路由、视频任务存储、90s 创建、5s×20min 轮询、结果视图、豆包视频适配器调用与计费/失败处理（Go `media.go:38-43,266-603`；`doubao/mediagen.go:132-174`）。
2. **路由解析能力缺口**：仅查 `routes` 表；缺 `provider:model`、裸模型唯一匹配、`model_aliases`、发布模型多渠道 `priority/round_robin`、账号白名单、模型 `Type` 端点校验（Go `pool.go:736-871`；Rust `proxy.rs:1190-1211`）。
3. **会话键/账号亲和/实时负载**：缺 `sessionKeyOfRequest`、24h sticky、每账号 inflight/live；Rust busy 仅按账号 id 且硬过滤冷却（Go `gateway.go:213-258`、`pool.go:301-400`；Rust `proxy.rs:28-66`）。
4. **供应商业务能力只暴露子集**：适配器 IPC 只有 login/import/models/chat/image；缺 native 配额查询、签到、WorkBuddy 任务、统一 token 刷新/保活；Qwen 每日 2000/豆包图片 50 视频 10/计数持久化全部失效（`adapters/providers/main.go:71-134`、`providers.rs`、`qwen.New(0)`/`doubao.New(0,0)`、`main.go:102-136`）。
5. **模型元数据丢失**：目录归一化丢弃 `kind/max_tokens/supports_tools/supports_images/credits` 等（`catalog.rs:90-128`、`model/types.go:89-101`）。
6. **管理面核心运维接口缺失**：账号删除、手动 checkin/quota/refresh_token/resume、全账号 checkin_all/refresh_all_quotas、多 provider 导入、SSE `/api/stream/events`、历史用量/成本 `/api/usage`（`panel.go:458-575,1059-1171,186-242`）。
7. **数据模型/存储缺口**：`CheckinResult`、`QuotaInfo`（native）、渠道统计/发布价格模型、用量/Pricing/CNY、请求日志统计字段（`model/types.go`、`usage.go`、`pubmodel.go`、`reqlog.go`）。
8. **配置/调度模型缺失**：`config.json` 全部字段、`Schedule` 定时任务（签到窗口/任务/额度刷新/token 保活）、`Pricing`、`ModelAliases`（`config.go:12-105`；`scheduler.go:53-96`）。
9. **请求/审计/巡检表无保留清理**：`requests`/`audit`/`inspections` 无限增长 vs Go 90天/6h 清理（`main.go:138-158`）——资源泄漏风险。

### P1：并发/资源/协议重要差异
1. native provider 配额巡检/签到/token 保活/WorkBuddy RunTasks 后台调度缺失或仅 Qoder CN 有（`dashboard.rs` 仅 qodercn；`scheduler.go`）。
2. 错误冷却/退避规则不齐：qoder/native 分支硬编码 60s 忽略 Retry-After（`proxy.rs:536,558`）；无模型级/软冷却、无 `NeedsRelogin`/30m auth cooldown、无账号级 refresh 串行化（`pool.go:22-27,540-575,873-902`）。
3. 管理面：账号删除、面板动作、批量操作、登录 callback/mode/QR、模型聚合/force refresh、发布模型更新/价格/渠道统计、运行设置、单 key/开放鉴权（A14-A25）。
4. 请求日志完整链路（attempts/reported_model/finish/client）、Stats/live、用量历史/CNY、请求分页过滤（`reqlog.go`、`panel.go:1096-1171,1253-1307`）。
5. 请求/响应契约边界：HTTP 405 JSON、错误 envelope/状态映射、body 大小（API 4MB vs Go 16MB/8MB）、超时配置、`X-Accel-Buffering` 等 headers、panic recovery（A08-A13,A27-A30）。
6. 供应商环境变量透传（`QODER_SIGNATURE_SECRET`、`CHINACPA_DOUBAO_CLIENT`、`CHINACPA_BROWSER`、`TRAE_DEBUG`）与 DB 配置化（C10-C11）。
7. Qoder CN CLI 能力限制：text-only、no tools、no images、no session persistence；若业务依赖工具调用需评估（S14）。
8. `busy` map 未 prune（B13）；管理面 session 内存态 8h/32 限制（A14）；登录 pending 单条/5m vs Go ticket 30m 多流程（A21）。

### P2：边缘接口/配置/翻译器细节
1. 翻译器边缘：signature 恒 false、redacted_thinking 丢弃、reasoning effort 探测简化、Go thinking/signature/schema 兼容分支未 1:1（S16、Q04）。
2. `config.json` 兼容/示例、`listen`/server timeouts、测试辅助差异（C01-C09 中非阻断部分）。
3. 错误状态集合收敛差异（非 4xx/5xx 映射）、Anthropic/OpenAI error 字段细节。
4. 死代码/未使用分支：`claude.rs:199`、`apply_patch.rs` 未用代码；Gemini util 未使用（如业务需要再补）。
5. 上游 URL/路径/headers 的逐供应商超时与错误提示文案对齐（需结合具体 provider 测试）。

### 建议实施顺序（供确认后 Step 2）
1. **第一批（P0 数据/接口基座）**：迁移模型元数据字段 + 路由解析能力 + 配置/调度/保留清理 + 请求日志保留与成本字段；补 SQL 迁移与单测。
2. **第二批（P0 供应商/媒体）**：适配器 IPC 扩展 quota/checkin/tasks/refresh/counters/import/session_key；豆包 counts/limits；视频端点+任务轮询+豆包 video 适配器；Qwen/Doubao 计数持久化。
3. **第三批（P0/P1 控制面）**：admin actions/删除/批量/导入、SSE/live/requests/usage、发布模型更新/价格/渠道统计、登录流程扩展。
4. **第四批（P1/P2 并发与契约）**：sticky/inflight/软冷却/refresh 串行/Retry-After、405/envelope/body limit/panic recovery、翻译器边缘与 Qoder 能力确认。
5. 每项补正常/异常/并发分支 Rust 测试，运行 `cargo test` 与 `cargo clippy`。

---

## 10. 审计限制与未验证项

- 本次为**静态审计 + 已有测试覆盖复核**，未对真实上游 provider 发起网络调用；未修改业务代码。
- 翻译器差异引用基于当前代码结构；Go `preserveThinking=true` 路径下部分 signature 兼容分支本身不可达，需在 Step 2 前与业务确认是否要求 1:1。
- Qoder CN `qoderclicn.js` 为外部 npm 包，未审计其内部协议；仅确认 Rust CLI 参数层的能力限制。
- `cargo fmt`/`cargo clippy` 组件在当前工具链未安装（此前尝试 `rustup component add` 超时），Step 2 验证时需先安装组件或在最终说明中标注 `clippy` 未执行。
- Go 的 `adapters/providers/main.go` 与 Rust 适配器目录并非完全同源？已确认 Rust 适配器 provider 实现基本复用 Go provider 代码；但 `internal/registry`、`internal/thinking`、`internal/signature`、`internal/util/gemini_schema.go` 等翻译器辅助包需在 Step 2 按测试用例逐项核对。
- 本报告中 Go 行号可能随文件版本略有偏移，但均为当前工作区快照实测行号；修复时以实际代码锚点为准。

---

## 11. Step 2 实施与验证结果

### 已补齐并通过验证
- **P0 媒体与路由**：视频 4 组路由 + `video_tasks` 状态机/轮询、图片端点与豆包 native 适配器、发布模型路由解析（`provider:model`/别名/多渠道 priority/round_robin/账号白名单/类型校验）、会话键与 sticky、inflight/live 统计纳入 `src/proxy.rs`、`src/routing.rs`、`src/media.rs`、`src/session.rs`。
- **P0 管理面与数据**：`migrations/002.sql`、`src/api.rs`、`src/config.rs`、`src/scheduler.rs` 补齐面板账号动作/删除/批量签到与额度刷新、多供应商导入、SSE、usage/requests/live、发布模型更新/定价/渠道统计、设置热更新、SSE 广播、后台签到/额度/token 保活与保留清理（`requests`/`audit`/`inspections`/`checkins`/`model_cooldowns`）。
- **P0 适配器 IPC**：`adapters/providers/main.go` 扩展 quota/checkin/tasks/refresh/video/import/limits/counters/session key；同步修复豆包 quota 归一化。
- **P1 并发与容错**：native 预刷新按账号串行化（`App.refresh_locks` 账号级 tokio mutex + 锁内重读 DB 重检 + CAS 持久化），并发请求共享一次刷新；405/panic 恢复统一 JSON；`/api/auth` 路由从鉴权中间件剥离；账号删除在事务内清理引用表（含 `inspections` 外键置空）；修复 `today_usage` PostgreSQL `GROUP BY` 错误。
- **P2 清理**：移除 translator 恒 false 分支与未使用 dead code，cookie `Max-Age` 对齐 7 天，保留安全头与 `X-Accel-Buffering`。

### 验证记录（2026-12-22）
- `cargo test --offline`：42 passed，0 failed。
- `tests/panel.py`：通过（panel auth/overview/accounts/login/settings/publish/SSE/media/405、并发过期 token 刷新串行化）。
- `tests/workflow.py`：全部通过（发布/审计/趋势/隔离/failover/SSE 首帧错误/risk-gate/图片/translator）。
- `tests/qodercn.py`：通过（dashboard 趋势、额度同步、设备登录/轮换/并发）。
- `tests/providers.py`：通过（workbuddy/workbuddy-intl/qwen/trae/trae-legacy/qoder-intl/qwenwork/doubao 及图片）。
- `cargo fmt --check` / `cargo clippy --offline --all-targets`：当前工具链未安装 `rustfmt` / `clippy` 组件，未能执行（非代码失败）。

### 仍存在的已知边界差异
- Qoder CN CLI 路径受外部 `qoderclicn` 能力限制（text-only/no tools/no images/no session persistence，见 S14）。
- 未追求 `config.json` CLI 参数/C 表逐字段兼容（Rust 走 `.local` + 环境配置，见 C01/C09/C11）。
- 面板扫码/回调页等 UI 细节未完全 1:1（A21）；单文件内不同端点请求体大小上限与 Go 分端点数值仍非完全一致（A08）。
- native 适配器错误帧未携带 `Retry-After` 时仍沿用默认冷却（B07 个别分支）。
