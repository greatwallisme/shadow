# shadow 产品需求文档（PRD）

| 字段 | 内容 |
| --- | --- |
| 文档版本 | v0.1（草案） |
| 作者 | greatwallisme |
| 创建日期 | 2026-08-13 |
| 状态 | 待评审 |
| 范围 | shadow agent harness —— CLI / SDK / Remote Control 三支柱 |
| 关联 | 项目根 `CLAUDE.md`（背景/原则/功能） |

---

## 1. 背景与目标

### 1.0 术语表

| 术语 | 定义 |
| --- | --- |
| agent harness | 连接 LLM 与本地计算环境的代理外壳，负责 agent 主循环、上下文管理、工具编排与交互界面 |
| provider | LLM API 接入层；本产品实现顺序 DeepSeek → OpenAI 兼容 → Anthropic |
| compaction | 上下文压缩：把旧对话折叠为摘要以腾出上下文空间 |
| prompt cache / KV cache | 服务端对请求前缀的缓存复用，命中后显著降本提速 |
| MCP | Model Context Protocol，模型上下文协议（工具标准化接入） |
| skill | 可复用能力包（SKILL.md + 附带脚本） |
| agent | 自定义子代理/角色定义（.md 配置） |
| headless | 一次性非交互执行模式（shadow run --json） |

### 1.1 背景

Agent harness（代理外壳）是连接大语言模型与本地计算环境的关键一层：负责运行 agent 主循环、管理上下文窗口、编排工具调用、提供交互界面。当前该领域由两大产品主导：

- **Claude Code**：功能最全的参考实现，但存在体积大、内存占用高、扩展深度依赖厂商封闭机制的问题。
- **Codex**：工程化沙箱与执行模型的代表，但交互与可扩展性偏弱。
- **pi**：轻量方向的有力探索，但其缓存与上下文机制依赖特定的前缀纪律，且生态与多平台支持有限。

shadow 的目标是在三者之间找到更优位置：**以更轻的体积、更快的启动与响应、更彻底的模块化与可扩展性，成为同级替代品**。

### 1.2 目标

1. 构建一个**完全自研 LLM 循环**的 agent harness：自主管理上下文、工具协议、流式输出与权限。
2. 以 **CLI 为门面、SDK 与 Remote Control 为同架构的对外接口**，三者共享同一协议层。
3. 以 Rust 为核心，实现**单静态二进制**、多平台（linux / macOS / windows）分发。
4. 通过 **Lua 脚本扩展 + Agent Skills + 自定义 Agents** 提供彻底的可扩展性，并支持配置与扩展的**热加载**。
5. 将**稳态缓存命中率 ≥ 99%** 作为硬性工程质量目标，兼顾速度与成本。

**不做会怎样**：继续依赖 claude-code/codex 将持续承受其体积、内存、扩展封闭性与平台限制，且无法获得轻量单二进制、Lua 跨平台扩展、双触发热加载等差异化能力——对个人开发者是体验与成本损失，对团队/企业是管控与审计缺口。

**变更影响（greenfield）**：shadow 为全新产品，无存量用户与系统迁移；落地影响集中在替代既有 coding-agent 工作流（用户习惯与既有 skill/插件资产迁移），与 claude-code/codex 可并存、按需切换。

### 1.3 非目标（明确排除）

- **向量记忆召回**：本产品不引入任何 embedding 模型、向量数据库或语义向量检索，即使作为远期 roadmap 也不考虑。记忆召回一律采用结构化方式（见 §8.5）。
- **Git 集成**（v1 不做，见 roadmap）。
- **并行子代理扇出**（v1 只做嵌套子代理，见 §6 / roadmap）。
- **内置 LLM 推理引擎 / 本地模型接入（Ollama / llama.cpp）**：**明确排除**，不支持本地推理，全部走云端 API provider（DeepSeek / OpenAI 兼容 / Anthropic）。
- **OpenAI Responses API**（`/v1/responses`，codex 所用传输层）：**当前明确排除**；OpenAI / OpenAI 兼容接入一律走 **Chat Completions**（`/chat/completions`）。
- **SQLite / 嵌入式数据库**：**明确排除**；会话与状态全部**纯文件化**（JSONL 事件流 + 文件索引），零数据库依赖。
- **Windows/macOS 沙箱强化**（v1 仅 Linux 沙箱，见 §12.2）。

---

## 2. 定位与愿景

### 2.1 一句话定位

> 一个轻量、极速、模块化、可扩展、多平台的 agent harness，作为 Claude Code / Codex 的同级替代品，个人开发者与团队/企业皆可使用。

### 2.2 差异化

| 维度 | 对齐对象 | shadow 的差异化承诺 |
| --- | --- | --- |
| 轻量 | pi | 单静态二进制，稳态内存 ≤ 60MB，冷启动 < 300ms |
| 极速 | pi / claude-code（基准） | 前缀纪律 + 缓存预热 + 压缩共享缓存，稳态缓存命中率 ≥ 99% |
| 模块化 | 无对标 | core / provider / view / server / sdk 严格分层，全部可替换 |
| 可扩展 | Claude Code | Rust 核心 + Lua 脚本 + Agent Skills + 自定义 Agents，配置与扩展**热加载** |
| 多平台 | Claude Code | linux / macOS / windows 三平台同源单二进制 |

### 2.3 开源与许可

- **开源，Apache-2.0**。选择理由：
  - 对团队/企业用户提供专利授权保护；
  - 与 Rust 生态（MIT/Apache 双许可惯例）互操作最佳；
  - 采用单一 Apache-2.0，不做双许可，简化法务。

---

## 3. 目标用户与场景

### 3.1 用户分层

| 层 | 用户 | 优先级 | 核心诉求 |
| --- | --- | --- | --- |
| P0 | 个人开发者 | 主 | 天天用得不难受：快、轻、可控、可定制、隐私 |
| P1 | 团队 / 企业 | 次 | 安全、审计、内网部署、远程协作、集中策略 |

### 3.2 关键 Personas

1. **独立开发者（P0）**：主力工作台是终端。对启动速度、响应延迟、内存占用敏感；希望用 Lua/skills 定制自己的工具链；拒绝任何默认外发数据。
2. **Agent 平台工程师（P0/P1）**：用 SDK 把 shadow 的 agent 循环嵌入自己的应用；需要干净的协议规范、可编程的 headless 模式。
3. **团队技术负责人（P1）**：需要内网部署、本地 token 认证、审计日志、远程会话；关心提供商密钥不被项目配置窃取。
4. **远程工作用户（P1）**：在桌面/手机/浏览器远程驱动一台工作机上的 shadow 会话。

**用户故事（示例；正式版在需求确认阶段补全）：**
- As a **独立开发者**，I want 一条命令在项目内启动极速交互会话，so that 我能在终端内完成编码/调试/文档任务而不被打断。
- As an **agent 平台工程师**，I want 通过 SDK 嵌入 shadow 的 agent 循环并订阅类型化事件，so that 我能构建自己的 agent 应用。
- As a **团队技术负责人**，I want 内网部署、本地 token 认证与审计日志，so that 我能满足团队安全与合规要求。

### 3.3 关键场景

- S1. 本地项目内启动 `shadow`，TUI 交互，完成编码/调试/文档任务（P0）。
- S2. CI 中 `shadow run "<prompt>" --json` 脚本化执行并解析结果（P0/P1）。
- S3. 用 Lua 写一个跨平台自定义工具，三平台行为一致，无需平台特定依赖（P0）。
- S4. `shadow serve` 后，手机浏览器打开 Web UI 远程驱动工作机会话（P1）。
- S5. SSH 直连远端主机执行命令/读写文件（P1）。
- S6. 团队内网审计：会话事件日志可查、本地 token 认证（P1）。

---

## 4. 竞品参照

本节记录对 pi / claude-code / codex 的源码与官方文档研究结论，作为设计与验收的依据。研究为事实核验，已深挖到实现层。逐条机制的来源见附录 B（源码包路径 / 官方文档 URL，内嵌技术名可 grep 验证）。

### 4.1 pi（源码：本地 `/root/project/reference/pi`，TypeScript/Bun 单仓）

> 事实修正：当前 pi 为 TypeScript/Bun 实现，并非 Rust；不含 kmem/commander 记忆子系统，也没有引擎级 KV 缓存。其「KV cache」= **API 级 prompt cache 策略**。

**可借鉴机制（shadow 直接对齐）：**

1. **系统提示冻结**：`buildSystemPrompt` 仅构建一次，只在工具集变化时重建 → 前缀字节稳定。
2. **工具表字节稳定**：固定插入序（read→bash→edit→write→grep→find→ls→扩展），跨轮不变。
3. **Anthropic 三断点模式**：system → 最后一个工具 → 最后一条 user 消息尾块，各打 `cache_control`。
4. **sessionId 为缓存锚点**：uuidv7 持久化跨 resume 复用，驱动 `prompt_cache_key` + session-affinity 请求头（钉住同一副本）。
5. **压缩摘要缓存隔离**：摘要请求用 `cacheRetention: "none"` + 一次性 uuid，刻意不污染主缓存命名空间。
6. **缓存 miss 诊断一等公民**：逐轮算 miss token、计成本、噪声底 1024 tok、归因提示（idle 间隙/压缩/换模型是主因）。
7. 压缩阈值 `contextWindow - 16384`、保留最近 20000 tok、结构化 LLM 摘要、输出预留 4096 安全余量、`CHARS_PER_TOKEN=4` 估算。

**结论**：pi 的高命中率靠的是**工程纪律而非缓存技巧**，shadow 必须复制这套纪律（见 §7）。

**架构补充（deepwiki 核验，2026-08-10 索引）**：

- **多执行模式**：interactive（TUI）/ `runPrintMode`（一次性 stdout）/ `runRpcMode`（JSON-RPC 2.0 over stdio）——三种模式共享同一 agent 核心（shadow 对应 `shadow` / `shadow run` / `shadow rpc`，§5.3）。
- **会话树存储**：`JsonlSessionRepo` 原子 append-only；会话以**树**结构存储，支持分支（branch）与分叉（fork）。
- **扩展系统**：通过扩展 API 生命周期（ExtensionAPI）注册自定义工具/命令/provider；pi 用 jiti 热加载 TS 扩展——shadow 对应 Lua 沙箱扩展（§8.1）。
- **认证预检**：`pi auth check` 在会话启动前校验 provider/model 凭据——shadow `shadow doctor` 对齐。

### 4.2 Claude Code（源码：本地 `/root/project/reference/claude-code`，含解码真实构建）

**可借鉴机制（shadow 直接对齐）：**

1. **系统提示按内容分块**：`splitSysPromptPrefix` 产出 3-4 块，身份头不缓存、核心指令缓存，块按内容而非位置识别。
2. **每请求至多一个消息级 marker**：落在最后一条消息末块，永不落在 thinking 块；`skipCacheWrite` 时不放消息级 marker（一次性调用的前缀自 0 字节与主缓存发散，移位标记从未读命中——彻底不放严格更省）。
3. **门闩（latch）机制**：一切会话内会翻转且影响缓存键的状态（TTL 资格、beta 头、功能开关）首次确定后锁定，防「中途翻转 → 一次丢 50-70K 缓存」。（shadow 对齐口径 2026-09-12 随 190 修订：门闩范围 = 会话内影响请求字节的可变旗标，TTL 资格改由 provider 能力模型声明、beta 头无实现载体；重置范围 = 仅 `/clear` 重置、`/compact` 保留不清——见 §7.1 与 specs/shadow-005、specs/shadow-190。）
4. **工具 schema 会话内序列化缓存**（`toolSchemaCache`），JSON key 顺序稳定，防序列化抖动破缓存。
5. **压缩 = 共享前缀的 fork 请求**：摘要由 fork 子代理生成，复用父会话完全相同的 system+tools+前缀 → 摘要调用本身就是缓存命中（false 路径 98% miss）。
6. **反污染**：一次性内部请求（WebSearch 内部查询等）显式 `enablePromptCaching: false`（否则一次 WebSearch 失效 ~45K 缓存）。
7. **破缓存诊断**：命中率跌 >5% 且绝对跌 ≥ 2000 tok 即告警并归因（系统提示变/工具变/模型变/门闩翻转/TTL 过期/服务端）。
8. **消息不可变**：发送后禁止改动已存 assistant 消息，UI 回填一律克隆。
9. **压缩预算常量**：`effectiveWindow = contextWindow − reservedForSummary(≤20k)`；`autocompactThreshold = effectiveWindow − 13k`；session-memory 优先压缩。
10. **skills 清单注入（shadow 改道定案）**：CC 以 `skill_listing` 附件在 user 轮增量注入并用 `sentSkillNames` 去重；shadow 评审定夺不采纳（该形态在 shadow 侧是零生产消费者的死代码，2026-09-21 删除）——改为 171 定案的静态 system prompt 快照层 `<available_skills>`，无增量注入通道（§8.3）。
11. **配置热加载**：settings watcher（`depth:0`，1s 稳定阈值）+ skills watcher（`depth:2`，300ms 防抖，Bun 下 2s 轮询规避死锁 bug）；**ConfigChange hook 可 veto**（返回 exit 2 → 变更不生效）。
12. **信任门控**：`autoMode` 分类器等 RCE 风险键明确排除 projectSettings；localSettings 因 gitignored 视为可信。

### 4.3 Codex（源码：本地 `/root/project/reference/codex`，Rust Cargo workspace；deepwiki 核验 2026-07-27 索引）

**可借鉴机制（shadow 对齐）：**

