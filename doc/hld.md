# shadow HLD 决策文档（遗留事项定案）

| 字段 | 内容 |
| --- | --- |
| 文档版本 | v0.1 |
| 创建日期 | 2026-08-13 |
| 依据 | `doc/prd.md`（§5.1 HLD 边界 / §6 / §7 / §8 / §9 / §10 / §13）+ `doc/contract-audit.md`（§3.2 / §6 遗留）+ 用户四项定案 |
| 范围 | 定案审计与 PRD 遗留的 HLD 决策，进入实现前须关闭 |

> 本文档是 **HLD 输入级决策的定案**：crate 模块组织、会话/审计事件 schema（O4）、`shadow.toml` schema（O2）、
> Lua stdlib 清单（O3）、Web UI 选型（O5），并补测量协议基准环境（§13.1）与 provider 可靠性常数（§7.8）。
> 已由用户定案：**共享 crate + 子模块** / **零构建 Vanilla JS + WS** / **单文件 + 可选 include** / **确认 14 模块**。

---

## 1. Workspace 与 crate 模块组织（审计 §3.2）

### 1.1 决策

**共享领域级 crate + crate 内子模块细分**（用户定案）。重叠边界按子模块收窄，`Allowed Changes` 收敛到具体子路径，
消除并行实现冲突；共享文件（能力模型 / 凭据解析）显式声明为多合约共享。

### 1.2 Workspace 成员（确认）

| crate | 职责 | 对应合约 |
| --- | --- | --- |
| `shadow-core` | 主循环 / 上下文缓存 / 工具编排 / 压缩 / 子代理 / 诊断 | 002, 005, 006, 026, 027, 020 |
| `shadow-provider` | LLM 适配（能力模型 + 三适配器） | 004, 021, 028 |
| `shadow-protocol` | 事件契约 / WS/RPC 协议 | 002, 022, 029 |
| `shadow-rollout` | 会话持久化（JSONL + 会话树） | 003, 031(审计复用) |
| `shadow-execpolicy` | 三层权限 / 危险命令启发式 | 007, 032(联动) |
| `shadow-lua` | Lua 沙箱运行时 + stdlib | 015, 016 |
| `shadow-tui` | 渲染框架 + 环境适配 | 010, 011 |
| `shadow-server` | serve + WS + Web UI 托管 + 认证 | 029, 031 |
| `shadow-sdk` | Rust 库接口 + 协议客户端参考实现 | 022 |
| `shadow-config` | 配置层级 / 安全键 / 热加载 | 008, 019 |
| `shadow-cli` | 二进制入口 / 三模式 | 009 |
| `shadow-mcp` | MCP 客户端（3 传输） | 012 |
| `shadow-hooks` | Hooks 系统 | 013 |
| `shadow-commands` | Slash commands | 014 |
| `shadow-skills` | Agent Skills 规范 | 017 |
| `shadow-agents` | 自定义 agent 定义 | 018 |
| `shadow-memory` | 跨会话记忆 + dream | 025 |
| `shadow-flags` | Feature Flags | 024 |
| `shadow-sandbox` | Linux 沙箱 | 032 |
| `shadow-sanitize` | 提示注入清洗 / 边界隔离 | 033 |
| `shadow-contract` | 契约稳定性 / 上游兼容 | 034 |
| `shadow-ssh` | SSH 远程客户端 | 030 |
| `shadow-audit` | 审计导出 | 031 |
| `shadow-instructions` | 项目指令文件覆盖层 | 023 |
| `shadow-frontmatter` | markdown frontmatter 切分单源（agents/skills/instructions/memory/commands 共用） | REQ-SHADOW-012-FM |
| `shadow-vault` | 口令保护加密凭据库（Argon2id + AES-256-GCM） | REQ-SHADOW-040-VAULT |
| `shadow-webui` | 内嵌 Web UI 资产（零构建 Vanilla JS，`include_str!` 进 serve 二进制） | REQ-SHADOW-016-WEBUI, REQ-SHADOW-036-WEBUI, REQ-SHADOW-052-WEBUI |
| `shadow-debug` | 运行时自观测：进程采样/自旋与 loop lag 检测/incident bundle/metrics JSONL/panic hook（原名 shadow-diag） | REQ-SHADOW-DEBUG |
| `shadow-lsp` | 内置 LSP 客户端（stdio 接线 + 诊断流） | REQ-SHADOW-042-LSP |
| `shadow-ide` | IDE 集成：感知编辑器当前文件与选区（`~/.shadow/ide/*.lock` + WS；扩展在 `editors/vscode`） | REQ-SHADOW-049-* |
| `shadow-daemon` | daemon 模式：内网 shadow 经公网 relay 中继给外网浏览器（Noise XX 端到端加密） | REQ-SHADOW-048-* |
| `shadow-testkit` | 测试夹具资源回收单源：`TempDir` 守卫 / 按属主 pid 的残骸回收 / 父死信号；**只进 `[dev-dependencies]`** | REQ-SHADOW-057-* |

