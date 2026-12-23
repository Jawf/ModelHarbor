# ModelHarbor 模型港

ModelHarbor 是一个基于 Rust 的多供应商 LLM 代理网关：提供 OpenAI Chat Completions / Responses、Anthropic Messages 兼容接口，内置账号池调度、模型目录与发布、渠道优先级、批量发布、请求诊断和用量统计。管理台使用 React，数据存储使用 PostgreSQL。

当前版本为 **v0.2**，面向本机开发、单机内网灰度和小团队自用。网关本身不内置 TLS，推荐部署在反向代理（如 Magpie、Nginx）之后，由入口负责 TLS、访问控制和内容策略。

[管理台](http://127.0.0.1:3416/) · [隔离演示](http://127.0.0.1:3416/?demo) · [版本能力](docs/m1.md) · [单机灰度与回退](docs/canary.md) · [架构决策](docs/architecture.md) · [需求](docs/requirements.md) · [性能基线](docs/performance.md)

## 主要能力

- **统一接口**：`GET /v1/models`、`GET /v1/models/{model}`、`POST /v1/chat/completions`、`POST /v1/responses`、`POST /v1/messages`，支持 JSON 与 SSE；Responses / Messages 会转换为 Chat 上游请求。
- **多供应商账号池**：内置 8 个 Go 适配器（WorkBuddy、Qwen、Trae、Qoder 国际版、千问办公、豆包）与 Qoder CN 国内版 CLI 适配器；也支持任意获准的 OpenAI 兼容 API 地址。
- **调度与容错**：按路由优先级、账号最低负载率和同分轮换分配；单账号容量、冷却、429 限流、401/403 暂停、额度巡检与手动恢复。
- **目录与发布**：拉取账号模型目录并保存快照，支持查看倍率、批量选择发布、线路启停与删除，以及「各平台模型 · 计价倍率」视图。
- **用量与诊断**：请求明细、首段与总耗时、Token / 缓存 / 美元 / 积分计量、近 24 小时与 30 天趋势、渠道成功率、任务日志和脱敏错误诊断。
- **安全默认值**：上游密钥使用 AES-256-GCM 加密落库；应用密钥按别名授权；管理台使用随机密码与 8 小时会话；生产模式强制使用受限数据库角色并校验凭据可解密。

## 目录

- [快速开始](#快速开始)
- [运行配置](#运行配置)
- [使用流程](#使用流程)
- [接口说明](#接口说明)
- [内置服务商与 Qoder CN](#内置服务商与-qoder-cn)
- [目录、路由与批量发布](#目录路由与批量发布)
- [用量与 Token 统计口径](#用量与-token-统计口径)
- [部署流程](#部署流程)
- [测试与验证](#测试与验证)
- [目录结构](#目录结构)
- [许可协议](#许可协议)

## 快速开始

### 环境要求

- Rust 稳定版（edition 2024）与 Cargo
- Node.js 20.20.1 或兼容版本、npm
- Docker 与 Docker Compose（仅用于本地 PostgreSQL 16）
- Go 1.23+（仅在需要内置 Go 服务商适配器时构建 `mh-providers`）

### 本机启动

```sh
git clone https://github.com/Jawf/ModelHarbor.git
cd ModelHarbor

# 1. 初始化本机密钥与 PostgreSQL（只需首次执行）
scripts/init-local.sh

# 2. 构建管理台、网关和内置服务商适配器
(cd web && npm ci && npm run build)
cargo test --release --locked
cargo build --release --locked
(cd adapters/providers && go build -mod=readonly -o ../../target/release/mh-providers .)

# 3. 可选：使用 Qoder CN 时安装锁定版本的官方 CLI
scripts/install-qodercn.sh

# 4. 启动本机服务
scripts/run-local.sh
```

启动后：

- 管理台默认监听 `127.0.0.1:3416`，数据库仅映射到 `127.0.0.1:15486`。
- 管理密码保存在 `.local/admin`（首次启动随机生成）。
- 若需要从局域网访问开发实例，可在 `.local/host` 写入监听地址（例如 `172.18.33.91:3416`），或启动时设置 `MH_HOST=172.18.33.91:3416 scripts/run-local.sh`。开发模式没有 TLS，请只在可信网络中使用，并注意管理台和 `/v1` 接口会监听在该地址上。
- 设备重启后需先启动 Docker；`scripts/run-local.sh` 会启动网关进程。
- 本地模式启动时会自动执行幂等的 `migrations/001.sql`。数据卷与密钥文件不属于 Git，切勿在数据卷仍存在时删除或重新生成 `.local/encryption`。

管理台左下角可切换浅色 / 深色模式，偏好保存在当前浏览器；当前菜单也会保存在浏览器中，刷新后保持。

## 运行配置

### 环境变量

| 变量 | 说明 |
| --- | --- |
| `MH_PROFILE` | `local`（默认）或 `production`。`production` 开启单机灰度校验：必须使用受限数据库角色、显式配置 `.local/upstreams`，且默认网关密钥不可用。 |
| `MH_HOST` | 监听地址，默认 `127.0.0.1:3416`。`scripts/run-local.sh` 会优先读取 `.local/host`（如果存在）。网关会校验请求的 `Host`（以及带 `Origin` 时的 `Origin`）必须与监听地址一致。 |
| `MH_MAX_INFLIGHT` | 网关聊天请求在途上限，范围 `1..1024`；`run-local.sh` 与 `run-canary.sh` 默认 `512`，直接运行二进制时 local 默认 `64`、production 默认 `512`。已满时快速返回 503。 |
| `MH_TEST` | 仅供测试脚本使用，测试监听 `127.0.0.1:3418` 并使用独立测试库。不要在实际实例设置。 |

### 本机文件（`.local/`，均不提交 Git）

| 文件 | 用途 |
| --- | --- |
| `admin` | 管理台登录密码（64 位十六进制随机串） |
| `encryption` | 上游凭据、默认网关密钥的 AES-256-GCM 解密密钥；唯一副本，需与数据库备份分开加密保管 |
| `db.env` | 本地 Compose PostgreSQL 凭据 |
| `upstreams` | 已批准的上游 API 根地址白名单，每行一个；生产模式必须存在 |
| `runtime-password` | 生产受限数据库角色 `mh_runtime` 密码，由 `scripts/provision.sh --production` 生成 |
| `test-runtime-password` | 灰度验收角色 `mh_test_runtime` 密码，由 `scripts/provision.sh --test` 生成 |
| `host` | 可选，仅 `scripts/run-local.sh` 读取的默认监听地址 |
| `backups/` | `scripts/backup.sh` 生成的备份与恢复校验临时库操作 |

- 本机上游凭据加密保存；备份数据库时不包含 `.local/encryption`。切勿把管理密码、上游密钥或应用密钥发送到聊天、日志或提交到仓库。
- 上游白名单规则：`qodercn://cn` 和内置 `cpa://...` 地址无需加入也为本地可用；其他地址必须显式登记。生产模式仅加载 `.local/upstreams` 中的授权地址。只接受 HTTPS（本地开发额外允许 `127.0.0.1` HTTP），禁止指向网关自身。

## 使用流程

1. 打开管理台（默认 `http://127.0.0.1:3416/`），用 `.local/admin` 中的密码登录；会话有效 8 小时，重启进程后失效。
2. 进入「供应商」选择接入方式并登记实例名，再在「账号池」添加账号。已有实例可直接追加账号；每种内置接入方式对应一个实例。
3. 点击「拉取模型」读取目录快照，检查模型名称、上下文或倍率后，通过「模型发布」选择单个或批量发布线路。对外别名可跨供应商，但需自行确认授权与等价能力；优先级数字越小越先分配。
4. 在「接入指南」签发应用密钥并绑定一个已发布别名（生成后只显示一次）；生产模式只能使用这种单模型密钥。本机开发也可使用「默认网关密钥」调用所有当前及未来发布的模型，重置后旧值立即失效。
5. 通过网关调用模型并查看「请求明细 / 用量统计 / 网关总览」。快速测试会发起真实上游请求，可能产生费用。
6. 如使用反向代理，将 OpenAI Base URL 指向 `http://<网关地址>:3416/v1`，使用应用密钥和对应别名；代理需保留上游 `Host` 为网关监听地址，网关本身不提供 TLS。

## 接口说明

数据面使用应用密钥：

```http
Authorization: Bearer mh-...
```

Anthropic Messages 同时兼容：

```http
x-api-key: mh-...
```

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| `GET` | `/v1/models` | 列出当前密钥可见的已发布模型别名 |
| `GET` | `/v1/models/{model}` | 读取单个已发布模型信息 |
| `POST` | `/v1/chat/completions` | OpenAI Chat Completions，支持 JSON 与单行 `data:` SSE、工具调用 |
| `POST` | `/v1/responses` | OpenAI Responses API，支持 JSON 与 SSE；输入、工具调用及结果转换为 Chat Completions |
| `POST` | `/v1/messages` | Anthropic Messages API，支持 JSON 与 SSE；`system`、消息块、工具调用及结果转换为 Chat Completions |

- 健康检查：`GET /livez`（204，进程存活）、`GET /healthz`（检查数据库）、`GET /readyz`（至少存在一条可调度授权线路；排空时返回 503）。
- 管理接口位于 `/admin/*`，需要管理会话；`/admin/gateway` 在 production 模式下返回 403。
- Responses / Messages 当前基于 Chat 上游转换实现，不支持的输入类型会返回明确错误。Qoder CN 仅处理文本消息，忽略工具定义、采样参数等无法生效的生成字段，也不支持图片和多模态内容。
- 排队或并发已满、排空、无可用候选会返回 503；上游 401/403 会暂停账号等待轮换；429 按数字 `Retry-After` 冷却并返回 429。流开始后不会自动重放或拼接第二个上游。

## 内置服务商与 Qoder CN

供应商页默认展示 9 个入口：8 个内置 Go 适配器与 Qoder CN 国内版。账号池可按供应商和状态筛选。

### 内置 Go 服务商（8 个）

WorkBuddy 国内版（CodeBuddy）、WorkBuddy 国际版、Qwen 通义、Trae CN、Trae 旧版、Qoder 国际版、千问办公、豆包。

- 除 Qwen 通义与 Qoder 国际版令牌导入外，主要使用浏览器授权或扫码。请在运行网关的本机浏览器打开授权链接；Trae 和豆包使用临时回环端口接收回调，取消或超时后关闭。不要输入账号密码或整段 Cookie。
- 适配器源码已内化在 `adapters/providers`，由 Go 1.23+ 无第三方 Go 模块依赖构建，**不再需要克隆外部 ChinaCPA 源码**。运行时无需启动 ChinaCPA 服务。
- 每次操作启动一个独立短生命周期进程，最多同时 12 个，使用 stdin/stdout 管道交换数据，设置独立临时 HOME。支持登录、导入、模型目录与对话；暂未接入配额同步，也未开启自动签到。
- 仅完成模拟适配器测试，不代表外部平台真实登录和调用已验证；正式接入前请核实平台服务授权和数据处理条款并用测试账号验证。

### Qoder CN 国内版

在项目根目录执行 `scripts/install-qodercn.sh` 安装锁定版本的官方 CLI（当前 `@qodercn-ai/qoderclicn` 1.2.1），并把当前 Node 路径链接到 `.tools/qoder-node`。更改 Node 路径后重新执行。运行时不依赖全局 CLI 登录状态。

1. 供应商选择「Qoder CN」，内部地址 `qodercn://cn` 无需加入 `.local/upstreams`。
2. 账号池添加账号，可选择：
   - **浏览器登录**：填写账号名称，点击「获取登录链接」→「打开 Qoder CN 登录页」，在官网确认后回到原管理台窗口，保留弹窗直到自动保存。管理台最多等待 5 分钟；每个管理会话只保留最近一次授权；取消后重新发起。请勿转发登录链接。
   - **手动填写 PAT**：使用国内版个人访问令牌，兼容裸 PAT、`cn:` 前缀以及带 `pat` / `api_key` 字段的 JSON，region 可省略或为 `cn`。保存时只检查格式并加密，点击「拉取模型」后再验证。
3. 模型目录通过固定版本 CLI 的 SDK 获取个人 userId、模型 ID、名称、上下文上限和倍率；账号池展示只读登录名。目录按账号缓存到 PostgreSQL，启动时清理过期任务，每个启用且未冷却账号成功后 24 小时刷新，失败后 6 小时重试；空目录和失败保留上次成功数据。
4. 对话请求只接受文本消息，最后一条须为 user；文本数组会合并为纯文本，多个角色序列化为一条 JSON 对话输入。`temperature`、`top_p`、`tools` 等 Qoder CN 不支持的字段会被忽略而不会报错；`max_tokens` / `max_completion_tokens` 取其一作为输出上限。SSE 分段粒度取决于 CLI 事件，可能整段返回。
5. 每次请求独立启动 CLI，使用临时目录与 HOME，关闭工具、外部 MCP、会话持久化与模型重试；PAT 仅通过子进程环境变量传入。临时目录不是操作系统级沙箱，生产环境应使用独立低权限账号和文件系统隔离。默认每账号并发 1，可在额度充足时试调至 2；所有账号与后台任务共享最多 4 个同时运行的 CLI 进程（含目录查询）。
6. 目录超时 20 秒，首段与流空闲超时 60 秒，CLI 标准输出总量上限 4 MiB。仅在尚未输出内容时收到明确结构化 401/403/429 才暂停账号或冷却。错误码 112 表示额度受限：返回 HTTP 429、保留启用状态并停止分配，等待「同步配额」或每 6 小时自动巡检恢复。请求不会自动重放。

## 目录、路由与批量发布

- 在账号池拉取一次后，可通过「查看目录」或「各平台模型 · 计价倍率」读取 PostgreSQL 快照；按供应商和账号分别保存，目录最多 1000 个模型，切换页面不触发上游调用。刷新目录不会自动增删已发布线路。
- 轮换凭据或重新授权会清空旧目录、登录名和配额快照；需要重新拉取并手动启用账号。
- 「模型发布」支持勾选模型、按当前筛选结果或只看已选批量发布，展示模型名称、描述名称、倍率与 `New` 等目录信息。批量发布使用单个数据库事务，每条线路写入审计；已占用的别名不能参与批量发布，需跨供应商复用别名时走单条发布。
- 「已发布线路」支持启停与删除。删除线路立即释放别名；应用密钥仍只可访问其绑定的已发布别名。
- 没有可用候选时返回 503，不会擅自切换模型、跨组织或跨数据区。先过滤应用权限、别名和可用性，再按优先级、最小负载率和轮换选取；并发抢占用原子占位，超限不超卖。

## 用量与 Token 统计口径

- 请求开始时先登记，结束时更新状态、耗时、Token、诊断和计量 JSON。`499` 表示客户端取消，`598` 表示上次进程退出时仍未完成；流式中断在日志记为 502/504。
- **精确计量优先**：上游返回 `prompt_tokens` / `completion_tokens` / `total_tokens`、缓存 Token、`total_cost_usd`、`total_credits` 时按报告值入库；缓存或缺失字段独立保留，不推算美元或积分。
- **Qoder CN Token 估算**：固定版本 CLI 1.2.1 在成功请求中可能返回全 0 的 `input_tokens` / `output_tokens` 占位值，仅在 `usage.context_usage_ratio`、`total_credits` 等字段有值。此时网关使用 `context_usage_ratio × 目录上下文上限` 推算输入 Token（无上下文快照时退回本地输入估算），输出 Token 按返回文本本地启发式估算（CJK 字符约 1 Token，其他非空白字符约 1/4 Token 向上取整），并将请求标记为 `estimated=true`。管理台在今日/趋势/用量统计中显示「含 N 次估算」。
- **缺失计量**：Qoder CN 成功响应既没有输入输出 Token 也没有可用比值时按未上报处理：`tokens` 在 `metered_requests` 视图为 `NULL`，只保留上游明确的美元和积分；原始 `requests` 行不改写，便于对账。
- **统计时间窗口**：用量页按滚动 24 小时；网关总览按上海自然日汇总，模型/渠道质量按最近 24 小时聚合。历史缺失或估算样本会单独计数，不冒充精确值。
- 当前不包含自动归档和长期明细保留策略，长期放量前需确定日志保留周期并复测大数据量下的统计查询。

## 部署流程

### 本机开发实例

按[快速开始](#快速开始)初始化、构建并执行 `scripts/run-local.sh` 即可。`scripts/start-test.sh` 使用 `MH_TEST=1` 与独立数据库 `modelharbor_test`，只用于测试，不能承接真实流量。

### 单机内网灰度（production）

单机灰度适用于「内网客户端 → 反向代理 / Magpie → 同机 ModelHarbor → 获准上游」。完整步骤、验收数据和回退方法见 [docs/canary.md](docs/canary.md)，核心流程如下：

1. **准备与构建**：保留当前二进制、`mh-providers`、完整 `web/dist` 与配置版本；使用独立构建步骤生成 `target/release/modelharbor`、`target/release/mh-providers`、`web/dist`。使用 Qoder CN 时安装 CLI。不要用 `scripts/run-local.sh` 承载灰度流量。
2. **保护本机机密**：全新安装时，`scripts/init-local.sh` 从 `scripts/upstreams.default` 初始化 9 个内置供应商选项，不创建实例或授权。已有安装和预置白名单保持不变。部署前审核 `.local/upstreams`，按需删减或逐行添加获准的 API 根地址（例如 `http://127.0.0.1:4000/v1` 或 `qodercn://cn`；外部地址必须 HTTPS），禁止指向网关或入口代理。`.local/encryption` 与管理凭据分开加密保管。
3. **排空与备份**：在仪表盘开始排空并等待在途归零，再发送 SIGTERM（等待上限 60 秒；超时未完成记录在下次启动标为 598）。停止旧进程的自动拉起后执行：
   ```sh
   scripts/backup.sh --production
   ```
   备份写入 `.local/backups/`，并在临时库做恢复校验后清理临时库；备份未额外加密，需转存到受控加密存储。
4. **迁移与最小权限角色**：停服状态下执行：
   ```sh
   scripts/provision.sh --production
   ```
   脚本创建受限角色 `mh_runtime`（无超级用户、无建库/建角色、无审计表更新删除权限），执行幂等 `migrations/001.sql` 并授予运行所需表/序列权限（含发布线路删除权限）。命令需由数据库所有者或部署账号执行，不能由服务进程执行。
5. **启动灰度实例**：用受监管的独立低权限系统账号执行 `scripts/run-canary.sh`。脚本显式设置 `MH_PROFILE=production`、默认 `MH_HOST=127.0.0.1:3416`、`MH_MAX_INFLIGHT=512`，并检查二进制、`web/dist`、`.local/admin`、`.local/encryption`、`.local/runtime-password`、`.local/upstreams` 是否存在。进程需允许至少 8192 个文件描述符。
6. **就绪与流量验证**：检查 `/livez`=204、`/healthz` 数据库正常、`/readyz`=200（排空时为 503）。在开发态为入口代理的每个别名签发单模型应用密钥，验证 `GET /v1/models` 只列出授权模型，再逐条验证 JSON、SSE、取消与错误分支；核对管理台请求 ID、状态、时延和计量后再放量。
7. **反向代理约束**：网关监听回环地址且没有内置 TLS；反向代理需将上游 `Host` 设为网关监听地址，网关管理台只在本机或受控隧道访问。不要把管理台、数据库端口映射到内网或公网。
8. **回退**：出现就绪失败、重复计费、流中断或错误率持续上升时，先在入口代理摘除线路，排空并停止网关，保留现场备份；恢复上一个已验证的二进制、静态资源与配置。数据库一般无需回滚，必须恢复时使用 `pg_restore --single-transaction --no-owner --no-privileges` 还原到新库并核对请求、账号、审计与密钥匹配后离线切换（详细步骤见 [docs/canary.md](docs/canary.md)）。

### 运行约束

- 仅支持单进程、单数据库：并发名额在进程内维护，同库第二个实例会因 PostgreSQL advisory lock 退出；守护连接丢失会触发停机。不支持多机高可用或共享并发协调。
- 生产运行角色应独立于部署账号，只能读取运行所需配置、凭据和程序，不能访问 Docker 管理接口或部署用 `.local/db.env`。数据库最小权限不能替代操作系统隔离。
- 当前没有内置 TLS、SSO、RBAC、审计防篡改、自动归档和多副本；上线前按 [docs/requirements.md](docs/requirements.md) 和 [docs/canary.md](docs/canary.md) 完成授权、容量与备份评审。

## 测试与验证

以下测试使用独立测试库、合成账号、本机模拟上游和 `tests/mock-providers`，不会访问外部平台：

```sh
# 只建一次独立测试库
docker compose exec -T db createdb -U postgres modelharbor_test

# 终端 A：启动测试网关（127.0.0.1:3418，独立数据库）
scripts/start-test.sh

# 终端 B：在项目根目录执行
mkdir -p .tools
ln -sf "$(command -v node)" .tools/qoder-node   # Qoder 测试只需要本机 Node 链接
python3 -B tests/workflow.py
python3 -B tests/qodercn.py
python3 -B tests/providers.py
node web/qodercn-smoke.mjs
node web/providers-smoke.mjs
node web/live-smoke.mjs
```

浏览器测试默认使用 macOS Chrome（可用 `CHROME` 指定路径）。`node web/qodercn-smoke.mjs`、`web/live-smoke.mjs` 等需要终端 A 的测试网关和测试数据；`tests/providers.py` 使用模拟适配器。`node web/smoke.mjs` 需要另一实例在 `127.0.0.1:3416` 提供工作台，仅验收 `?demo` 演示隔离。测试会向专用测试库写入新样例；完成后按 Ctrl+C 停止测试进程。

构建检查与格式化：

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --release --locked
(cd web && npm run build)
(cd adapters/providers && go test ./...)
sh -n scripts/*.sh
```

性能基线脚本仅使用本机回环模拟服务（端口 3417，不经过真实网关、鉴权和数据库）：

```sh
cargo run --release --locked --bin fixture
# 另一个终端
node benchmarks/run.mjs > .tools/latest.json
python3 benchmarks/summary.py .tools/latest.json
```

## 目录结构

```text
src/                  Rust 网关：路由、账号调度、管理 API、目录、统计、协议转换
migrations/           PostgreSQL 幂等迁移
web/                  React + Vite 管理台
adapters/providers/   内置 Go 服务商适配器（无外部 Go 依赖）
adapters/qodercn/     固定版本 Qoder CN CLI 的 npm 依赖
scripts/              初始化、本地/测试/灰度启动、数据库角色、备份与 CLI 安装
tests/                端到端测试、Qoder 模拟 CLI、模拟服务商
benchmarks/           历史与当前性能基线脚本及结果
docs/                 需求、架构、灰度部署、功能和性能文档
```

## 许可协议

本项目采用 [MIT License](LICENSE) 发布。

`adapters/providers` 中部分服务商适配器内化并改写了 [ChinaCPA](https://github.com/Aaron-gx/ChinaCPA) 的 MIT 实现，相关第三方声明和许可证文本见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。