1. **重度 crate 模块化**：`codex-core` / `codex-tui` / `codex-exec` / `codex-cli` / `codex-app-server` / `codex-mcp-server` / `codex-config` + 领域库（`codex_rollout` / `codex_history` / `codex_protocol` / `codex_execpolicy` / `codex_state` / `codex_prompts` / `codex_shell_command` / `codex_analytics`）——证明「协议/持久化/策略/提示词/执行各自成 crate」是可行且可测的工程形态，shadow 的「模块化」原则应落到 **crate 边界**（§5.1）。
2. **双层持久化**：rollout 事件文件（`codex_rollout`，会话事件流 + SessionMeta 行 + 游标）+ SQLite 状态库（`codex_state`，线程/子代理图）——**shadow 不采用其 SQLite 状态库**（§1.3，纯文件化），仅借鉴「事件流 + 索引」分层的思路。
3. **Thread 模型**：`ThreadManager` / `CodexThread` 管理线程生命周期；子代理建模为 **agent graph 节点**（codex 用 SQLite 存该图，shadow 用**文件化图存储**，§1.3），子代理结果以 **user 角色消息注入并 cap 1000 tokens**（含 100 预留）；`AgentStatus`（PendingInit/Running/Completed/Errored/Shutdown）驱动协作协议——shadow 嵌套子代理（§8.4）对齐。
4. **分层执行策略（exec policy）**：独立 `codex_execpolicy` crate + `.rules` 规则文件（`rules/` 目录，随配置分层）；**危险命令启发式**（`dangerous_command_match` / `is_known_safe_command` + 大型 banned 前缀清单，覆盖 bash/node/python/powershell/sudo/rm 等）兜底未显式匹配的命令；`AskForApproval` 粒度化（Never / Granular{sandbox_approval, rules}）；**运行时规则修订**（批准后可追加 allow-prefix/network 规则 → 会话内 allowlist 记忆）——shadow 权限模型（§12.1）以此为骨架。
5. **沙箱分级**：`FileSystemSandboxKind` / `WindowsSandboxLevel` / `SandboxTags`，按平台分级——shadow 可配置沙箱（§12.2）参考其**分级**而非单开关。
6. **压缩是一等公民轮次**：压缩作为带独立 turn_id 的轮次运行，触发 **Pre/PostCompact hooks**；摘要上限 20k tokens；`InitialContextInjection` 区分「压缩前/手动（DoNotInject，下轮全量重建初始上下文）」与「轮中压缩（BeforeLastUserMessage，初始上下文注入到最后一条真实 user 消息之上）」；带完整压缩分析事件（strategy/trigger/reason/phase）——shadow §7.6 吸收其 hooks 与注入语义。
7. **工具系统四层**：registry + router + orchestrator + **parallel**（并行工具调用）+ dispatch trace（每工具调用追踪）——shadow 工具编排（§5.1 core）对齐。
8. **配置分层**：`ConfigLayerStack`（defaults → files → CLI）+ agent roles / permission profile catalog / managed requirements / network proxy spec / **keyring 认证存储**——shadow §9.1 与其同构；keyring 纳入安全章节（§12.6）〔2026-09-25 修订：keyring 随评审 PR-1 退役，见 §7.9/§12.6，保留为 OAuth roadmap 落点〕。
9. **可观测性头**：`X_CODEX_ROUTING_HINT` / `X_CODEX_INSTALLATION_ID` / `X_CODEX_TURN_METADATA` / timing metrics——shadow 可观测性（§13.3）对齐。
10. **Memories**：config 门控的 `memories.generate_memories`——shadow 采用结构化记忆方案（§8.5，明确非向量）。

**明确排除**：codex 基于 OpenAI **Responses API**（`/v1/responses`）的传输层，shadow **不采用**（§1.3）——包括其 `previous_response_id` delta 续存、`X_RESPONSESAPI_*` 头等。shadow 仅取其工程机制（分层执行策略/压缩一等公民/双层持久化等），传输层一律 **Chat Completions 兼容**。

### 4.4 差异化结论

shadow 将 pi 的前缀纪律、claude-code 的缓存工程与配置热加载、codex 的沙箱思想三者合流，并补上三者共同的短板：**轻量单二进制 + Lua 跨平台扩展 + 双触发热加载 + 99% 缓存命中验收**。

### 4.5 相关能力识别

| 能力域 | 已有能力（来源） | 能力范围 | 与需求匹配度 | 能力差距 | 建议方向 |
| --- | --- | --- | --- | --- | --- |
| Agent 主循环 | pi `AgentHarness` / claude-code `query` loop / codex `ThreadManager` | 对话状态机 + 工具编排 + 流式事件 | 高 | 无 Rust 现成实现可直接复用 | 自研 `shadow-core`，吸收三者的循环与事件模型 |
| 缓存工程 | pi 三断点 / claude-code latch + fork 压缩 / 三厂商官方文档 | 前缀纪律 + 断点 + 预热 + 诊断 | 高 | 需按 DeepSeek 首要重排策略 | §7 全章，≥99% 验收（§7.0） |
| 扩展体系 | pi jiti 扩展 / claude-code skills + plugins | Lua + skills + agents + hooks + 热加载 | 中 | Lua 沙箱运行时需自研（mlua） | 对齐 Agent Skills 规范 + `shadow.*` 白名单（§8） |
| 远程控制 | pi Session Server / codex app-server | serve + WS + Web UI + SSH | 中 | WS/SSH 服务端需自研 | §10 + §11 双轨共享协议 |
| SDK | pi SDK / codex TS/Python SDK | Rust crate + 协议规范 + conformance | 中 | 协议契约需自研 | 官方 Rust + 社区语言（§11.4） |
| 权限/沙箱 | codex exec policy / claude-code permission | 三层权限 + 可配置沙箱 | 高 | rules 引擎需自研 | 对齐 codex 分层策略（§12.1） |
| 会话持久化 | pi `JsonlSessionRepo` / codex rollout | JSONL + 会话树 + resume | 高 | 需自研 Rust 实现 | §6.1 纯文件化（§1.3 排除 SQLite） |
| 工具系统 | pi 内建工具集 / claude-code `Tool` 接口与结果预算 / codex 编排四层 + 并行准入 | 内建工具 + schema + 编排 + 结果预算 | 高 | 需自研 Rust 工具运行时 | §6.7 全节 |
| Hooks | claude-code 28 事件 + 四类命令 / codex `HookResult` 失败语义 | 生命周期钩子 + 决策/改写/veto | 中 | 事件总线需自研 | §6.9 全节 |
| Provider 生态 | pi providers/custom-provider / codex network proxy | OAuth 订阅 + 自定义 provider + 网络代理 + 解析顺序 | 中 | 需自研 provider 扩展机制 | §7.9（v1 API-key + 全局代理；OAuth/自定义 roadmap） |
| 提示注入防御 | claude-code sanitization（HackerOne #3086545 修复） | Unicode 清洗 + 信任边界 + 权限闸门 | 高 | 需自研清洗与边界策略 | §12.7 |
| 契约稳定性 | claude-code runtime-baseline / upstream-compatibility / pi session-format | 契约冻结 + 版本化迁移 + 上游跟踪 | 中 | 需确立契约基线 | §13.5 |
| TUI 环境适配 | pi terminal-setup / codex IsTerminal | 非 TTY 降级 + TERM/颜色 + SSH/tmux | 中 | 需自研终端适配 | §6.8 |
| 项目指令文件 | claude-code CLAUDE.md / pi resource-loader | 指令覆盖层 + 四级优先级 + 路径限定 | 中 | 需自研指令注入 | §5.4 |
| 推理控制 | claude-code effort/fast/thinking | Effort 四档 + Fast + Thinking | 低 | 按 provider 能力映射 | §6.10 |
| Feature Flags | claude-code 89 flags | 未发布功能管线 | 低 | 需自研 flag 系统 | §9.4 |

---

## 5. 系统架构总览

### 5.1 分层架构

```
+--------------------------------------------------------------+
|  view 层                                                      |
|   TUI (ratatui)  |  Web UI (serve 内建)  |  headless (run)   |
+--------------------------------------------------------------+
|  server 层                                                     |
|   WS + JSON 协议服务  |  SSH 远程操作  |  token 认证 / 审计     |
+--------------------------------------------------------------+
|  core 层（无 UI 的状态机 / agent 逻辑，可脱离 UI 测试）         |
|   主循环  |  工具执行  |  权限模型  |  上下文/缓存管理  |  会话   |
+--------------------------------------------------------------+
|  provider 层                                                   |
|   DeepSeek（v1 首要）→ OpenAI / OpenAI 兼容 → Anthropic（最后）|
+--------------------------------------------------------------+
|  扩展层：Lua 运行时(mlua)  |  skills  |  agents  |  插件         |
+--------------------------------------------------------------+
```

- **core / view 严格分离**：TUI 只是 core 状态的一个投影，所有业务逻辑可脱离 UI 测试（见 §14.2）。
- **crate 级模块化**（对齐 codex workspace）：shadow 工作区按领域拆 crate——`shadow-core`（主循环/工具编排）/ `shadow-provider`（LLM 适配）/ `shadow-protocol`（WS/RPC/事件契约）/ `shadow-rollout`（会话持久化）/ `shadow-execpolicy`（执行策略）/ `shadow-lua`（扩展运行时）等，协议与策略独立成 crate 以保可测性与复用。
- **单二进制，多模式**：`shadow`（TUI）、`shadow run "<prompt>" [--json]`（headless）、`shadow serve`（远程服务端）、`shadow rpc`（JSON-RPC，SDK 进程外通道，§11）、`shadow <subcommand>`（辅助命令）。
- **provider 抽象**：把「缓存能力」建模为 provider capability（见 §7.2），实现顺序 **DeepSeek → OpenAI/OpenAI 兼容 → Anthropic**，能力抽象先于实现。

> **HLD 边界**：以下均为 **HLD 输入级设计决策**——§5.1 crate 划分、§5.4 项目指令文件注入细节、§6.7 工具系统实现、§6.8 TUI 环境细节、§6.9 hooks schema、§6.10 推理控制映射、§7 缓存常量与能力模型、§7.9 provider 扩展细节、§8.2 stdlib 清单、§9.4 flag 机制、§11.2 事件模型/控制面、§12.1 权限三层结构、§12.7 清洗规则、§13.5 契约机制。PRD 确定方向与验收口径；最终技术选型、接口定义与实现细节以 HLD 为准。

> **设计原则**（对齐 ZhangHanDong《pi 的设计艺术：构建生产级 Coding Agent》，本地 `/root/project/reference/pi-book`，ch30/31）：**极简核心、能力外置**——内核只做「调模型 / 跑循环 / 管状态」，其余（持久化/压缩/工具实现/UI/配置）外置；**组合而非内建**——能用更底层机制组合的功能不内建（task 工具即子代理、plan 模式即权限+只读组合等，决策见附录 A）。

### 5.2 技术栈

| 层 | 选型 | 理由 |
| --- | --- | --- |
| 语言 | Rust（edition 最新稳定） | 单静态二进制、低内存、启动极快；与 pi/codex 同阵营；本环境具备 rust-expert 能力 |
| 脚本扩展 | Lua 5.4 + mlua（沙箱化） | 轻量、嵌入式友好、三平台一致；`shadow.*` 白名单 |
| TUI | ratatui（crossterm 后端） | Rust TUI 事实标准 |
| HTTP/WS | tokio + axum / 等价 | 异步、WS 原生支持 |
| JSON | serde / serde_json | Rust 生态标准 |
| 会话存储 | JSONL 事件日志 | 零依赖、可审计、可恢复 |
| 配置 | TOML（`shadow.toml`） | Rust 生态默认、注释友好 |

### 5.3 运行模式

| 模式 | 命令 | 说明 |
| --- | --- | --- |
| 交互 | `shadow` | 默认 TUI |
| 一次性 | `shadow run "<prompt>"` | 非交互，可 `--json` 结构化输出（CI/脚本/SDK 铺垫） |
| 服务 | `shadow serve [--addr :PORT]` | 暴露 WS + Web UI，供远程/浏览器连接 |
| 程序化 | `shadow rpc` | JSON-RPC 2.0 over stdio，SDK 基础（对齐 pi runRpcMode） |
| 配置 | `shadow reload` / `shadow config ...` | 手动重载 / 查看配置 |
| 诊断 | `shadow doctor` | 环境/依赖/缓存诊断 |

### 5.4 项目指令文件（覆盖层）

> 对齐 ZhangHanDong《驾驭工程：从 Claude Code 源码到 AI 编码最佳实践》ch19（本地 `/root/project/reference/harness-engineering-from-cc-to-ai-coding`；CLAUDE.md 指令注入系统）与 pi resource-loader（AGENTS.md/CLAUDE.md/SYSTEM.md）。用户的指令**覆盖模型的默认行为**。

- **发现**：项目级 `.shadow/AGENTS.md`（从 cwd 到 git root 逐级）+ 全局 `~/.shadow/AGENTS.md`；兼容读取 `CLAUDE.md`/`AGENTS.md` 既有约定。
- **优先级**：`全局 < 项目 < 工作区`（越靠近 cwd 越高）；支持传递性文件包含（`@import`）与路径范围限定（2026-09-23 修订：装配时定去留——受信装配时一次走树，`paths` 与项目树无匹配的指令文档不进上下文；未受信零树读取不激活；与 §8.3 条件 skill 同款语义）。
- **注入**：作为稳定前缀注入系统提示（§7.1 前缀纪律），变更视为系统提示变化 → 触发缓存重建（§9.3 缓存联动）。
- **信任门控**：项目指令文件在项目未信任前不加载（对齐 §12.5 projectTrust 语义）。

---

## 6. 核心功能（按里程碑）

v1 = 里程碑 M1-M4 的合集，对外一个 v1 版本号；内部按里程碑推进，每里程碑有独立验收（见 §15 / §16）。

### 6.1 M1 · 核心循环

1. **TUI**：ratatui 块状流式风格；流式文本 + 工具调用折叠卡片 + diff 预览；英文 UI（L10n 进 roadmap）；环境鲁棒性见 §6.8。
2. **权限模型**：审批结果 allow / deny / ask 三级，决策管线三层见 §12.1；危险操作默认 ask；与模式系统（§6.5）联动。
3. **会话**：JSONL 事件日志（`<project>/.shadow/sessions/<id>.jsonl`），append-only；**会话树**：支持分支（branch）/ 分叉（fork），子分支继承父前缀；支持 `--resume` 恢复；事件记录供审计复用（§10.4）；**会话文件带版本字段，加载时自动迁移到当前版本**（对齐 pi session-format v1/v2/v3）。
4. **DeepSeek provider（首要）**：默认 `deepseek-v4-flash`，可配 `deepseek-v4-pro`；1M 上下文、384K 输出上限；流式；上下文/缓存管理见 §7。后续按 **OpenAI / OpenAI 兼容 → Anthropic** 顺序接入（§7.2 能力模型）。
5. **项目配置**：`shadow.toml`（§9）。
6. **模式系统**：`plan`（先规划后执行，改码前需确认）、`auto-accept`（自动接受编辑/命令）；`read-only` 用权限配置表达，不单设模式。
7. **headless 模式**：`shadow run "<prompt>" [--json]`——既是测试逃生口（§14），也是产品功能与 SDK 铺垫。

### 6.2 M2 · 扩展层

1. **MCP 客户端**：传输支持 **stdio + streamable HTTP + SSE**（streamable HTTP 为 2026 事实标准，也服务远程会话）〔2026-09-30 修订（随 226）：能力面扩展至 CC 对齐三件——resources（模型面双工具 `ListMcpResourcesTool`/`ReadMcpResourceTool`）、prompts（斜杠命令 `mcp__<server>__<prompt>`）、roots（客户端应答 server 的 `roots/list`，广告进程 cwd）；三传输读架构随之补 server→client 反向请求分发；sampling 与 elicitation 明确排除（另立后续合约）〕。
2. **Hooks**：28 个事件分类（§6.9.1）；命令四类形态：`command` / `prompt` / `http` / `agent`（§6.9.3）；hooks 配置支持热加载（§9.3）。详见 §6.9。
3. **Slash commands**：内建 + 用户自定义（markdown 或 Lua 实现）。
4. **Lua 扩展**：工具 + 命令 + hooks；跨平台 stdlib（§8.2）；插件发现与热加载（§9.3）。
5. **Skills**：Agent Skills 规范（§8.3）。
6. **Agents**：自定义 agent 定义（§8.4）。
7. **配置热加载**（§9.3）。