### 1.3 重叠 crate 的子模块路径（定案）

| crate | 子模块 | 合约（唯一归属） |
| --- | --- | --- |
| `shadow-core` | `src/agent/`（主循环 + 控制面） | 002 |
| | `src/context/`（前缀纪律 + 预算 + latch） | 005 |
| | `src/toolkit/`（注册 / 编排 / 准入）+ `src/builtin/`（内置工具实现） | 006 |
| | `src/compaction/` | 027 |
| | `src/subagent/` | 026 |
| | `src/diagnostics/` | 020 |
| `shadow-provider` | `src/capability.rs`（能力模型，**共享**） | 004 定义，021/028 填充 |
| | `src/credential.rs`（凭据解析 env / auth file 两源，**共享**；〔2026-09-25 修订〕keyring 腿随评审 PR-1 退役，配置 keyring 来源在装配层显式报错） | 004 定义，021 复用 |
| | `src/deepseek/` | 004 |
| | `src/openai/` | 021 |
| | `src/anthropic/` | 028 |
| `shadow-tui` | `src/render/` | 010 |
| | `src/env/`（TTY 检测 / TERM / raw mode / 信号） | 011 |
| `shadow-config` | `src/layers.rs`（层级合并 + 安全键白名单） | 008 |
| | `src/reload/`（watch + 变更摘要） | 019 |

> 共享文件实现顺序：004 先落地 `capability.rs` / `credential.rs`，021 / 028 仅扩展填充，避免三合约并行改同一文件。

## 2. 会话 JSONL 与审计事件 schema v1（O4）

### 2.1 文件布局

- 路径：`<project>/.shadow/sessions/<session_id>.jsonl`（`session_id` = uuidv7）
- **第 1 行为 header**，其后每行一个事件对象；UTF-8，append-only
- 会话树：fork 出新文件，header `parent_id` 指向父会话 id；子分支继承父前缀事件（resume 时回溯父文件）

```jsonc
// header（首行）
{"format":"shadow-session","version":1,"session_id":"<uuidv7>",
 "created_at":"2026-08-13T12:00:00Z","parent_id":null,"model":"deepseek-v4-flash"}
```

### 2.2 事件基元

```jsonc
{"seq":1,"ts":"<RFC3339>","type":"<event_type>","turn_id":"<uuid>","payload":{...}}
```

### 2.3 事件类型与 payload（对齐 §11.2 事件模型）

| type | payload | 说明 |
| --- | --- | --- |
| `turn_started` | `{model, provider}` | 回合开始 |
| `text_delta` | `{index, text}` | 流式文本块（`index` 自增，可重放聚合） |
| `tool_call` | `{call_id, tool_name, arguments}` | 工具调用 |
| `tool_result` | `{call_id, ok, budget_kind, ref}` | 结果；`ref` 内联或 `file://` 落盘路径（超 50K 字符时） |
| `permission_request` | `{permission_kind, tool, decision}` | 审批请求（decision ∈ allow/deny/ask） |
| `permission_denied` | `{permission_kind, tool, reason}` | 审批拒绝 |
| `user_prompt` | `{text}` | 用户输入（审计「消息」） |
| `compaction` | `{reason, strategy, tokens_before, tokens_after}` | 压缩轮（reason ∈ threshold/session_memory/manual） |
| `memory_updated` | `{action, memory_path}` | 记忆沉淀 |
| `subagent_start` | `{agent_name, subagent_id}` | 子代理启动 |
| `subagent_stop` | `{subagent_id, ok}` | 子代理结束 |
| `error` | `{kind, message}` | provider / 工具 / hook 错误 |

### 2.4 审计导出

- 审计 = JSONL 的投影视图：保留 `tool_call` / `permission_request` / `permission_denied` / `user_prompt` / `error` / `subagent_*`，
  丢弃纯流式块（`text_delta` / `turn_started`）可留摘要。
- 导出前**敏感字段脱敏**：`tool_call.arguments` 中的 key / 口令字段替换为 `"<redacted>"`；`error.message` 同。
- 审计导出格式：JSONL 记录投影（缺省）或 CSV 摘要，`shadow audit <session_id> [--format jsonl|csv] [--out <path>]`（CSV=`seq,type,turn_id` 摘要，出自 rollout 事件投影；JSONL=shadow-audit 记录投影，contract 165 面）。

