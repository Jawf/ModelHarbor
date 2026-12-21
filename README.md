# ModelHarbor 模型港 · v0.2 单机灰度候选版

ModelHarbor 是基于 Rust 的多供应商 LLM 代理网关，提供 OpenAI 兼容的对话接口、账号池调度、模型路由、批量发布和用量监控。管理台使用 React，数据存储使用 PostgreSQL。Magpie 负责意图选模和内容安全。工作台不包含演示数据。默认启动本机开发模式。单机灰度需显式配置上游白名单、受限数据库角色和单模型密钥。仅监听回环地址，内网用户经同机 Magpie 访问。

[管理台](http://127.0.0.1:3416/) · [隔离演示](http://127.0.0.1:3416/?demo) · [版本能力](docs/m1.md) · [需求](docs/requirements.md) · [架构目标](docs/architecture.md) · [历史性能基线](docs/performance.md) · [M0 功能对照](docs/feature-gap.md)

**[单机灰度部署、验收数据与回退步骤](docs/canary.md)**

## 开发模式启动

需要稳定版 Rust（edition 2024）、Node 20.20.1 或兼容版本、npm 和 Docker Compose。扩展服务商适配器还需要 Go 1.23+ 和同级目录的 [ChinaCPA](https://github.com/Aaron-gx/ChinaCPA) 源码。仅使用 OpenAI 兼容或 Qoder CN 时可以跳过 ChinaCPA 和 Go 构建步骤。

```sh
git clone https://github.com/Jawf/ModelHarbor.git
git clone https://github.com/Aaron-gx/ChinaCPA.git
git -C ChinaCPA checkout --detach ac5fe65d82e31f2edae467032930cbd2ff49afea
cd ModelHarbor
scripts/init-local.sh
(cd web && npm ci && npm run build)
cargo test --release --locked
cargo build --release --locked
(cd adapters/providers && go build -mod=readonly -o ../../target/release/mh-providers .)
scripts/run-local.sh
```

只监听 127.0.0.1:3416，数据库映射到 127.0.0.1:15486。若设备重启需先启动 Docker，再按上述命令启动服务。数据库首次初始化时执行 migrations/001.sql，数据卷与其他服务分离。

左下角可切换浅色和深色模式。主题偏好保存在当前浏览器中。

## 内置服务商

供应商页默认显示 9 个入口。首次选择后保存实例名，接着添加账号。已有实例可直接加账号。可用入口不会自动创建数据库记录。每种内置接入方式对应一个实例，多个账号共享实例。账号池可按供应商和状态筛选。

- WorkBuddy 国内版（CodeBuddy）、WorkBuddy 国际版、Trae CN（豆包通行证）、Trae 旧版、千问办公和豆包使用浏览器授权或扫码。请在运行网关的本机浏览器打开链接。Trae 和豆包使用临时回环端口，取消或超时后关闭。
- Qwen 通义使用访问令牌，Qoder 国际版支持浏览器授权或国际版 PAT。Qoder CN 继续使用独立的国内版 CLI。请勿输入账号密码或整段 Cookie。
- 除 Qoder CN 外的 8 个入口使用 Go 1.23+ 构建的 mh-providers，构建时依赖同级目录 ../ChinaCPA（本机版本 ac5fe65）。运行时无需启动 ChinaCPA 服务。每次操作独立进程，最多同时 12 个，使用管道交换数据。新增适配器接入对话与模型目录，暂未接入配额同步。未开启签到。
- 隔离环境使用 tests/mock-providers。启动测试网关后可运行 python3 -B tests/providers.py 和 node web/providers-smoke.mjs。模拟通过不代表外部平台的登录和模型调用已经实测。

## 首个模型

1. 打开本机管理台，使用项目 .local/admin 中的随机密码登录。密码请勿发送到聊天或填入上游。会话有效 8 小时，重启失效。
2. 供应商中选取允许地址，默认可登记本机 LiteLLM 的 http://127.0.0.1:4000/v1。添加新地址需在 .local/upstreams 每行填一个明确授权的 HTTPS API 根地址（含版本路径），重启网关。开发时也允许 127.0.0.1 回环 HTTP 地址。不要指向网关自身或不受信的服务。
3. 账号池添加受限的上游 API Key。点击拉取模型，确认上游模型目录，再选择发布。发布别名可跨供应商，必须自行核对授权范围与等价能力。优先级越小越先分配。
4. 签发应用密钥，选择一个已发布别名。密钥只展示一次。Magpie 在同一台 Mac 配置 OpenAI Chat 兼容地址 http://127.0.0.1:3416/v1，使用此密钥和对应别名。不要用上游密钥或管理密码调用网关。
5. 查看请求日志和用量统计。开发版仅 Chat 与模型列表，Responses 和 Messages 不能直连。

本机凭据文件和 .tools 不在 Git 中。上游密钥用 AES-256-GCM 加密，.local/encryption 是唯一解密密钥。备份时数据库与密钥应分开加密保管。切勿在原卷存在时删除或重新生成本机密钥文件。

## Qoder CN 国内版

在项目根目录执行 `scripts/install-qodercn.sh` 安装锁定版本的[官方 CLI](https://docs.qoder.cn/cli/installation)，将当前 Node 路径链接到项目内。更新 Node 路径后重新执行。运行时不依赖全局 CLI 登录状态。

1. 供应商 → 添加供应商 → Qoder CN · 国内版。已登记时直接进入账号池。内部标记 `qodercn://cn` 无需加入 upstream 白名单。
2. 账号池 → 添加账号 → 选择 Qoder CN。可选择以下任一方式，保存后点击「拉取模型」验证目录权限，再选择模型发布。轮换后请验证并手动启用。
   - **浏览器登录**。填写账号名称，选择「浏览器登录」→「获取登录链接」→「打开 Qoder CN 登录页」。请勿转发登录链接。在官网确认后回到原管理台窗口，保留弹窗直到自动保存。管理台最多等待 5 分钟，取消或退出后需重新发起。每个管理会话只保留最近一次授权。
   - **手动填写 PAT**。使用[国内版个人访问令牌](https://docs.qoder.cn/cli/authentication)，兼容裸 PAT、`cn:` 前缀及带 `pat` 或 `api_key` 的 JSON，region 可省略或填 cn。手动保存只检查格式并加密。
3. 使用应用密钥调用 Chat Completions。只接受文本，最后一条须为 user。多个角色序列化为一条 JSON 对话输入，无法保证原生角色优先级。支持 stream、max_tokens 或 max_completion_tokens。SSE 分段粒度取决于 [CLI 事件](https://docs.qoder.cn/cli/run-in-scripts)，可能整段返回。暂不支持工具、图片、采样参数、余额同步。仅在收到明确的结构化 401/403 或 429 且尚未开始输出时暂停账号或进入冷却。

浏览器登录由固定版本的国内版 CLI 生成设备链接并轮询授权。模型港仅保存本次独立临时目录中 CLI 生成的设备标识与授权文件，加密入库，不读取本机已有登录。目录或对话成功后若 CLI 更新凭据，则按账号和原密文匹配后写回。升级 CLI 前需复验授权文件兼容性。建议登录账号并发保持 1，避免同时刷新会话。

旧线路使用展示名时，模型港按账号最近一次目录将唯一匹配的展示名解析为模型 ID，精确 ID 优先。更换凭据后请先重新拉取模型再启用。Qoder CN 推理错误码 112 表示账号额度受限，模型港返回 HTTP 429，保留启用状态并停止分配。使用「同步配额」或等待自动巡检，确认恢复后重新调度。请求不会自动重放。

每次请求独立启动 CLI，使用临时工作目录和 HOME，关闭工具、外部 MCP、会话持久化与模型重试。PAT 仅通过子进程环境变量传入。临时目录无法提供操作系统级沙箱，生产环境应使用独立低权限账号和文件系统隔离。网关实例最多同时运行 4 个 CLI 进程（含目录查询），目录超时 20 秒，首段和流空闲超时 60 秒，CLI 标准输出总量上限 4 MiB。进程启动有开销，历史基准不能代表此通道。正式接入前请核实服务授权、数据处理条款并用授权测试账号验证。

## 目录、倍率和批量发布

- 在账号池拉取一次后，使用「查看目录」或「各平台模型 · 计价倍率」读取 PostgreSQL 快照。按供应商和账号分别保存。每个目录最多 1000 个模型，切换页面不触发上游调用。刷新只改变目录，不自动增删发布线路。
- 启动后检查到期账号，之后每 15 分钟检查本机数据库。每个启用且未冷却的账号在成功后 24 小时再刷新，失败后 6 小时重试。空目录和失败保留上一次成功的数据。轮换凭据会清空旧目录、登录名和配额快照。
- Qoder CN 使用固定版本 CLI 的 SDK 获取个人 userId、模型 ID、名称、输入上限和倍率。账号池展示只读登录名，优先使用提供方邮箱，其次是账号名称，稳定 ID 保留在后端。新增、轮换、启用或拉取模型后会尝试补全缺失值。未提供个人 ID 时不以昵称、组织或令牌指纹代替。显示倍率时先取 credits，再取正数 priceFactor / price_factor，最后检查明确免费标志。只展示供应商提供的参考价，不从倍率推算费用。
- 在目录内搜索并勾选模型，可选择当前筛选结果或只看已选。检查对外名称及统一优先级后发布。批次使用一个数据库事务，每条线路都有审计记录。已占用的别名不能参与批量发布，确需跨供应商复用别名时请走单条发布。

## 快速接入和测试

「接入指南」根据当前地址提供 Base URL 和随机生成的默认网关密钥。默认密钥可调用所有当前及未来发布的模型。它在本机加密保存，管理台可再次复制，重置后旧值立即失效。在「应用密钥」撤销后，必须显式重置才能恢复。普通应用密钥仍然只能访问指定别名，生成后仅显示一次。

快速测试预填默认密钥，也可改用普通应用密钥。测试请求直接发送到同源 `/v1/chat/completions`，会产生真实上游消耗。cURL 示例使用环境变量 MH_API_KEY，示例不嵌入密钥。本机服务仅监听回环地址，其他机器不能直接使用该地址。

## 网关总览与账号容量

网关总览展示实际请求链路、配额告警、模型调用分布、渠道成功率、任务日志和近 7 天或 30 天趋势。日界线使用上海时间，模型与渠道质量按最近 24 小时聚合。消耗只统计上游明确上报的美元成本和积分，历史数据缺失时不推算。诊断信息仅记录网关生成的脱敏描述。快速接入仅在接入指南提供。

Qoder CN 配额每 6 小时自动巡检，失败保留快照并在 1 小时后重试。每 15 分钟检查到期任务，可在总览或账号池立即同步。常规请求限流和额度耗尽分开处理。Qoder CN 每账号默认并发 1，可在额度充足时试调到 2，所有账号和后台任务共享 4 个 CLI 进程名额。OpenAI 兼容账号默认并发 4。调整并发只影响后续分配，不打断进行中的请求。

## 开发验证

```sh
# 只需建一次独立测试库
docker compose exec -T db createdb -U postgres modelharbor_test
# 单独终端运行，端口 3418
scripts/start-test.sh
# 另一个终端在项目根目录，模拟服务临时占用 3419
mkdir -p .tools
python3 -B tests/workflow.py
# Qoder 测试只调用本机模拟 CLI，需要 .tools/qoder-node 链接
ln -sf "$(command -v node)" .tools/qoder-node
python3 -B tests/qodercn.py
node web/qodercn-smoke.mjs
node web/live-smoke.mjs
# 需同时有 3416 工作台，仅验收 ?demo
node web/smoke.mjs
```

测试会暂停专用测试库中的旧测试账号并写入新样例。使用完 Ctrl+C 停止测试进程。浏览器验收默认 macOS Chrome，亦可设置 CHROME。历史基准程序独立运行 `cargo run --release --locked --bin fixture`，另开终端执行 `node benchmarks/run.mjs > .tools/latest.json` 和 `python3 benchmarks/summary.py .tools/latest.json`。基准固定使用 3417，不含当前数据库、鉴权和真实网关链路。