### 6.3 M3 · 智能层

1. **跨会话记忆**（§8.5）。
2. **嵌套子代理**：主循环按需 spawn 子代理（独立上下文、受限权限、可指定 agent 定义），结果返回主线；并行扇出不进 v1。
3. **上下文自动压缩**（§7.6）。

### 6.4 M4 · 远程与企业

1. **远程服务**：`shadow serve` + WS/JSON 协议 + 内建 Web UI（浏览器直连，手机/平板可用）。
2. **SSH 远程环境操作**：内建 SSH 客户端，远端零安装执行/读写。
3. **认证与审计**：本地 token 认证（v1）；基础审计日志（复用会话 JSONL，§10.4）。
4. **沙箱强化**（Linux 先行，§12.2）。

### 6.5 会话模式

| 模式 | 行为 | v1 状态 |
| --- | --- | --- |
| plan | 只读分析 + 产出计划，改动前确认 | v1 |
| auto-accept | 自动接受编辑/命令，跳过大半确认 | v1 |
| 普通 | 逐项确认（权限模型驱动） | v1 |
| read-only | 只读探索 | 用权限配置表达，不单设模式 |

### 6.6 数据概念（核心业务实体）

> 业务实体级定义；存储格式与字段类型属 HLD 范畴。

| 实体 | 说明 | 关键属性 |
| --- | --- | --- |
| 会话（Session） | 一次 agent 交互的完整记录 | 会话 id、会话树父/分支、事件流、resume 状态 |
| 事件（Event） | 会话内一切发生的有序记录（JSONL） | 类型、时间戳、载荷、关联 turn/工具 |
| 上下文（Context） | 发给模型的消息与 token 预算状态 | 消息序列、token 计数、压缩边界 |
| 记忆（Memory） | 跨会话持久化的事实/偏好 | `MEMORY.md` 索引、主题文件、type |
| 配置（Config） | 各层配置合并后的生效结果 | 层级来源、安全键、作用域 |
| 扩展（Extension） | Lua 插件 / skill / agent / hook | 类型、命名空间、来源、热加载状态 |
| 凭证（Credential） | provider 认证信息 | provider、凭据来源引用、作用域（keyring 引用为 OAuth roadmap） |

### 6.7 工具系统（Tool System）

> 工具是 agent 与本地环境交互的**唯一通道**。工具系统吸收三家之长：pi 的简洁内建集与稳定插入序、claude-code 的丰富能力面与结果预算、codex 的编排四层与并行准入门控。本节点定义内建工具范围与验收口径；每个工具的具体实现、schema 字段与各 provider 传输格式属 HLD。

#### 6.7.1 内建工具集

| 工具 | 分类 | 只读 | 破坏性 | 并行安全 | 平台 | 说明 |
| --- | --- | --- | --- | --- | --- | --- |
| `read` | 文件 | 是 | 否 | 是 | 全平台 | 读文件（支持行段/偏移） |
| `ls` | 文件 | 是 | 否 | 是 | 全平台 | 目录列举 |
| `grep` | 文件 | 是 | 否 | 是 | 全平台 | 正则检索（ripgrep 内核） |
| `glob` | 文件 | 是 | 否 | 是 | 全平台 | 通配匹配 |
| `edit` | 文件 | 否 | 部分 | 否 | 全平台 | diff 语义精确替换 |
| `write` | 文件 | 否 | 是（覆盖） | 否 | 全平台 | 写文件 |
| `apply_patch` | 文件 | 否 | 部分 | 否 | 全平台 | 结构化补丁（原子、可审批，对齐 codex） |
| `bash` | 执行 | 动态 | 动态 | 动态 | 全平台 | shell 执行；只读命令并行、写命令串行（§12.1 启发式分类），跨平台统一 cmd-vs-sh 抽象；支持 `shell_command_prefix` 保留 shell 环境（aliases/env，对齐 pi） |
| `task` | 编排 | 否 | 否 | 是 | 全平台 | 嵌套子代理（§8.4），结果 cap 1000 tokens |
| `todo` | 编排 | 否 | 否 | 是 | 全平台 | 任务进度跟踪 |
| `web_search` / `web_fetch` | 信息 | 是 | 否 | 是 | M2 | 需显式反污染（§7.6） |
| MCP 工具 | 扩展 | 依声明 | 依声明 | 依声明 | M2 | 与内建工具同 schema、同审批管线（§6.2） |
| Lua 扩展工具 | 扩展 | 依声明 | 依声明 | 依声明 | M2 | §8.1 |

- **默认激活集**：`read / ls / grep / glob / edit / write / bash`（对齐 pi 默认四件套的扩展版）；`apply_patch / task / todo` 与 MCP/扩展按需激活。
- **注册顺序（会话内固定，§7.1 字节稳定）**：内建（上表序）→ 扩展 → MCP。

#### 6.7.2 工具定义与 Schema

- **工具接口**（对齐 claude-code `Tool` 语义）：
  - `name` + `aliases`；`description`（供模型选择）
  - `inputSchema`（JSON Schema，**会话内序列化一次**保字节稳定，§7.1）
  - `call(ctx, canUseTool, parentMessage, onProgress) -> ToolResult`
  - 声明元数据：`isReadOnly` / `isDestructive`（删除、覆盖、外发 = 不可逆）/ `isConcurrencySafe` / `interruptBehavior(cancel|block)` / `isSearchOrReadCommand`（UI 折叠）
- **注册**：`ToolRegistry` 插入序固定（§6.7.1）；provider 转换（DeepSeek/OpenAI Chat Completions `function` / Anthropic `input_schema`）在 provider 适配层完成（§7.2）。

#### 6.7.3 执行模型

- **编排四层**（对齐 codex）：`registry`（注册）→ `router`（路由到运行器）→ `orchestrator`（协调）→ 执行器。
- **并行准入门控**（对齐 codex RwLock admission gate）：`isConcurrencySafe` 的工具可并行（读类、bash 只读命令、检索类）；写/状态改变工具**串行化**；模型请求 `parallel_tool_calls`，编排层按声明门控——杜绝「模型要并行但工具不安全」。
- **取消**：`interruptBehavior`——`cancel`（用户新消息打断并丢弃结果）/ `block`（继续运行，新消息等待）；超时中止并回填错误。
- **保序回填**：并行工具结果按**原始调用顺序**回填（对齐 pi `executeToolCallsParallel`）。
- **文件写串行**：文件写操作经串行队列（对齐 pi `file-mutation-queue`），防并发写冲突。

#### 6.7.4 工具结果处理（预算与流式）

- **单结果预算**：默认 ≤ 50K 字符；超限**落盘 + 路径预览**回给模型（对齐 claude-code 持久化机制）。
- **每轮聚合预算**：单轮所有工具结果合计 ≤ 200K 字符（对齐 claude-code `MAX_TOOL_RESULTS_PER_MESSAGE_CHARS`，防 N 并行各打满）。
- **绝对上限**：100K tokens / 400KB（对齐 claude-code `MAX_TOOL_RESULT_TOKENS`）。
- **流式工具输出**：长输出（bash/进程）流式增量给 TUI / SDK（对齐 pi `output-accumulator`）。
- **参数流式**：Anthropic eager tool-streaming 与 DeepSeek/OpenAI 相关能力下，工具参数以增量流式（对齐 pi `parseStreamingJson`）。
- **截断语义**：头尾保留、中间省略，含可读性锚点。

#### 6.7.5 延迟/按需工具

- **按需加载**：少用/搜索类工具延迟声明（对齐 claude-code `ToolSearch` + `defer_loading`、codex `tool_search`、pi `splitDeferredTools`）——保持常驻工具块小且稳定（§7.1）。
- **工具增补**：某工具结果可声明 `addedToolNames` 供后续轮次加载（pi 语义）。

#### 6.7.6 编排追踪与可观测

- 每工具调用 trace：`tool_name` / `call_id` / `dispatch_duration` / `handler_duration` / `total_duration`（对齐 codex `tool_dispatch_trace`）；失败归类 `rejected / aborted / error / timeout`。
- `--debug` / `/status` 可见；错误进入会话事件流（§11.2）。

#### 6.7.7 与权限 / Hooks / 沙箱联动

- 工具级权限（allow / deny / ask）经 §12.1 审批管线；`isDestructive` 工具默认 ask；bash 命令经 §12.1 危险命令启发式。
- Pre / Post-tool-use hooks（§6.2）可阻断或改写工具输入/输出。
- 沙箱（§12.2）约束工具进程执行。

### 6.8 TUI 环境适配（shell / SSH / tmux 鲁棒性）

> **目标**：TUI 必须在各种真实终端环境中可预期运行或降级——**绝不把 TUI 渲染进非 TTY 流，绝不在退出时残留终端状态**。对齐 claude-code 的 TTY 模式路由、codex 的 `IsTerminal` 检测、pi 的 `COLORTERM` 颜色协商。

1. **TTY 检测与模式路由**（对齐 claude-code `detect-mode` + codex `IsTerminal`）
   - 启动时检测 stdin / stdout / stderr 是否终端（Rust `std::io::IsTerminal`）。
   - **非 TTY 自动降级**：stdin 或 stdout 非终端（管道/重定向/CI）→ 自动进入 `shadow run` headless 语义，或明确提示「当前环境非终端，请用 `shadow run "<prompt>"`」；**绝不在管道里画 TUI**。
   - **交互输出走 stderr**：进度/交互输出走 stderr，stdout 保留给数据（`--json`）——对齐 claude-code 交互走 stderr。
2. **TERM 与环境协商**
   - `TERM=dumb` 或空 → 纯文本/无交互降级（禁用 ANSI，headless 提示）。
   - `NO_COLOR` 环境变量 → 全局禁用颜色（§14.2 终端矩阵）。
   - 颜色能力协商：`COLORTERM=truecolor` → truecolor；`TERM=xterm-256color/tmux/screen` → 256；否则 16/无（对齐 codex `diff_render` COLORTERM 注释）。
   - **Bracketed paste**、备用屏幕（alternate screen）协商；进入/退出时正确切换与恢复。
3. **SSH 场景**
   - 远端运行：TERM 受限、通常无 truecolor → 颜色降级；检测 `SSH_CONNECTION` / `SSH_TTY` 时提示运行建议。
   - **会话中断（SIGHUP）**：SSH 断开 → 干净退出 + 恢复终端原始模式；会话已 JSONL 持久化（§6.1），远端重连后 `--resume` 继续。
   - 远端无交互能力（cron/脚本）→ 非 TTY 降级。
4. **tmux / screen 嵌套**
   - 嵌套终端（tmux/screen 内）→ TERM=screen/tmux，备用屏幕与转义序列正确；**不做「自杀式」全屏抢占**，尊重外层状态。
   - **分离/重附（detach/attach）**：SIGWINCH 重布局；渲染状态可恢复（视图状态与会话状态分离，§14.1 core/view 分离保证）。
   - 256color/truecolor 按 `$TMUX` / `TERM` 协商。
5. **Resize 与极窄**：SIGWINCH 监听重绘；极窄/极宽、0 行 0 列处理（§14.2 终端矩阵）；重排不丢内容。
6. **stdin EOF / 关闭**：stdin 关闭（管道结束/用户 Ctrl-D）→ 会话进入暂停或干净退出，不崩溃、不留坏状态。
7. **Windows 终端差异**：cmd / PowerShell / Windows Terminal / ConPTY 下 crossterm 后端差异、ANSI 支持检测与降级（§13.2 多平台）。
8. **后台 / 无终端运行**：`nohup` / daemon / 系统服务下无 TTY → 降级为 headless 或 `serve` 模式。
9. **退出清理（关键）**：Ctrl-C / SIGTERM / SIGHUP / panic → **必须恢复终端原始模式（raw mode restore）与备用屏幕**，避免终端卡死；会话保存（JSONL）；`shadow doctor` 可诊断终端环境。

**验收**：
- 管道 / CI 下 `shadow` 不渲染 TUI（自动 headless 或明确提示）
- `TERM=dumb` / `NO_COLOR` 下可运行
- tmux 内 detach / attach 后重绘正常
- SSH 会话断开后 `--resume` 可继续
- 强制退出后终端不残留 raw mode / 备用屏幕

### 6.9 Hooks 系统

> Hooks 是 shadow 对外部脚本 / 命令 / 服务开放的生命周期钩子，在关键事件点拦截或扩展行为。事件清单对齐 claude-code 的 28 事件模型与四类命令，失败语义对齐 codex 的 `HookResult`（Success / FailedContinue / FailedAbort）。具体事件 payload、`if` 条件语法与 JSON schema 属 HLD。

#### 6.9.1 事件清单

| 事件 | 触发时机 | v1 状态 |
| --- | --- | --- |
| `session_start` / `session_end` | 会话生命周期 | v1 |
| `user_prompt_submit` / `user_prompt_expansion` | 用户输入 | v1 |
| `pre_tool_use` / `post_tool_use` / `post_tool_use_failure` / `post_tool_batch` | 工具生命周期 | v1 |
| `permission_request` / `permission_denied` | 权限决策 | v1 |
| `pre_compact` / `post_compact` | 上下文压缩（§7.6） | v1 |
| `subagent_start` / `subagent_stop` | 子代理生命周期 | v1 |
| `stop` / `stop_failure` | 回合停止 | v1 |
| `config_change` | 配置变更（生产者由合约 228 建立——reload 应用面 fire；veto 已退役） | v1 |
| `notification` / `task_created` / `task_completed` / `file_changed` | 通知与工作区（合约 229 兑现：notification 挂审批点、task_created/completed 挂任务工具臂、file_changed 挂写前必读扫描） | v1（229） |
| `cwd_changed` | 工作区（合约 230 兑现：`/cd` 原语成功臂生产，old_cwd/new_cwd payload、await 语义 CC 对齐） | v1（230） |
| `worktree_create` / `worktree_remove` / `setup` / `teammate_idle` / `elicitation` / `elicitation_result` / `instructions_loaded` | 对齐 claude-code 扩展事件 | roadmap |

#### 6.9.2 定义与匹配

- 配置于 `shadow.toml` 的 `[hooks.<event>]`，值为「匹配器 + 钩子命令数组」（对齐 claude-code `HookMatcher`）。
- **匹配器 `if`**：权限规则语法过滤（如 `Bash(git *)`）——仅当工具调用匹配时才执行。
- 同一事件可挂多个钩子，**按序执行**；某钩子 abort 则后续不执行（对齐 codex `FailedAbort`）。

#### 6.9.3 钩子命令四类（对齐 claude-code）