### 2.5 版本迁移

- header `version` 字段；加载时按迁移链 `v(n) → v(n+1)` 逐级升级。
- 破坏性变更必须 `version+1` 并写迁移函数，禁止静默替换（对齐 §13.5）。

## 3. shadow.toml schema 首版（O2）

### 3.1 决策

**单文件 + 可选 `[include]`**（用户定案）。v1 以 `shadow.toml` 为主文件；权限规则外置 `.rules`；主文件支持 `[include]` 引用其它 TOML 片段。

### 3.2 schema（首版）

```toml
[include]
files = ["team.toml"]        # 可选，按序合并，后覆盖前

[project]
name = "shadow"
trusted = false              # projectTrust 门控

[provider]
default = "deepseek"
[provider.deepseek]
api_key_env = "DEEPSEEK_API_KEY"   # 或 auth_file（〔2026-09-25 修订〕keyring 来源已退役）
model = "deepseek-v4-flash"
# 〔2026-09-25 修订〕原 [model] catalog_url（模型目录，离线缓存）随评审 PR-3 退役移除
# ——该键全仓零消费方，深型目录能力并入 OAuth-roadmap 再议。

[permissions]
mode = "ask"                 # allow | ask | never
rules_files = [".rules"]     # 显式规则层文件

[proxy]                      # 合约 234（REQ-SHADOW-046）
url = "http://proxy.corp:8080"   # http/https/socks5/socks5h；安全键
no_proxy = "localhost,.corp"     # 可选；回环恒直连

[sandbox]
enabled = false              # Linux 沙箱开关
[telemetry]
crash_reports = false        # opt-in
[effort]
default = "medium"           # low | medium | high | max
[features]
checkpointing = true         # 文件快照与 /rewind（合约 193）；false 关闭
```

### 3.3 安全键白名单（禁止项目层覆盖，仅全局/环境/本地）

- `provider.*.api_key`（任何来源）
- `proxy.*`（合约 234：代理能看到全部带凭据的请求，项目层可控代理=可控出口）
- `telemetry.*`、`audit.*`
- `sandbox.force`、`permissions.autoMode`（RCE 风险键）

## 4. Lua stdlib 模块清单（O3 / Q32）

**确认 14 模块全量保留**（用户定案；REQ-SHADOW-040 修订 2026-10-11：用户批准增 `shadow.vault`，第 15 模块，Global tier 特权——原 14 模块一字未动）：`shadow.fs` / `shadow.path` / `shadow.process` / `shadow.http` / `shadow.json` /
`shadow.regex` / `shadow.glob` / `shadow.time` / `shadow.env` / `shadow.terminal` / `shadow.hashing` /
`shadow.strings` / `shadow.compression` / `shadow.os`。
三平台 CI 跑同一测试集；`shadow.*` 唯一白名单入口（§8.1）。

## 5. 内建 Web UI 选型（O5）

**零构建 Vanilla JS + WebSocket**（用户定案）。

- 单文件 `webui/index.html`（内联 CSS+JS，ES modules，无外部 CDN 依赖），经 `include_str!` 嵌入 `shadow-server` 二进制
- 直连 `ws://<addr>/ws`，按 §2.3 事件协议渲染流式文本 / 工具卡片 / 状态；与 CLI 共享同一 `shadow-protocol` 事件契约
- 无 node 构建链；`shadow serve` 同时托管静态页与 WS 端点
- Web UI 仅作远程查看/轻交互，完整能力以 CLI / SDK 为准（对齐「CLI 为门面」定位）

## 6. 性能测量协议与基准环境（§13.1）

| 指标 | 基准环境 | 测量口径 |
| --- | --- | --- |
| 冷启动 < 300ms | Apple M3 (24GB) / Intel i7-13700K 二选一并记录 | 进程启动至 TUI 首帧可交互；`time` 实测，取 5 次中位数 |
| 稳态内存 ≤ 60MB | 同上 | 会话稳态 RSS（`/proc/<pid>/status` VmRSS / ps），空闲与工作稳态同判，测量协议=shadow-233 profile soak |
| 每请求框架开销 < 20ms | 同上 | mock provider 下单请求除模型网络外的框架处理耗时 |
| 稳态命中率 ≥ 99% | provider 真机 + 录制转录 | §7.7 口径，CI 守卫断言 |