| 类型 | 字段 | 说明 |
| --- | --- | --- |
| `command` | command / args / if / shell(bash·powershell) / timeout / statusMessage / once / async / asyncrewake | shell 命令；`async` 后台不阻塞，`asyncrewake` 后台 + 退出码 2 唤醒模型 |
| `prompt` | prompt($ARGUMENTS) / if / timeout / model / continueOnBlock | LLM 评估；`continueOnBlock` 阻断但允许继续（soft-fail 验证器） |
| `http` | url / headers / allowedEnvVars | HTTP 回调，环境变量白名单 |
| `agent` | prompt / model | 派发子代理执行（对齐 claude-code `agent` hook） |

#### 6.9.4 决策语义

- **`pre_tool_use`**：`blocked`（阻断工具）/ `continue`（放行，可改写工具输入；`rewrite` 须携带 `input`，缺 `input` 不算改写）。
- **`post_tool_use`**：可附加 feedback（additionalContext）到模型可见的工具结果尾部（033 清洗+reminder wrap，不替换原文；合约 229）。
- **`stop` / `subagent_stop`**：可阻断回合完成并追加 continuation（blocked+reason 注入续跑；同回合连续帽 STOP_CONTINUATION_CAP=5，帽到放行完成；对齐 claude-code，合约 229）；`subagent_stop` 阻断注入父回合 feedback。
- **`config_change`**：生产者由合约 228 建立（reload 应用面 fire，core 循环外派发）；原「hook 返回 exit 2 → 变更不生效」veto 语义已退役（2026-09-23 审核清偿：该杠杆此前只有测试可驱动）。
- **失败语义**（对齐 codex `HookResult`）：`Success` / `FailedContinue`（其他 hook 继续、操作继续）/ `FailedAbort`（中止操作）。
- **超时**：per-hook timeout，超时按配置视为放行或阻断。

#### 6.9.5 执行模型

- 同步 / `async` / `asyncrewake` 三种执行方式（§6.9.3）。
- 环境变量白名单 `allowedEnvVars`，不暴露 secrets。
- `once`：运行一次后移除。
- hooks 错误进入会话事件流（§11.2），`--debug` 可见。

#### 6.9.6 与 Lua / 事件总线

- Lua 扩展可注册 hooks（§8.1），与外部命令 hook **同一事件总线**、同一次序语义。
- MCP 工具与 hooks 独立（hooks 是 shadow 自身生命周期事件，非工具）。

#### 6.9.7 安全与管理

- `disable_all_hooks` / `allow_managed_hooks_only`（托管策略可禁全/限托管）。
- hook 命令经 §12.1 权限与 §12.2 沙箱约束执行。

#### 6.9.8 热加载与验收

- hooks 配置变更**即时生效**（§9.3 已含）。
- **验收**：四类命令可在关键事件触发；`pre_tool_use` 可阻断/改写输入；`continueOnBlock` soft-fail；`stop` continuation（连续帽，合约 229）；`post_tool_use` feedback（合约 229）；`async`/`asyncrewake`；失败语义（FailedContinue / FailedAbort）。

### 6.10 推理控制（Effort / Fast Mode / Thinking）

> 对齐《驾驭工程》 ch21。分层控制推理深度与成本——不是越深越好。

- **Effort 四档**：`low / medium / high / max`，多级优先级（CLI > 配置 > provider 默认），映射到各 provider 推理参数。
- **Fast Mode**：加速模式（降推理/跳步骤）；注意其改变系统提示 → 缓存失效（§7.1 门闩纪律，§7.5 预热一致性）。
- **Thinking**：思维链配置（开/关、budget），**与缓存键相关**——thinking 配置变化使缓存失效（§7.2 能力表）。
- 会话内可切换，属「会话内可变旗标」→ 门闩纪律（§7.1.5）。
- v1：DeepSeek 按 provider 能力（无显式 thinking 参数则忽略）；M2+：全 provider 对齐。

---

## 7. 上下文与缓存工程（Q31 定稿）

> 本节基于三厂商官方文档（Anthropic / OpenAI / DeepSeek）与 pi、claude-code 源码交叉验证，并纳入 deepwiki 核验。**核心结论：高命中率靠字节稳定的前缀纪律，而非缓存技巧。**（Q8 已修正为 provider 实现顺序 **DeepSeek 首先 → OpenAI/OpenAI 兼容 → Anthropic 最后**，本节按此组织。）

### 7.0 硬性验收目标

- **稳态 token 命中率 ≥ 99%**（硬性，v1 在 DeepSeek 上首要兑现）：活动会话内、无超时 idle 间隙，按会话滚动窗口计，剔除首次请求与压缩后首请求；命中率按 §7.2 各 provider 的 usage 字段映射度量。
- 首次请求（冷启动/压缩后）不计入稳态窗口。
- 压缩不引入额外缓存写入（走 fork 共享前缀 = 命中，§7.6）。

### 7.1 前缀稳定性纪律（第一法则，provider 无关）

1. **系统提示会话内冻结**：仅构建一次，只在工具集变化时重建。
2. **工具表字节稳定**：注册表插入序固定（内建工具集按 §6.7.1 顺序 → 扩展 → MCP）；工具 schema **会话内序列化一次并缓存**，JSON key 顺序固定，防序列化抖动破缓存。
3. **消息不可变**：发送后禁止改动已存储的 assistant 消息；UI 回填一律克隆。
4. **用户上下文记忆化**：`<system-reminder>` 类注入字节稳定；currentDate 会话内固定。
5. **可变会话旗标门闩（latch）**：会话内影响请求字节的可变旗标首次确定后**锁定**（生产实例 = effort 追踪旗标 + embedder 锁定旗标；TTL 资格由 provider 能力模型 `TtlPolicy` 声明，非门闩承载），`/clear` 时重置、`/compact` 保留不清（005 修订 2026-09-12 随 190：保留则指纹跨压缩保真，清则哈希翻回空集、对压缩前基线误归因 LatchFlipped）。

> 注：对全自动前缀缓存（DeepSeek/OpenAI），前缀纪律是从 token 0 精确匹配的**硬前提**——任何前缀字节变化即整链 miss，无断点回看兜底（对比 Anthropic 的 20 块回看）。因此 §7.1 对 v1 首要的 DeepSeek 重要性不降反升。

### 7.2 Provider 缓存能力模型（先于实现）

核心循环只依赖此能力模型，不感知厂商差异；实现顺序 **DeepSeek → OpenAI/兼容 → Anthropic**。

| capability | DeepSeek（v1 首要） | OpenAI / 兼容 | Anthropic（最后） |
| --- | --- | --- | --- |
| controlMethod | automatic | automatic | explicit |
| 启用方式 | 默认开，无控制 API | 默认开，无控制 API | 显式 `cache_control` / 自动 |
| 最小可缓存 | 64 tok | 1024 tok | 1024 tok（Opus4.8/Sonnet5） |
| TTL | 无固定，闲置数小时-数天清除 | 内存 5-10min（≤1h）/ 24h（gpt-5.x/4.1） | 5min（ephemeral）/ 1h |
| 命中成本 | ~2%（flash）/ ~0.8%（pro） | gpt-5 系 10%、4.1 系 25%、4o 50% | 10% 基础输入价 |
| 写缓存成本 | 无 | 无 | 基础价 +25% |
| 命中规则 | 从 token 0 精确全匹配（best-effort） | 精确前缀，tools/images 须一致 | 断点前缀精确匹配 + 20 块回看 |
| 预热 | 无能力 | 无能力 | `max_tokens:0` 预热 |
| 度量字段 | `prompt_cache_hit/miss_tokens` | `cached_tokens` | `cache_read/creation_input_tokens` |
| 特殊点 | 请求边界持久化 + 固定 token 间隔；1M 上下文 | `prompt_cache_key` 路由、命中计 TPM | ≤4 断点、thinking 缓存规则、门闩 |

```
controlMethod: explicit | automatic        # DeepSeek/OpenAI=automatic, Anthropic=explicit
minCacheableTokens: u32                   # 64 / 1024 / 1024
ttlPolicies: [none] / [in_memory, 24h] / [5m, 1h]
warmUpSupported: bool                     # Anthropic=true, 其余 false
usageFieldMapping: {read, creation, ...}
invalidationCauses: [...]                 # 归因诊断用
```

### 7.3 DeepSeek 适配器（v1 首要）

- 全自动缓存：无需任何 `cache_control`；服务端在请求边界（输入末尾/输出末尾）与固定 token 间隔处持久化前缀单元。
- shadow 侧唯一职责：**维持从 token 0 起的字节稳定前缀**（§7.1 全条款）。前缀一旦变化，无回看兜底，整链 miss。
- 度量：`usage.prompt_cache_hit_tokens` / `prompt_cache_miss_tokens`；best-effort，不保证 100% 命中，但稳定前缀下 token 加权命中率可稳定 >99%。
- 无需预热（无预热 API）；闲置数小时-数天自动清除，无需续命。
- 默认模型：`deepseek-v4-flash`（可配 `deepseek-v4-pro`）；1M 上下文、384K 输出上限。

### 7.4 OpenAI / OpenAI 兼容适配器

- **传输 = OpenAI Chat Completions（`/chat/completions`）**；**不支持 Responses API（`/v1/responses`，§1.3）**。缓存参数（`prompt_cache_key` / `prompt_cache_retention`）经 `chat.completions.create` 传入。
- 全自动缓存，精确前缀；静态内容在前、可变内容在后；tools/images 逐字节一致。
- 最小可缓存 1024 tok；若前缀不足，把「项目 digest + 项目配置」并入凑足，**绝不为凑数而塞易变内容**。
- **TTL 处理**：默认内存 5-10min（≤1h）是三厂商中最脆的窗口 → 显式 `prompt_cache_retention: "24h"` 随 OpenAI 兼容请求发送；严格校验端点以 400 点名拒绝某注入参数时，运行时记录（端点，模型）能力并剥离该参数变形重试（2026-10-15 修订：零配置端点容错，取代 2026-09-25「一律发送」定案——该无条件形态在生产严格网关上逐请求 400；宽容端点零影响）；idle 续命策略退役（无实现无测试，随评审 PR-7 撤销）。
- 路由：`prompt_cache_key`（clamp 到 64 字符，对齐 pi）钉住同一副本，降低溢出 miss；注意命中计 TPM 限流。
- 度量：`usage.prompt_tokens_details.cached_tokens`。

### 7.5 Anthropic 适配器（最后接入，最复杂）

- 显式断点布局（利用 ≤4 断点预算）：
  - **断点 1 · 静态核心**：`system` 前部（身份头不缓存 + 核心指令），TTL 用 1h（写仅首轮一次，对冲 5min 过期）。
  - **断点 2 · 工具表**：让 system 断点覆盖工具（tools 紧随 system 在 wire 上）省断点；实现验证后定（或退化为「最后一个工具 `cache_control`」，pi 三断点同款）。
  - **断点 3 · 会话尾**：每请求至多一个消息级 marker，落最后一条消息末块；`skipCacheWrite` 时不放消息级 marker；**永不落在 thinking 块**。
- 每轮 marker 前移 → 20 块回看窗口内必然命中（每轮新增块数远小于 20）。
- 最小可缓存 1024 tok（`claude-opus-4-8` / `claude-sonnet-5`）。
- 预热：`max_tokens:0` 预热静态前缀（断点打共享前缀末，非占位 user 消息）；**预热请求与后续请求的 thinking / effort 配置必须一致**。
- 门闩纪律（§7.1.5）在本适配器是缓存命中的必要条件。
- 度量：`cache_read/creation_input_tokens`。

### 7.6 压缩（compaction）—— 缓存友好设计（provider 无关）

**压缩是一等公民轮次**（对齐 codex）：压缩以带独立 turn_id 的轮次运行，触发 **PreCompact / PostCompact hooks**（§6.2 的 hooks 事件含此二者）；摘要上限 20k tokens；`InitialContextInjection` 语义——压缩前/手动压缩用 DoNotInject（下轮全量重建初始上下文），轮中压缩用 BeforeLastUserMessage（初始上下文注入到最后一条真实 user 消息之上）；带压缩分析事件（strategy/trigger/reason/phase）供诊断（§7.7）。

1. **预算模型**（对齐 claude-code 常量）：
   - `effectiveWindow = model.contextWindow − reservedForSummary(≤20k)`
   - `autocompactThreshold = effectiveWindow − 13k`
   - 输出预留 4k 安全余量（对齐 pi）。
2. **session-memory 优先**：先尝试基于磁盘 `summary.md` 的 session-memory 压缩（保留 ≥10k tok / ≥5 条消息），不行再全量压缩。
3. **全量压缩 = 缓存命中**：摘要由 **fork 子代理生成，复用父会话完全相同的 system+tools+前缀** → 摘要请求本身是缓存命中；用 `skipCacheWrite` 等价物让摘要调用不留自己的尾。
4. **压缩后缓存基线重置**：`notifyCompaction` 等价物，避免合法降幅被误报为破缓存。
5. **反污染**：一切一次性内部请求（内部检索、一次性摘要）显式禁用缓存写，防止污染主缓存命名空间。
6. **压缩后文件状态保留**（对齐《驾驭工程》 ch10）：压缩后的新上下文保留已读/已改文件清单，模型无需重新探测文件系统。
7. **微压缩（micro-compaction，对齐《驾驭工程》 ch11）**：全量压缩之外的精准修剪，不调 LLM：
   - **时间基微压缩**：距上次助手消息超过阈值 → 将旧 `tool_result` 内容替换为占位文本（预期破缓存，因缓存已过期）。
   - **cache_edits 服务端修剪**（provider 能力允许时，Anthropic）：发送 `cache_edits` 删除指令，**保持缓存前缀完整**。
   - **API Context Management**（provider 能力允许时）：声明式策略由 API 层自动执行。
   - 触发优先级：时间基最先并短路 → cache_edits → API 层。

### 7.7 命中率度量与诊断（把 >99% 变成可测）

- **定义**：稳态命中率 = 缓存读 token / 输入总 token，按会话滚动窗口计，剔除首请求与压缩后首请求；各 provider 字段映射见 §7.2。
- **逐轮诊断**（pi `cache-stats` + claude-code `promptCacheBreakDetection` 合体）：每轮记录缓存读写；**破缓存即告警**：命中跌 >5% 且绝对跌 ≥ 2000 tok，归因到（系统提示变 / 工具变 / 模型变 / 门闩翻转 / TTL 过期 / idle 间隙 / 服务端）；`/status`、`--debug`、opt-in 遥测可见。
- **CI 守卫**：录制转录 + mock provider，断言 (i) 请求构造符合该 provider 缓存规范（DeepSeek：前缀字节一致；Anthropic：cache_control 落点正确）(ii) 跨轮 wire 前缀字节一致 (iii) 稳态命中率 ≥ 99%——使「>99%」成为回归测试而非信仰。

### 7.8 Provider 错误处理与可靠性

- **限流（429 / 503）**：指数退避 + 抖动重试，重试次数上限（常数入 HLD）；对命中计 TPM 的场景（OpenAI，§7.4）预留配额预算。
- **网络错误**：超时/中断的可重试请求（幂等语义）自动重试；工具写操作（Edit/Write）遵循可重放语义或在重试前校验目标状态。
- **provider 宕机**：熔断——连续失败达阈值后暂停该 provider 并向上层报错；支持配置层 provider 切换（§9.2）。
- **诊断**：错误进入会话事件流（§11.2 事件模型），`--debug` 可见重试/退避轨迹。
- 边界：具体退避常数、熔断阈值、超时预算属 HLD；PRD 只定可靠性目标——默认本地直连下，单次 provider 失败不应导致会话崩溃，应可重试或明确报错。

### 7.9 Provider 生态与认证

> 对齐 pi `providers.md` / `custom-provider.md` 的 provider 生态分析与 codex 的 network proxy spec。v1 以 API-key 为基线；OAuth 订阅与自定义 provider 扩展进 roadmap。〔2026-10-18 修订：网络代理移出 roadmap——合约 234 已实现全局代理，见下条〕

- **API-key provider（v1 基线）**：DeepSeek（首要）/ OpenAI 兼容走 API key；凭据两来源——环境变量 / auth 文件〔2026-09-25 修订：原第三来源 keyring 随评审 PR-1 退役（实现零安装点），OS keyring 保留为下方 OAuth 订阅类（roadmap）的凭据落点〕。
- **OAuth 订阅类 provider（roadmap）**：Claude Pro/Max、ChatGPT、GitHub Copilot、xAI、OpenRouter 等订阅经 OAuth 登录（对齐 pi `/login` / `/logout`）；token 自动刷新；凭据入 keyring。
- **自定义 provider 扩展（roadmap，对齐 pi `registerProvider`）**：Lua 注册自定义 provider——代理路由 / 自托管端点 / OAuth-SSO / 自定义流式 API。
- **Provider 解析顺序**：显式指定 > 环境变量 > 全局配置 > 项目配置 > 默认（对齐 pi resolution order）〔2026-09-25 修订：原「模型目录（catalog）可刷新并**离线缓存**」随评审 PR-3 退役——该面在实现中为零入口死面〕。
- **网络代理**〔2026-10-18 修订：已实现，合约 234 / REQ-SHADOW-046〕：全局 `[proxy] url` + `HTTP(S)_PROXY` / `ALL_PROXY` 环境变量，覆盖 HTTP/HTTPS CONNECT 与 SOCKS5（`socks5` / `socks5h`）；配置 > 环境 > 直连，代理不可用报错不回退；回环默认直连；凭据支持 URL 内嵌 / `${VAR}` / `vault://` 三源；只作用于 shadow 自身进程，不下发子进程；企业 MITM 根证书仍为 roadmap。
- **上游 API 变更跟踪**：见 §13.5。

---

## 8. 扩展体系

### 8.1 Lua 运行时

| 项 | 规格 |
| --- | --- |
| 运行时 | Lua 5.4 + mlua（沙箱化） |
| 入口 | 脚本以 `shadow.*` 模块为主入口（注册工具/命令/hooks） |
| 安全边界 | `shadow.*` 是脚本访问系统的**唯一白名单入口**；脚本不可直呼任意系统 API/C API |
| 生命周期 | 沙箱实例可按需重建（热加载时，§9.3） |
| 扩展点 | 工具（自定义 Tool）+ 命令（Slash command）+ hooks |

### 8.2 跨平台标准库（stdlib）

**目标**：脚本零平台特定依赖；同一脚本三平台行为一致（CI 三平台跑同一测试集）。

| 模块 | 能力 |
| --- | --- |
| `shadow.fs` | 读写/追加/遍历/stat/exists/mkdir/remove/rename/copy |
| `shadow.path` | join/dirname/basename/ext/normalize/absolute/relative |
| `shadow.process` | run(捕获)/run_stream/spawn/kill/exit code/信号/超时，跨平台统一 cmd-vs-sh 抽象 |
| `shadow.http` | get/post/request/headers/body/json/TLS/重定向/超时 |
| `shadow.json` | parse/stringify/encode |
| `shadow.regex` | match/find_all/replace/split/捕获组 |
| `shadow.glob` | 通配匹配/find by pattern |
| `shadow.time` | 时间戳/格式化/解析/duration/sleep |
| `shadow.env` | 环境变量 get/set/list、home/temp、平台只读信息 |
| `shadow.terminal` | 与父 TUI 桥接：print/status/confirm/ask——脚本 ↔ 界面唯一通道 |
| `shadow.hashing` | sha256/sha1/md5/hmac、hex/base64 |
| `shadow.strings` | 模板/trim/split/大小写/slug/escape |
| `shadow.compression` | gzip/zlib（日志轮转等场景） |
| `shadow.os` | 平台抽象：is_linux/is_macos/is_windows、默认 shell、路径分隔符 |

**硬约束**：
- 平台一致性保证：同一脚本三平台行为一致，CI 三平台跑同一测试集。
- 安全边界：`shadow.*` 唯一白名单入口。

### 8.3 Skills（Agent Skills 规范）

- **格式**：`.shadow/skills/<name>/SKILL.md`；frontmatter 现行解析字段集：`name` / `description` / `when_to_use` / `version` / `allowed-tools` / `paths` / `user-invocable` / `disable-model-invocation`（`argument-hint` / `arguments` / `model` / `context` / `agent` / `effort` / `shell` / `hooks` 为预留未解析，2026-09-21 注记）。
- **发现**：项目级 `.shadow/skills/`（从 cwd 到 git root）+ 全局 `~/.shadow/skills/`；同名 skill 项目层整体胜出（含门控：项目 `disable-model-invocation` 锁住全局同名）；发现失败（不可读文件/目录、未受信跳过）一律可观测。
- **清单**（2026-09-21 修订，171 定案 pi 形）：`<available_skills>` 清单作为静态 system prompt 快照层，行形态 `- {name}: {description} (when to use: …; version: …; load: {SKILL.md 路径})` 缺席段省略——模型拿到可解析的读入路径；启动装配发现一次，会话中期磁盘变更下会话生效。
- **调用**：`/skill-name` 显式 + 清单 description 供模型按需触发；`user-invocable` 与 `disable-model-invocation` 双门控。
- **条件 skill**：`paths`（gitignore 式子集：裸前缀 + `**` 递归跨分量 glob，单 `*` 锁单目录分量；前导 `/` 按根相对归一、平台分隔符归一；点路径不作证据盲区、`.git` 元数据剪枝、gitignore 忽略文件不作证据；无效 glob 拒绝于解析；不支持 `!` 否定与大小写折叠）使 skill 成为条件式——受信项目装配时一次走树，文件匹配才激活（2026-09-21 接线；同名解析在激活过滤之后：未激活的条件影子不锁全局同名 skill）。
- **allowed-tools**：**仅解析、声明性**（contract 234，2026-10-23 定夺撤回执行期强制）。历史：017 定为咨询性文本 → 217 建成激活边界并在 core 编排单点过滤 → 234 整体撤除。撤除依据为四条实测缺陷：①执行期收窄而发给模型的 tool schema/系统提示不收窄，模型被告知去用后被拒；②无解除路径（`clear` 零生产调用方、无 `/skill off`），一次激活收窄整个会话；③空白名单=`allows()` 视为不收窄，读一个 advisory skill 即可静默解除另一 skill 的约束；④单槽覆盖使约束随阅读顺序漂移，而多 skill 的并集/交集语义 217 明确延后未定义。移除后无待合并的白名单，故**多 skill 可同时激活**（记为名字集合，无准入效果）。子代理工具面（`SubagentSpec.allowed_tools`/`disallowed_tools`，018）是构建期注册表过滤，属独立机制，**仍然强制**。详见 `.agent-spec/archive/specs/shadow-234-retire-skill-allowed-tools-enforcement.spec.md`。
- 附带脚本可为 Lua（与 8.1/8.2 贯通）。

### 8.4 Agents（子代理 / 角色定义）

- **格式**：`.shadow/agents/*.md`，frontmatter：`name`（必填）/ `description`（必填，兼作 whenToUse）/ `tools` / `disallowedTools` / `permissionMode` / `maxTurns` / `initialPrompt` / `mcpServers`；正文为 system prompt（同时写 `initialPrompt` 时以其为准；2026-09-22 接线定案——`model`/`memory`/`isolation`/`effort`/`skills`/`hooks` 六键声明后从未接线，已从格式摘除，解析期报错不再静默）。
  - 注意：**无 `temperature` 字段**（对齐 claude-code 事实，模型不暴露该参数）。
- **优先级**：`built-in > plugin > project > user > flag > managed`（同名后者生效；2026-09-12 层序定案=项目级优先于全局，与 skills/lua/config 合并序同向）。
- **兜底**：无——2026-09-22 定案摘除 `shadow.toml` 轻量定义承诺（从未有生产接线，且 toml 装不了正文身份层）；定义唯一入口为分层 `.shadow/agents/` 目录（全局 `~/.shadow/agents/` + 项目 `.shadow/agents/`）。
- **spawn**：`Task` 工具按名 spawn，过滤 `mcpServers`。

### 8.5 跨会话记忆（对齐 claude-code auto-memory / auto-dream）

> **明确排除向量记忆召回**：不引入 embedding、向量库、语义检索；即使 roadmap 也不考虑。召回一律结构化。

- **目录**：`<project_root>/.shadow/memory/`（记忆随项目走）。
- **索引**：`MEMORY.md`（无 frontmatter，≤200 行 / 25KB，每行 `<topic-name> — one-line hook`，名字只出现一次；索引行由主题文件 frontmatter 的 `description` 重建，手改行不生效，要改条目就改该文件的 `description`）。
- **主题文件**：每记忆一 markdown，YAML frontmatter：`name` / `description` / `type`；type 四类：`user` / `feedback` / `project` / `reference`，预留 `diary` 扩展位；`feedback`/`project` 用 `**Why:**` / `**How to apply:**` 结构。
- **自动写入**：会话查询循环结束时，fork 一个受限子代理（只允许读写记忆目录）自动沉淀纠错/偏好/技术决策。
- **召回（无向量）**：`MEMORY.md` 索引常驻 system prompt + **grep 检索**（`grep -rn "<term>" <memoryDir> --include="*.md"`）+ **LLM 侧查询选择**主题文件（扫描上限 200 文件、每轮 ≤5 个、每文件 ≤200 行/4KB，带时间戳与 stale 提示）。
- **dream 收敛**：`/dream` 手动 + 会话结束空闲时自动双触发；四阶段：Orient（读索引+扫文件）→ Gather（收集会话日志与漂移）→ Consolidate（合并、相对→绝对日期、删矛盾）→ Prune（压回索引上限）；`.consolidate-lock` 防并发。

### 8.6 插件

- **清单**：`plugin.json`（`name`/`version`/`description`/`dependencies`/`hooks`/`commands`/`agents`/`skills`/`mcpServers`/`settings` 白名单键）。
- **命名空间**：插件内命令/skill/agent 以 `plugin:<name>:<cmd>` 命名，防冲突。
- **发现**：项目级 + 全局 + marketplace 分发（roadmap）。
- **重载**：`/reload` 统一（§9.3）。

---

## 9. 配置与热加载

### 9.1 配置层级与安全隔离

**合并优先级（逐层覆盖）**：

```
默认 → 托管/策略 → 全局(~/.shadow/) → 项目(.shadow/) → 本地(.shadow.local/) → 环境变量
```

- **安全敏感键白名单**（**禁止项目层覆盖**，仅全局/环境可设）：provider API key、遥测开关、审计开关、沙箱强制、`autoMode` 分类器等 RCE 风险键。
- 本地层（`.shadow.local/`）因 gitignored 视为可信，可覆盖安全键；项目层永远不可（防「打开别人的仓库就泄露 key」）。
- 对齐 claude-code 信任门控：项目层显式排除 RCE 风险键；**ConfigChange hook 可 veto**（返回 exit 2 → 变更不生效）。

### 9.2 配置格式

- 主文件 **`shadow.toml`**（TOML：Rust 生态默认、注释友好、人类可读），可选拆分。
- 覆盖范围：权限规则、插件、skills、agents、provider 设置、hooks、模式、沙箱、遥测。

### 9.3 热加载语义

- **触发**：文件监听自动重载（watch 项目 `.shadow/` 与全局配置目录）+ 手动 `/reload` **双触发**。
- **作用域**：
  - 热加载：skills / agents / hooks / slash-commands / 插件（Lua 沙箱可重建）。
  - 即时生效：`shadow.toml` 权限类键、`settings.env` 与凭据缓存。
  - 要求重启：provider key 等安全键、沙箱初始化。
- **进行中的工作**：正在运行的子代理**不打断**（旧定义跑完），下次 spawn 用新定义；已注入的 skill 描述**下一轮生效**（增量宣告）。
- **缓存联动**：工具集/系统提示变化 → 前缀变更导致缓存失效（DeepSeek/OpenAI 整链 miss；Anthropic 断点后整链失效）→ 重载后**自动重建缓存前缀**；仅 Anthropic 触发后台预热（`max_tokens:0`），并提示「工具集已变更，缓存已重建」。
- **变更摘要**：`/reload` 输出新增/修改/删除的 skill / agent / 插件数量。
- **watch 参数**：settings `depth:0`、1s 稳定阈值；skills/agents `depth:2`、**300ms 防抖**；避免 Bun/Node 已知死锁——Rust 侧用 notify crate，必要时轮询兜底。

### 9.4 Feature Flags（未发布功能管线）

- 内建 feature flag 系统管理未发布/实验功能（对齐《驾驭工程》 ch23）：flag 经**构建期死代码消除**与**运行期开关**两级门控。
- flag 清单、默认值、过期机制；`/experimental` 类命令浏览与开关。
- 与配置分层（§9.1）与热加载（§9.3）联动；flag 翻转属「会话内可变旗标」→ **门闩纪律**（§7.1.5）。

---

## 10. 远程控制架构

### 10.1 拓扑与协议

- **单二进制**，本地优先：默认本地直连；`shadow serve` 暴露 WS 端口供远程连接。
- **协议**：WebSocket + JSON（双向、流式友好、浏览器可直接连）。
- **SDK**：见 §11 双轨设计——进程内 Rust 库（`shadow-core` API）+ 进程外协议客户端（`shadow rpc` / WS）；交付协议规范文档 + Rust 客户端 + conformance 套件。

### 10.2 客户端形态

| 客户端 | v1 状态 |
| --- | --- |
| 内建 Web UI（`shadow serve` 托管，手机/平板浏览器直连） | v1 |
| CLI 远程模式（本地 CLI 连接远程 serve） | v1 |
| SDK / API（第三方按协议实现） | v1 |
| IDE 集成（app-server JSON-RPC，对齐 codex） | roadmap |
| 原生移动 App | roadmap |

### 10.3 远程环境操作

- **v1**：内建 SSH 客户端，连远端主机执行/读写，**远端零安装**。
- **roadmap**：反向穿透轻量 agent（内网/NAT 穿透，企业场景）。

### 10.4 认证与审计