> 基准环境锁定为 **Apple M3 (24GB)** 为发布参考值；x86（i7-13700K）作为交叉验证，不设硬性门槛。

## 7. Provider 可靠性常数（§7.8）

| 项 | 常数 |
| --- | --- |
| 限流重试（429/503） | 初始 500ms，指数因子 2，抖动 ±20%，最大间隔 30s，上限 3 次 |
| 网络错误重试 | 幂等请求自动重试（同上限）；工具写操作重试前校验目标状态 |
| 熔断 | 连续 5 次失败 → open，冷却 30s；open 期间向上层报错，不静默跳过 |
| 请求超时 | 默认 60s；流式 idle 阈值 60s 判断流（三适配器同值，216 修订）；流中段 idle 由回合层重发同请求（预算 3 次 + 指数退避，`stream_retried` 事件面，216） |
| OpenAI 命中计 TPM | 预留配额预算，429 含 TPM 时按退避重试 |

## 7.9 checkpoint 清理常数（合约 193，2026-10-03 修订：blob 池项目级 + 双清理面）

blob 池 = `<项目>/.shadow/file-history/{sha256}`（与 `.shadow/sessions` 同层；旧全局池
`~/.shadow/file-history` 降级只读回退，写与清扫永不触碰）。三个清理常数为记档常数，
不进配置键（008 冻结面不动；未来配置化另议）：

| 项 | 常数 | 语义 |
| --- | --- | --- |
| 会话保留期 | `SESSION_RETENTION_DAYS = 30` | mtime 早于保留期的会话文件删除；活动会话豁免；fork 祖先闭包保护——存活会话与活动会话（即便其自身已过期）的 parent_id 链上任一会话不删（resume 沿父链拼接事件，删祖即断链）；存活线=mtime 且 `resume`/`create` 即刷新（会话回到使用即在一切进程眼里退出过期集，并发清扫删不掉他进程正驱动的链）；会话删除连带回收 `.facts.json` sidecar 与 `<id>/subagents/` 树 |
| blob 孤儿宽限 | `BLOB_ORPHAN_GRACE_HOURS = 24` | 不在存活会话引用集内且早于宽限期的项目池 blob 删除（保护写前备份落盘到下条快照引用之间的窗口）；引用集=逐会话自有文件 FileCheckpoint 行扫（不要求祖先链可读，经 034 同一迁移变换，skip 集排除将删会话使 dry-run 与湿跑同候选集） |
| 项目池软帽 | `BLOB_POOL_SOFT_CAP_MB = 1024` | 超帽自最老 mtime 起删至帽下；引用内 blob 也可删（rewind 降级 skipped+MISSING_BLOB，会话无损）；删除失败 blob 的字节留在容量账（帽相按盘上现状继续逐出） |

派生常数 `SESSION_RETENTION_SECS` / `BLOB_ORPHAN_GRACE_SECS` / `BLOB_POOL_SOFT_CAP_BYTES`
随母常数同栖（消费面不重推单位算术）；池无 blob 形条目时 gc 跳过 mark 全扫；
报告人脸唯一为 `GcOutcome::report_line`。

触发面：启动自动清扫（run / interactive / serve 三装配面，会话打开前执行，先 sessions 后
blob，rpc 豁免；interactive 的 unclean 提示在清扫后对账——候选被删即撤提示）+
`shadow gc [--dry-run]` 手动命令（CLI v6）。

## 8. 与合约的对应与更新

| 决策 | 生效合约 | 更新 |
| --- | --- | --- |
| §1.3 子模块路径 | 005 / 011 / 019 / 004 / 021 / 028 | `Allowed Changes` 收窄（见 task #15） |
| §2 会话 schema | 003 / 031 / 034 | 003 已含版本迁移；schema 以本文档为准 |
| §3 shadow.toml | 008 | schema 以本文档为准 |
| §4 stdlib 14 | 016 | 已含 14 模块；REQ-SHADOW-040 修订增 vault 为第 15 |
| §5 Web UI | 029 | serve 托管内建 Web UI |
| §6 基准环境 | 001 / 010（冷启动） / 001（内存） | 测量协议入实现 |

## 9. 开放项（进入实现前仍待定）

- **O1** Anthropic 断点 2 取舍（system 断点覆盖 tools vs 最后工具显式 `cache_control`）——M3 接入时验证后定（不阻塞 M1）
- **Q29** 成功度量 / 构建资源——须在 M1 结束前关闭
- 会话/审计事件 schema 与 `shadow.toml` schema 的**实现期演进**（HLD 定首版，实现验证后回填细节）