- **v1**：本地 token 认证（启动时生成/配置，WS 握手校验）；基础审计日志（复用会话 JSONL：每条工具调用/消息/决策记录，支持导出）。
- **roadmap**：SSO / RBAC / 集中策略 / 审计 dashboard。

---

## 11. SDK 设计

> SDK 是三大功能支柱之一（cli / sdk / remote control）。SDK 与 Remote Control（§10）共享同一协议层：一处设计，两处复用。

### 11.1 消费形态（双轨）

- **(A) 进程内 Rust 库**：`shadow-core` crate 公开 `AgentHarness` / `Session` / `ToolRegistry` / `HookRegistry` / 类型化事件流 API，Rust 应用直接嵌入 agent 循环（对齐 pi `AgentHarness`）。
- **(B) 进程外协议客户端**：`shadow rpc`（JSON-RPC over stdio，本地嵌入）+ `shadow serve`（WS，远程，§10）驱动同一 harness；协议规范文档为最小交付，任意语言对照实现；Rust 官方客户端 crate 为参考实现（对齐 codex TS/Python SDK 模式）。
- A 服务深度嵌入的 Rust 用户；B 是语言无关的通用面，也是 Remote Control 的同一协议。

### 11.2 统一事件模型与控制面

- core 输出**类型化事件流**：`turn_started` / `text_delta` / `tool_call` / `tool_result` / `permission_request` / `compaction` / `memory_updated` / `subagent_*`；TUI / headless / 远程 / SDK **共享同一事件模型**——是 §5.1「TUI 是 core 状态投影」的延伸，直接服务 §14.1 确定性测试。
- **控制面**：`start` / `inject` / `cancel` / `steer`（对齐 codex `TurnInput::SteerSubmission`）/ 审批回调（SDK 应用可实现自定义审批 UI）/ 权限与 hook 注入 / 子会话 fork（§6.1 会话树）。

### 11.3 交付物

- **协议规范文档**：WS / JSON-RPC 的事件与控制契约（§10.1 协议的超集）。
- **Rust 官方客户端 crate**：参考实现。
- **语言无关 conformance 测试套件**：跑同一组协议用例，保证任何语言客户端行为一致——「协议即 SDK」可信度的保障。
- SDK 示例与文档。

### 11.4 语言覆盖

- 官方仅维护 **Rust** 客户端。
- Python / TypeScript：**社区主导**（官方提供协议规范 + conformance 套件，社区实现），符合轻量原则；社区需求明确后才进官方 roadmap。

---

## 12. 安全模型

### 12.1 权限模型

- **三层结构**（对齐 codex exec policy）：① 显式规则层——`.rules` 规则文件（命令前缀 allow/deny、网络端点规则，随配置分层）；② **启发式分类层**——未显式匹配的命令经危险命令检测（safe / dangerous / unknown，含大型 banned 前缀清单）兜底；③ **审批策略层**——`AskForApproval` 粒度化（never / ask / granular{sandbox, rules}）。
- **运行时规则修订**：批准后可把命令前缀/网络端点追加进会话内 allowlist（对齐 codex `blocking_append_allow_prefix_rule`），减少重复询问。
- 危险操作（删除、写敏感路径、网络外发、执行未知命令）默认 ask。
- 与模式系统联动：plan 模式只读；auto-accept 自动接受；read-only 用权限配置表达。
- 权限规则支持全局/项目配置 + 规则文件热加载。

### 12.2 沙箱

- **可配置**：默认本地子进程直连（性能优先，对齐 claude-code）；企业/远程场景可启用沙箱（对齐 codex）。
- **Linux**：bwrap / 容器 / seccomp 落地。
- **macOS / Windows**：seatbelt 等进 roadmap（非 v1）。
- **工具执行隔离路由**（对齐 pi containerization 双模式）：(a) 整个进程置于隔离环境（容器/VM）；(b) **host 进程 + 工具执行路由到隔离环境**（micro-VM/容器，如 pi Gondolin 模式）——企业/远程场景适用。
- **沙箱即边界立场**：默认本地直连（性能优先），但提供可配置的 **OS/容器级隔离边界**；**不提供**「看似安全实则依赖宿主」的部分沙箱（对齐 pi security 立场）。
- `--approve` / `--no-approve`：一次性信任覆盖标志（对齐 pi，§12.5 projectTrust）。

### 12.3 Lua 安全边界

- `shadow.*` 唯一白名单入口；脚本不可直呼系统 API。
- 沙箱资源限制（内存/超时/嵌套深度）。
- 插件来源可信度分级（项目级=半可信，仅白名单工具；全局=可信）。

### 12.4 远程安全

- WS 走 TLS（`--tls` 或反代）；token 认证强制；审计日志。
- SSH 使用系统密钥/agent 转发，不落盘口令。

### 12.5 配置信任门控

- 安全键白名单禁止项目层覆盖（§9.1）。
- 项目配置未信任前不读取敏感内容（对齐 pi 的 projectTrust 语义）。

### 12.6 遥测与隐私

- **默认零遥测**，完全本地，无任何默认网络外发。
- **opt-in 崩溃报告**：明文脱敏，用户明确同意才发送。
- 提供商密钥不落明文配置文件，不写入会话日志〔2026-09-25 修订：原「经 **OS 密钥链 / keyring** 存储（对齐 codex `auth_keyring`）」随评审 PR-1 退役；keyring 保留为 OAuth 订阅类（roadmap）的凭据落点〕。

### 12.7 提示注入防御（Prompt Injection Defense）

> 对齐《驾驭工程》 ch17b。Agent 的最大独特安全威胁：外部内容（MCP 返回值 / 用户文件 / 网络数据）可劫持 agent 执行任意代码。采用**纵深防御**（七层思想），无单层完美，多层叠加。

1. **字符级清洗**：外部输入经 Unicode 清洗——Tag 字符（U+E0000-U+E007F）、格式控制字符（U+200B-U+200F）、方向性字符（U+202A-U+202E）等不可见字符剥离（对齐 HackerOne #3086545 修复）。
2. **外部内容与内部指令隔离**：外部读取的文件 / MCP 结果 / 网页内容包装为「数据」而非「指令」边界（system-reminder 语义隔离），显式标记来源。
3. **工具输出防劫持**：`bash`/`read`/`grep` 等读取不可信来源时，输出以数据块注入，不混入指令。
4. **权限闸门**：即使被注入，危险操作（外发/写/执行）仍受 §12.1 审批与 §12.2 沙箱约束——注入不能绕过权限。
5. **可观测**：可疑内容（隐藏字符、指令模式）进会话事件流（§11.2），`--debug` 可见。
6. **MCP 信任分级**：MCP server 来源可信度分级（§8.6 插件分级同构）；不可信 server 返回内容强制清洗。

---

## 13. 非功能需求

### 13.1 性能（v1 验收指标）

| 指标 | 目标 | 状态 |
| --- | --- | --- |
| 冷启动到可交互 | < 300ms | 硬性 |
| 稳态内存 | ≤ 60MB | 硬性 |
| 每请求框架开销（不含模型网络） | < 20ms | 硬性 |
| 静态二进制体积 | 不设硬性门槛（尽力 < 30MB） | 宽松（体积放宽决策） |
| **稳态缓存命中率** | **≥ 99%**（§7.0） | **硬性** |

> **测量协议与基准环境**：基准 = 主流 M-series Mac / 同代 x86（具体机型入 HLD）；冷启动 = 进程启动至 TUI 首帧可交互；稳态内存 = 会话稳态 RSS（空闲与工作稳态同判；测量协议=shadow-233 profile soak，`/proc` / `ps` 口径）；框架开销 = mock provider 下单请求除模型网络外的框架处理耗时；缓存命中率 = §7.0 口径（按 §7.2 usage 字段映射）。

### 13.2 多平台

- linux / macOS / windows 三平台同源单二进制。
- 三平台 CI：编译 + 单元 + 集成 + 缓存守卫 + stdlib 一致性测试。

### 13.3 可观测性

- `/status`：会话统计、token 用量、缓存命中率、延迟分位。
- `--debug`：请求/响应、缓存诊断、热加载事件。
- 日志：结构化、无敏感信息。

### 13.4 隐私与合规

- 见 §12.6；零遥测为默认，崩溃报告 opt-in。

### 13.5 契约稳定性与上游兼容性

> 对齐 claude-code `runtime-baseline.md`（External Contract Freeze）与 `upstream-compatibility.md`。

- **外部契约冻结（External Contract Freeze）**：v1 发布后以下面保持稳定——CLI 标志 / 命令语义 / 退出行为；SDK 类型面（§11）；会话 JSONL 格式（§6.1）；配置 schema（§9.2）；权限流程语义（§12.1）；MCP 配置格式。破坏性变更须**版本化 + 自动迁移**，禁止静默替换。
- **会话格式版本化**：JSONL 头带版本字段，加载时自动迁移（§6.1，对齐 pi session-format）。
- **上游兼容性基线（Upstream Compatibility）**：固定 provider SDK / API 版本；跟踪 DeepSeek / OpenAI / Anthropic API 变更，映射到 owner 模块，port 适用行为并测试；有意排除项记录（对齐 claude-code compat review）。
- **契约回归**：协议 conformance（§11.3）扩展为「外部契约回归」——CLI/SDK/格式/权限语义变更前跑兼容快照。

---

## 14. 测试策略

### 14.1 分层前提

- core（无 UI 状态机/agent 逻辑）与 view（ratatui 渲染层）严格分离；TUI 只是 core 状态的一个投影 → 所有业务逻辑可脱离 UI 测试。
- 确定性会话：mock provider / 录制 LLM 转录集喂给 core，测试无网络、可复现。

### 14.2 TUI 三层测试（CLI 状态下如何测 TUI）

| 层 | 手段 | 覆盖 |
| --- | --- | --- |
| 1 | **虚拟终端 golden 测试**：ratatui `TestBackend` 无终端环境每帧渲染进内存 buffer，字符级快照断言（渲染中/工具卡片/确认对话框），快照入库 + CI diff | 渲染正确性 |
| 2 | **PTY 端到端**：pseudo-terminal spawn 真实二进制，喂按键（expectrl），抓取 ANSI 字节流断言关键输出序列 | 真实渲染管线 |
| 3 | **headless 模式**：`shadow run "<prompt>" [--json]` 一次性非交互 + 结构化输出——既是测试逃生口（core 全测），又是产品功能（脚本化调用，铺垫 SDK） | core 全量 |

- **终端矩阵**：TERM 变体、0x0/极窄宽度、**CJK 宽字符**（中文用户刚需）、`NO_COLOR`、256/truecolor、无障碍 a11y 快照；**环境适配与降级用例**（非 TTY 管道 / SSH 断开 / tmux 分离重附 / TERM=dumb / Windows 终端）见 §6.8，纳入 PTY 与集成测试。

### 14.3 缓存 CI 守卫（§7.7）

- mock provider + 录制转录：
  1. 按 provider 差异断言：DeepSeek 自动缓存验证前缀字节一致；Anthropic 验证 cache_control 落点正确；
  2. 稳态命中率 ≥ 99%（§7.7 口径）。

### 14.4 扩展测试

- Lua stdlib 三平台一致性：三平台跑同一测试集。
- 热加载：改 skill/agent/插件文件 → 断言增量宣告与沙箱重建、进行中工作不打断、缓存重建触发。
- hooks：四类命令触发、`pre_tool_use` 阻断/改写、`continueOnBlock`、`async`/`asyncrewake`、失败语义（FailedContinue / FailedAbort）。
- skills/agents 解析：frontmatter 边界、优先级、同名覆盖诊断。

### 14.5 质量红线

- 零警告零错误；不通过放宽 lint 标准掩盖问题；不把任何警告当「既有问题」忽略。

### 14.6 工具系统测试

- **并行准入**：只读工具并行 + 写工具串行的门控断言（mock 多工具并发，验证 `isConcurrencySafe` 生效）。
- **结果预算**：单结果超 50K 字符自动落盘 + 路径预览；每轮聚合超 200K 触发降级。
- **保序回填**：并行结果按原始调用顺序回填。
- **取消/超时**：`interruptBehavior` cancel / block 行为；超时中止并回填错误。

---

## 15. 路线图

> 里程碑按 **solo 保守排期**（默认；Q29 构建资源待定，见 §17）。对外一个 v1，内部 M1→M4 每步独立验收。

| 阶段 | 内容 | 相对周期（参考） |
| --- | --- | --- |
| **M1 · 核心循环** | Rust 工程骨架 / core / TUI 框架 / 权限 / 会话 JSONL（会话树）/ **DeepSeek provider** / 上下文预算 / shadow.toml / 模式系统 / headless + rpc | 0-6 周 |
| **M2 · 扩展层** | MCP 客户端（3 传输）/ hooks / slash commands / Lua + stdlib / skills / agents / 配置热加载 / 缓存诊断 / **OpenAI/兼容 适配器（Chat Completions）** / **SDK：协议规范 + Rust 客户端 + conformance 套件** | 6-14 周 |
| **M3 · 智能层** | auto-memory + auto-dream / 嵌套子代理 / 上下文压缩完整化 / 缓存 CI 守卫 / **Anthropic 适配器（显式断点 + 预热，最后接入）** | 14-20 周 |
| **M4 · 远程与企业** | serve + WS + Web UI / SSH 远程 / token 认证 / 审计 / Linux 沙箱 | 20-26 周 |
| **远期 roadmap** | IDE 集成（app-server JSON-RPC，对齐 codex）· 并行子代理扇出 · 反向穿透 agent · 原生移动 App · SSO/RBAC · Git 集成 · 插件 marketplace 分发 · L10n · macOS/Windows 沙箱强化 | 26 周+ |

> 排期假设：默认 solo 全栈，周数为乐观估计；团队扩容可压缩，最终以 HLD 排期为准。

**明确不列入 roadmap**：向量记忆召回（§1.3 / §8.5）。

---

## 16. 验收标准

### 16.1 硬性指标

| 指标 | 验收线 |
| --- | --- |
| 冷启动 | < 300ms |
| 稳态内存 | ≤ 60MB |
| 每请求框架开销 | < 20ms |
| **稳态缓存命中率** | **≥ 99%**（定义见 §7.0） |
| 零警告零错误 | 构建 + 全部测试 + CI 通过 |

> 各项硬指标的测量协议与基准环境见 §13.1。

### 16.2 每里程碑验收

- **M1**：TUI 可完成一次「读文件→改文件→验证」循环；`shadow run --json` 输出结构化；会话可 resume；权限/模式按配置生效；**缓存前缀字节一致（DeepSeek 自动缓存命中路径验证通过）**。
- **M2**：MCP 三传输可用；Lua 工具/hooks 三平台一致；skill 增量注入与条件 skill 生效；agents 优先级正确；热加载双触发 + 缓存重建。
- **M3**：auto-memory 会话自动沉淀 + `/dream` 收敛；嵌套子代理结果回主线；压缩后缓存命中（fork 共享）达标。
- **M4**：Web UI 远程驱动会话；SSH 远端执行；token 认证 + 审计日志可导出；Linux 沙箱启用后可限制越权。

---

## 17. 开放问题 / 待定项

| 编号 | 事项 | 状态 |
| --- | --- | --- |
| Q29 | 成功度量 / 路线图视界 / 构建资源（solo 或团队） | **deferred**（须在 M1 结束前关闭；成功度量需含数据来源/采集方式） |
| O1 | Anthropic 适配器（M3 接入时）断点 2 取舍：system 断点覆盖工具 vs 最后一个工具显式 `cache_control` | 接入时验证后定 |
| O2 | `shadow.toml` 拆分策略与 schema 首版 | 进入实现前定 |
| O3 | Lua stdlib 模块清单最终确认（当前按 §8.2 14 模块） | 进入实现前定 |
| O4 | 会话 JSONL 与审计日志的事件 schema 首版 | 进入实现前定 |
| O5 | Web UI 框架选型（serve 内建） | M4 前定 |
| O6 | OpenAI Responses API（`/v1/responses`）支持 | **当前明确排除**（§1.3），后续按需重议 |

---

## 附录 A · 决策记录（Rounds 1-6）

| # | 决策 | 结论 |
| --- | --- | --- |
| Q1 | 定位 | claude-code/codex 同级替代品；更轻/更快/更模块化 |
| Q2 | 用户 | 个人开发者（主）+ 团队/企业 |
| Q3 | 技术栈 | Rust 核心 + Lua 5.4（mlua）脚本扩展 |
| Q4 | Agent 循环 | 完全自研 LLM 循环 |
| Q5 | Remote control | 跨设备控制 + 无头远程 agent + 远程环境操作（三合一 → client-server） |
| Q6 | PRD 形态 | 中文、单文件 `doc/prd.md` |
| Q7 | v1 功能 | 除 Git 集成外全部 11 项（§6） |
| Q8 | Provider | **DeepSeek 首要（v1）→ OpenAI / OpenAI 兼容 → Anthropic（最后）**；能力抽象先于实现 |
| Q9/Q19 | Lua 边界 | 工具+命令+hooks；跨平台 stdlib；`shadow.*` 白名单 |
| Q10 | 拓扑/协议 | 单二进制；WS + JSON |
| Q11 | 远程操作 | SSH 先行；反向穿透 agent（roadmap） |
| Q12 | 企业 | 本地 token + 基础审计（v1）；SSO/RBAC（roadmap） |
| Q13 | NFR | 二进制体积放宽；其余指标保留 |
| Q14 | 沙箱 | 可配置（默认本地直连，可启用沙箱） |
| Q15 | 里程碑 | M1-M4 |
| Q16 | 记忆形态 | 结构化文件记忆；markdown（对齐 claude-code auto-memory/auto-dream） |
| Q17 | 子代理 | 嵌套子代理（v1）；并行扇出（roadmap） |
| Q18 | 远程客户端 | Web UI + SDK/API；原生 App（roadmap） |
| Q20 | SDK | 双轨（进程内 Rust 库 + 进程外协议客户端）；交付协议规范 + Rust 客户端 + conformance 套件（§11）；官方仅维护 Rust，Python/TS 社区主导 |
| Q21 | 许可 | Apache-2.0 |
| Q22 | 记忆细节 | dream 手动+自动双触发；四类 type + `diary` 扩展位 |
| Q23 | TUI | ratatui + 块状流式 + 英文 UI + 三层测试 |
| Q24 | MCP | stdio + streamable HTTP + SSE |
| Q25 | 配置格式 | TOML（`shadow.toml`） |
| Q26 | 会话存储 | JSONL 事件日志（v1）；**sqlite 已排除**（纯文件化，§1.3） |
| Q27 | 遥测 | 零遥测 + opt-in 崩溃报告 |
| Q28 | 模式系统 | plan + auto-accept（v1）；read-only 走权限 |
| Q30 | TUI 测试 | golden + PTY + headless 三层；headless 列为 v1 功能 |
| Q31 | 上下文/缓存 | §7 全章（>99% 硬性；三厂商；pi/claude-code 对齐） |
| Q32 | Lua stdlib | 14 模块（§8.2，待最终确认） |
| Q33 | Skills | Agent Skills 规范（SKILL.md + frontmatter + 增量注入） |
| Q34 | Agents | `.md` 文件唯一入口（2026-09-22 定案摘除 toml 兜底：从未接线且装不了正文身份层） |
| Q35 | 热加载 | watch + `/reload` 双触发 + 作用域（§9.3） |
| Q36 | 配置层级 | 5 层 + 安全键白名单 |
| — | 新增 | **移除向量记忆召回**（产品范围外，含 roadmap） |
| — | 新增 | **排除 OpenAI Responses API（`/v1/responses`）**：OpenAI/兼容接入一律走 Chat Completions |
| — | 新增 | **排除 SQLite / 嵌入式数据库**：会话与状态纯文件化（JSONL + 文件索引） |
| — | 新增 | **排除 Ollama / llama.cpp 本地模型接入**：全部走云端 API provider |

## 附录 B · 研究来源

| 主题 | 来源 |
| --- | --- |
| Anthropic prompt caching | platform.claude.com/docs/en/build-with-claude/prompt-caching（2026 现行） |
| OpenAI prompt caching | platform.openai.com/docs/guides/prompt-caching；/docs/pricing |
| DeepSeek context caching | api-docs.deepseek.com/guides/kv_cache；/quick_start/pricing；/news/news0802 |
| pi 源码 | 本地 `/root/project/reference/pi`（TypeScript/Bun 单仓，浅克隆） |
| pi deepwiki | deepwiki.com/earendil-works/pi（2026-08-10 索引） |
| Claude Code 源码 | 本地 `/root/project/reference/claude-code`（packages/ + 解码真实构建） |
| Codex 源码 | 本地 `/root/project/reference/codex`（Rust Cargo workspace，浅克隆） |
| Codex deepwiki | deepwiki.com/openai/codex（2026-07-27 索引） |
| 记忆实现 | `/root/project/reference/claude-code/packages/memory/`（memdir / memoryTypes / extractMemories / consolidationPrompt / dream） |
| 缓存实现 | `/root/project/reference/claude-code/packages/provider/`（claudeLegacyRuntime / legacy/api / promptCacheBreakDetection）+ `packages/agent/`（compaction / forkedAgent / query / tokens） |
| 配置热加载 | `/root/project/reference/claude-code/packages/config/`（settings / changeDetector / plugin）+ `packages/tool-registry/src/skills`；`/root/project/reference/pi/packages/coding-agent/src`（settings-manager / resource-loader） |
| pi 第三方分析 | 本地 `/root/project/reference/pi-book`（ZhangHanDong《pi 的设计艺术：构建生产级 Coding Agent》，mdBook；极简核心/反主流选择/边界） |
| Claude Code 第三方分析 | 本地 `/root/project/reference/harness-engineering-from-cc-to-ai-coding`（ZhangHanDong《驾驭工程：从 Claude Code 到 AI 编码》，mdBook；提示注入/微压缩/CLAUDE.md/Feature Flags/Effort） |

---

<!-- TRACEABILITY-METADATA:BEGIN -->
```yaml
schema:
  name: testany-traceability
  version: "1.0.0"
  profile: prd-profile-v1

artifact:
  id: PRD-SHADOW-001
  type: PRD
  title: shadow agent harness
  status: in_review
  owners:
    - greatwallisme
  created_at: 2026-08-13
  updated_at: 2026-08-13
  source_documents:
    - PRD-SHADOW-001
    - CLAUDE-MD-SHADOW
    - STUDY-PI
    - STUDY-CLAUDE-CODE
    - STUDY-CODEX
    - DOC-ANTHROPIC
    - DOC-OPENAI
    - DOC-DEEPSEEK

entities:
  requirements:
    - id: REQ-SHADOW-001
      class: functional
      title: 自研 Agent 主循环
      statement: shadow 实现完全自研的 LLM agent 主循环，自管上下文、工具协议、流式输出与权限，不依赖外部 agent harness。
      priority: P0
      status: proposed
      scope: in
      acceptance_criteria:
        - 主循环可完成「读文件→改文件→验证」完整闭环
        - 无外部 agent 运行时依赖
      dependencies: []
      source_refs:
        - artifact_id: PRD-SHADOW-001
          section: "1.2 / 6.1"
          locator: "doc/prd.md"
        - artifact_id: STUDY-PI
          section: "4.1"
          locator: "/root/project/reference/pi"
    - id: REQ-SHADOW-002
      class: functional
      title: CLI 三模式
      statement: CLI 提供交互（TUI）/ 一次性（run --json）/ 程序化（rpc）三种模式，共享同一 agent 核心。
      priority: P0
      status: proposed
      scope: in
      acceptance_criteria:
        - 三种模式均可驱动同一会话状态
        - run --json 输出结构化 JSON
      dependencies:
        - REQ-SHADOW-001
      source_refs:
        - artifact_id: PRD-SHADOW-001
          section: "5.3 / 6.1"
          locator: "doc/prd.md"
    - id: REQ-SHADOW-003
      class: non_functional
      title: 单二进制多平台
      statement: 以 Rust 实现单静态二进制，linux / macOS / windows 三平台同源分发。
      priority: P0
      status: proposed
      scope: in
      acceptance_criteria:
        - 三平台 CI 构建通过
        - 单二进制分发形态落地
      dependencies: []
      source_refs:
        - artifact_id: PRD-SHADOW-001
          section: "1.2 / 5.2 / 13.2"
          locator: "doc/prd.md"
    - id: REQ-SHADOW-004
      class: non_functional
      title: 冷启动性能
      statement: 冷启动到可交互小于 300ms（基准：主流 M-series Mac / 同代 x86）。
      priority: P0
      status: proposed
      scope: in
      acceptance_criteria:
        - 基准环境实测冷启动 < 300ms（测量协议 §13.1）
      dependencies: []
      source_refs:
        - artifact_id: PRD-SHADOW-001
          section: "13.1 / 16.1"
          locator: "doc/prd.md"
    - id: REQ-SHADOW-005
      class: non_functional
      title: 内存占用
      statement: 稳态内存占用不高于 60MB（空闲与工作会话稳态同判）。
      priority: P0
      status: proposed
      scope: in
      acceptance_criteria:
        - 稳态会话 RSS ≤ 60MB（测量协议=shadow-233 profile 机制）
      dependencies: []
      source_refs:
        - artifact_id: PRD-SHADOW-001
          section: "13.1 / 16.1"
          locator: "doc/prd.md"
    - id: REQ-SHADOW-006
      class: non_functional
      title: 稳态缓存命中率
      statement: 稳态 token 缓存命中率大于等于 99%，剔除首次请求与压缩后首请求（口径 §7.0）。
      priority: P0
      status: proposed
      scope: in
      acceptance_criteria:
        - CI 守卫断言稳态命中率 ≥ 99%（§7.7）
      dependencies:
        - REQ-SHADOW-008
      source_refs:
        - artifact_id: DOC-DEEPSEEK
          section: "7.3"
          locator: "api-docs.deepseek.com/guides/kv_cache"
        - artifact_id: DOC-ANTHROPIC
          section: "7.5"
          locator: "platform.claude.com/docs/en/build-with-claude/prompt-caching"
    - id: REQ-SHADOW-007
      class: functional
      title: Provider 适配层
      statement: 提供 provider 能力抽象，实现顺序 DeepSeek → OpenAI/OpenAI 兼容（Chat Completions）→ Anthropic；排除 Responses API 与本地模型接入。
      priority: P0
      status: proposed
      scope: in
      acceptance_criteria:
        - DeepSeek（deepseek-v4-pro/flash）v1 可用
        - 核心循环不感知 provider 差异（§7.2 能力模型）
        - Responses API / Ollama / llama.cpp 不实现
      dependencies: []
      source_refs:
        - artifact_id: DOC-DEEPSEEK
          section: "7.3"
          locator: "api-docs.deepseek.com"
        - artifact_id: DOC-OPENAI
          section: "7.4"
          locator: "platform.openai.com/docs/guides/prompt-caching"
    - id: REQ-SHADOW-008
      class: functional
      title: 上下文与缓存纪律
      statement: 落实前缀稳定性纪律（冻结系统提示 / 工具表字节稳定 / 消息不可变 / 门闩）与缓存友好压缩。
      priority: P0
      status: proposed
      scope: in
      acceptance_criteria:
        - 跨轮 wire 前缀字节一致断言通过
      dependencies:
        - REQ-SHADOW-007
      source_refs:
        - artifact_id: STUDY-PI
          section: "4.1"
          locator: "/root/project/reference/pi"
        - artifact_id: STUDY-CLAUDE-CODE
          section: "4.2"
          locator: "/root/project/reference/claude-code"
    - id: REQ-SHADOW-009
      class: functional
      title: TUI
      statement: 提供 ratatui 块状流式交互界面，含工具调用折叠卡片与 diff 预览；英文 UI（L10n 进 roadmap）；在 shell 管道 / SSH / tmux 等环境可预期运行或降级（§6.8）。
      priority: P0
      status: proposed
      scope: in
      acceptance_criteria:
        - golden + PTY 三层测试通过（§14.2）
        - CJK 宽字符正确渲染
        - 管道/CI 下自动降级 headless；TERM=dumb / NO_COLOR 可运行；tmux 分离重附重绘正常；SSH 断开后可 --resume
      dependencies: []
      source_refs:
        - artifact_id: PRD-SHADOW-001
          section: "6.1 / 6.8 / 14.2"
          locator: "doc/prd.md"
    - id: REQ-SHADOW-010
      class: functional
      title: 权限与安全模型
      statement: 三层权限模型（显式规则 / 启发式分类 / 审批粒度）+ 可配置沙箱 + 安全键白名单。
      priority: P0
      status: proposed
      scope: in
      acceptance_criteria:
        - 未授权危险操作被拦截
        - 项目层无法覆盖安全敏感键
      dependencies: []
      source_refs:
        - artifact_id: STUDY-CODEX
          section: "4.3 / 12.1"
          locator: "/root/project/reference/codex"
        - artifact_id: STUDY-CLAUDE-CODE
          section: "4.2"
          locator: "/root/project/reference/claude-code"
    - id: REQ-SHADOW-011
      class: functional
      title: 会话与持久化
      statement: JSONL 事件日志 + 会话树（branch/fork）+ resume；纯文件化，零数据库依赖。
      priority: P0
      status: proposed
      scope: in
      acceptance_criteria:
        - 会话可 --resume 恢复
        - 会话事件可导出供审计
        - 无 SQLite/嵌入式数据库依赖
      dependencies: []
      source_refs:
        - artifact_id: STUDY-PI
          section: "4.1 / 6.6"
          locator: "/root/project/reference/pi"
        - artifact_id: STUDY-CODEX
          section: "4.3"
          locator: "/root/project/reference/codex"
    - id: REQ-SHADOW-012
      class: functional
      title: 扩展体系
      statement: Lua 沙箱扩展 + 跨平台 stdlib + skills（Agent Skills）+ agents + 插件，支持双触发热加载。
      priority: P0
      status: proposed
      scope: in
      acceptance_criteria:
        - 同一 Lua 脚本三平台行为一致（§8.2 CI）
        - watch + /reload 双触发生效（§9.3）
      dependencies:
        - REQ-SHADOW-001
      source_refs:
        - artifact_id: STUDY-CLAUDE-CODE
          section: "4.2 / 8.3"
          locator: "/root/project/reference/claude-code"
        - artifact_id: STUDY-PI
          section: "4.1"
          locator: "/root/project/reference/pi"
    - id: REQ-SHADOW-013
      class: functional
      title: MCP 客户端
      statement: MCP 客户端支持 stdio + streamable HTTP + SSE 三种传输；客户端具备 resources / prompts / roots 三能力（CC 对齐）〔2026-09-30 修订（随 226）〕。
      priority: P1
      status: proposed
      scope: in
      acceptance_criteria:
        - 三种传输均可连接并调用 MCP 工具
        - server 反向请求（roots/list）经三传输反向分发获应答；未知反向方法应答 -32601〔2026-09-30 修订（随 226）〕
        - 模型面双工具 ListMcpResourcesTool / ReadMcpResourceTool 经 resources/list + resources/read 暴露 server 资源，内容过注入清洗〔2026-09-30 修订（随 226）〕
        - server prompts 经 prompts/list + prompts/get 注册为 mcp__<server>__<prompt> 斜杠命令，展开内容过注入清洗〔2026-09-30 修订（随 226）〕
      dependencies: []
      source_refs:
        - artifact_id: PRD-SHADOW-001
          section: "6.2"
          locator: "doc/prd.md"
    - id: REQ-SHADOW-014
      class: functional
      title: 跨会话记忆
      statement: 结构化 markdown 记忆（MEMORY.md 索引 + 主题文件 + auto-dream 收敛）；明确排除向量召回。
      priority: P1
      status: proposed
      scope: in
      acceptance_criteria:
        - 会话自动沉淀记忆（受限子代理）
        - /dream 收敛通过（Orient/Gather/Consolidate/Prune）
        - 不引入 embedding / 向量存储
      dependencies: []
      source_refs:
        - artifact_id: STUDY-CLAUDE-CODE
          section: "4.2 / 8.5"
          locator: "/root/project/reference/claude-code/packages/memory"
    - id: REQ-SHADOW-015
      class: functional
      title: 嵌套子代理
      statement: 支持嵌套子代理（独立上下文 / 受限权限 / 可指定 agent 定义）；并行扇出不进 v1。
      priority: P1
      status: proposed
      scope: in
      acceptance_criteria:
        - 子代理结果回主线且注入 cap 1000 tokens
      dependencies: []
      source_refs:
        - artifact_id: STUDY-CODEX
          section: "4.3"
          locator: "/root/project/reference/codex"
    - id: REQ-SHADOW-016
      class: functional
      title: 远程控制
      statement: serve + WS/JSON + 内建 Web UI + SSH 远程环境操作 + token 认证 + 审计日志。
      priority: P1
      status: proposed
      scope: in
      acceptance_criteria:
        - 浏览器可远程驱动会话（§10.2）
        - SSH 远端零安装执行/读写（§10.3）
        - 审计日志可导出（§10.4）
      dependencies:
        - REQ-SHADOW-011
      source_refs:
        - artifact_id: STUDY-CODEX
          section: "4.3 / 10"
          locator: "/root/project/reference/codex"
        - artifact_id: STUDY-PI
          section: "4.1"
          locator: "/root/project/reference/pi"
    - id: REQ-SHADOW-017
      class: functional
      title: SDK
      statement: 双轨 SDK（进程内 Rust 库 + 进程外协议客户端）+ 协议规范 + conformance 套件；官方仅维护 Rust。
      priority: P1
      status: proposed
      scope: in
      acceptance_criteria:
        - conformance 套件跑通（§11.3）
        - Rust 客户端可驱动会话（§11.1）
      dependencies:
        - REQ-SHADOW-002
        - REQ-SHADOW-016
      source_refs:
        - artifact_id: PRD-SHADOW-001
          section: "11"
          locator: "doc/prd.md"
    - id: REQ-SHADOW-018
      class: non_functional
      title: 隐私与零遥测
      statement: 默认零遥测（无默认网络外发），opt-in 崩溃报告，凭据不落明文配置与会话日志（来源为环境变量 / auth 文件两源）。
      priority: P0
      status: proposed
      scope: in
      acceptance_criteria:
        - 默认无网络外发
        - 崩溃报告需用户明确同意
        - 凭据不落明文配置文件 / 会话日志
      dependencies: []
      source_refs:
        - artifact_id: PRD-SHADOW-001
          section: "12.6"
          locator: "doc/prd.md"
    - id: REQ-SHADOW-019
      class: functional
      title: 工具系统
      statement: 提供内建工具集（read/ls/grep/glob/edit/write/apply_patch/bash/task/todo）+ 工具 schema + 编排四层执行 + 并行准入门控 + 结果预算（单结果 ≤50K 字符、每轮聚合 ≤200K、绝对上限 100K tokens）。
      priority: P0
      status: proposed
      scope: in
      acceptance_criteria:
        - 内建工具集可完成「读→改→验证」闭环
        - 只读工具并行、写工具串行（准入门控断言）
        - 单工具结果超 50K 字符自动落盘 + 路径预览
        - 每轮工具结果聚合 ≤ 200K 字符
      dependencies:
        - REQ-SHADOW-010
      source_refs:
        - artifact_id: STUDY-CODEX
          section: "4.3 / 6.7"
          locator: "/root/project/reference/codex"
        - artifact_id: STUDY-PI
          section: "4.1"
          locator: "/root/project/reference/pi"
        - artifact_id: STUDY-CLAUDE-CODE
          section: "4.2 / 6.7"
          locator: "/root/project/reference/claude-code"
    - id: REQ-SHADOW-020
      class: functional
      title: Hooks 系统
      statement: 提供生命周期 hooks（23 事件分类：21 循环内可达 + 2 外环生产，v1 核心 16 类经 229/230/232 三轮扩展），四类命令（command / prompt / http / agent），决策语义（阻断 / 改写 / continueOnBlock），失败语义（FailedContinue / FailedAbort），支持热加载。
      priority: P1
      status: proposed
      scope: in
      acceptance_criteria:
        - 四类命令可在关键事件触发
        - pre_tool_use 可阻断/改写工具输入
        - hook 失败语义（FailedContinue / FailedAbort）正确
      dependencies:
        - REQ-SHADOW-012
      source_refs:
        - artifact_id: STUDY-CLAUDE-CODE
          section: "4.2 / 6.9"
          locator: "/root/project/reference/claude-code"
        - artifact_id: STUDY-CODEX
          section: "4.3"
          locator: "/root/project/reference/codex"
    - id: REQ-SHADOW-021
      class: functional
      title: Provider 生态与认证
      statement: 支持 API-key provider（v1 基线）+ OAuth 订阅类 provider + 自定义 provider 扩展（Lua）+ 网络代理 + provider 解析顺序。〔2026-10-18 修订：网络代理已由合约 234 实现，移出 roadmap〕
      priority: P2
      status: proposed
      scope: in
      acceptance_criteria:
        - API-key DeepSeek / OpenAI 兼容 v1 可用
        - OAuth 订阅、自定义 provider 进 roadmap；网络代理已实现（合约 234）
        - 凭据经环境变量 / auth 文件解析，不落明文
      dependencies:
        - REQ-SHADOW-007
      source_refs:
        - artifact_id: STUDY-PI
          section: "4.1 / 7.9"
          locator: "/root/project/reference/pi"
        - artifact_id: STUDY-CODEX
          section: "4.3"
          locator: "/root/project/reference/codex"
    - id: REQ-SHADOW-022
      class: non_functional
      title: 提示注入防御
      statement: 纵深防御提示注入：Unicode 字符清洗、外部内容与内部指令隔离、工具输出防劫持、权限闸门兜底、MCP 信任分级。
      priority: P0
      status: proposed
      scope: in
      acceptance_criteria:
        - 外部不可见字符（Tag / 格式控制 / 方向性字符）被清洗
        - 外部文件 / MCP / 网页内容以数据边界注入，不与指令混淆
        - 注入内容无法绕过权限审批与沙箱
      dependencies:
        - REQ-SHADOW-010
      source_refs:
        - artifact_id: STUDY-CLAUDE-CODE
          section: "4.2 / 12.7"
          locator: "/root/project/reference/claude-code"
    - id: REQ-SHADOW-023
      class: non_functional
      title: 契约稳定性与上游兼容
      statement: 外部契约冻结（CLI / SDK / 会话格式 / 配置 schema / 权限 / MCP 格式）+ 会话格式版本化迁移 + 上游 provider API 变更跟踪。
      priority: P1
      status: proposed
      scope: in
      acceptance_criteria:
        - v1 后破坏性变更须版本化 + 自动迁移
        - 会话 JSONL 带版本可自动迁移
        - 上游 API 变更 port 行为有测试
      dependencies:
        - REQ-SHADOW-011
        - REQ-SHADOW-017
      source_refs:
        - artifact_id: STUDY-CLAUDE-CODE
          section: "4.2 / 13.5"
          locator: "/root/project/reference/claude-code"
        - artifact_id: STUDY-PI
          section: "4.1"
          locator: "/root/project/reference/pi"
    - id: REQ-SHADOW-024
      class: functional
      title: 项目指令文件
      statement: 项目指令文件（AGENTS.md/CLAUDE.md）覆盖层——发现（cwd→git root 逐级）、四级优先级、传递包含、路径限定、信任门控。
      priority: P1
      status: proposed
      scope: in
      acceptance_criteria:
        - 项目指令文件作为稳定前缀注入系统提示（§5.4）
        - 指令文件变更触发缓存重建（§9.3 缓存联动）
        - 未信任项目不加载项目指令文件
      dependencies:
        - REQ-SHADOW-008
      source_refs:
        - artifact_id: STUDY-CLAUDE-CODE
          section: "4.2 / 5.4"
          locator: "/root/project/reference/claude-code"
        - artifact_id: STUDY-PI
          section: "4.1"
          locator: "/root/project/reference/pi"
    - id: REQ-SHADOW-025
      class: functional
      title: 推理控制
      statement: Effort 四档（low/medium/high/max）、Fast Mode、Thinking 分层推理控制，与缓存键、门闩纪律联动。
      priority: P2
      status: proposed
      scope: in
      acceptance_criteria:
        - Effort 档位可配置并映射到 provider 推理参数
        - Fast Mode / Thinking 变更遵循门闩纪律，不静默破缓存（§7.1.5）
      dependencies:
        - REQ-SHADOW-007
      source_refs:
        - artifact_id: STUDY-CLAUDE-CODE
          section: "4.2 / 6.10"
          locator: "/root/project/reference/claude-code"
    - id: REQ-SHADOW-026
      class: functional
      title: Feature Flags
      statement: 内建 feature flag 系统管理未发布/实验功能（构建期死代码消除 + 运行期开关两级门控），可浏览与开关。
      priority: P2
      status: proposed
      scope: in
      acceptance_criteria:
        - flag 可经 /experimental 浏览与开关
        - flag 翻转遵循门闩纪律（§7.1.5），不影响缓存键
      dependencies:
        - REQ-SHADOW-008
      source_refs:
        - artifact_id: STUDY-CLAUDE-CODE
          section: "4.2 / 9.4"
          locator: "/root/project/reference/claude-code"
  risks: []
  must_not_regress: []
  external_behaviors: []
  decisions: []
  flows: []
  test_cases: []

relations:
  - id: REL-SHADOW-001
    type: derived_from
    from: REQ-SHADOW-001
    to: STUDY-PI
    note: 主循环机制参照 pi AgentHarness
  - id: REL-SHADOW-002
    type: derived_from
    from: REQ-SHADOW-006
    to: DOC-DEEPSEEK
    note: 缓存命中率口径依据 DeepSeek 官方缓存文档
  - id: REL-SHADOW-003
    type: derived_from
    from: REQ-SHADOW-008
    to: STUDY-CLAUDE-CODE
    note: 缓存纪律对齐 claude-code 实现
  - id: REL-SHADOW-004
    type: derived_from
    from: REQ-SHADOW-010
    to: STUDY-CODEX
    note: 权限/沙箱对齐 codex exec policy
  - id: REL-SHADOW-005
    type: depends_on
    from: REQ-SHADOW-002
    to: REQ-SHADOW-001
  - id: REL-SHADOW-006
    type: depends_on
    from: REQ-SHADOW-017
    to: REQ-SHADOW-016
  - id: REL-SHADOW-007
    type: depends_on
    from: REQ-SHADOW-008
    to: REQ-SHADOW-007
  - id: REL-SHADOW-008
    type: derived_from
    from: REQ-SHADOW-012
    to: STUDY-CLAUDE-CODE
    note: 扩展体系对齐 claude-code skills/plugins
  - id: REL-SHADOW-009
    type: derived_from
    from: REQ-SHADOW-014
    to: STUDY-CLAUDE-CODE
    note: 记忆方案对齐 claude-code auto-memory
  - id: REL-SHADOW-010
    type: derived_from
    from: REQ-SHADOW-019
    to: STUDY-CODEX
    note: 工具编排对齐 codex registry/router/orchestrator
  - id: REL-SHADOW-011
    type: derived_from
    from: REQ-SHADOW-020
    to: STUDY-CLAUDE-CODE
    note: hooks 对齐 claude-code 28 事件与四类命令
  - id: REL-SHADOW-012
    type: derived_from
    from: REQ-SHADOW-021
    to: STUDY-PI
    note: provider 生态对齐 pi providers/custom-provider
  - id: REL-SHADOW-013
    type: derived_from
    from: REQ-SHADOW-022
    to: STUDY-CLAUDE-CODE
    note: 提示注入防御对齐 claude-code 纵深防御
  - id: REL-SHADOW-014
    type: derived_from
    from: REQ-SHADOW-023
    to: STUDY-CLAUDE-CODE
    note: 契约稳定性对齐 claude-code runtime-baseline
  - id: REL-SHADOW-015
    type: derived_from
    from: REQ-SHADOW-024
    to: STUDY-PI
    note: 项目指令文件对齐 pi resource-loader
  - id: REL-SHADOW-016
    type: derived_from
    from: REQ-SHADOW-025
    to: STUDY-CLAUDE-CODE
    note: 推理控制对齐 claude-code effort/fast/thinking
  - id: REL-SHADOW-017
    type: derived_from
    from: REQ-SHADOW-026
    to: STUDY-CLAUDE-CODE
    note: feature flags 对齐 claude-code 未发布功能管线

waivers: []
```
<!-- TRACEABILITY-METADATA:END -->
