# 设计与实现差距汇总（2026-10-04 补审）

来源：`doc/review/` 35 份模块报告的 `## 8. 设计与实现差距（2026-10-04 补审）` 节。HEAD `3cbe79e`。纯只读，未改任何源码/测试/配置。

设计源：`doc/prd.md`、`doc/hld.md`、`doc/dev-plan.md`、`doc/prd-non-v1-inventory.md`、6 份专项设计文档（permission-model-redesign / session-list-redesign / compaction-enhancement-plan / subagent-mechanism-design / subagent-observability-research / lsp-configuration）、`specs/*.spec.md` 的「已定决策/边界」、各 crate `CLAUDE.md`。

> 口径：只把「设计明确要求但实现缺失/偏离/文档未回改」计为差距；PRD 非 v1 roadmap 项与明确排除项单列为「非差距（deferred/excluded）」。逐条 `file:line` 证据见各模块报告 §8。

## 一、按模块的差距规模与头号项

| 模块 | 差距条数 | 头号影响项 |
| --- | --- | --- |
| shadow-execpolicy | 13 | permission-model-redesign 的 P0 整体未落地：`SAFE_PATTERNS` 未退役、landlock+seccomp 未实现、新判定链与降级链仍按旧模型 |
| shadow-sandbox | 5 | 032 的 seccomp 面 + redesign P0 的 landlock+seccomp 内嵌零实现，隔离仍靠外挂 bwrap/容器 |
| shadow-sanitize | 5 | 033 第 4 层「可疑内容会话事件」零生产消费者、第 2 层带标签数据块为死层，CLAUDE.md 仍虚标为生产层 |
| shadow-audit | 5 | 031 值级脱敏未兑现：ToolCall 参数内联凭据明文进审计文件（= 复审 P1 AU-1） |
| shadow-ssh | 5 | 120 要求的 known_hosts 缺失可见告警在生产被静默丢弃 |
| shadow-provider | 9 | 全 provider Thinking 对齐部分实现：Anthropic 的 `[effort]` 在生产空转（推理参数无配置/装配写入点） |
| shadow-flags | 9 | 目录 4 旗标中 3 个生产零消费者；`beta-parallel-orchestrator` 描述与实现不符 |
| shadow-config | 14 | HLD §3.2 `[project] trusted` 设计键全仓零读取点；安全键白名单文档停 5 类、实现已 12 类 |
| shadow-core-agent | 10 | core/CLAUDE.md 的 footer break 即时反馈「待定夺」；`InitialContextInjection` 同名实现缺失（待核实） |
| shadow-core-subagent | 15 | 187 合约 Done 折叠 `N tools` 字面未实现；D2 live 转发以 100ms 轮询替代「产出即 send」 |
| shadow-core-context | 14 | `current_date` 被合约/注释称为 wire-prefix face，但前缀指纹与 wire 均不含 |
| shadow-core-prompt | 11 | 「禁裸 set_system_prompt」守卫漏 shadow-sdk；`texts.rs` 资产 doc 与实物不符 |
| shadow-core-tooling | 10 | `glob` 无源头累积止损（与 157 OOM 前科同型） |
| shadow-core-tools | 6 | 232 `child_context_for` 从不携带 `additional_dirs`，合约失真 |
| shadow-core-compaction | 4 | 200 的 `collapse_model`/`collapse_stage_tokens` 仅 run/interactive 解析，rpc/serve/SDK 静默回退默认 |
| shadow-core-diagnostics | 6 | 020 设计承诺的「CI 硬门禁」`run_ci_guard` 在仓库内无任何 CI/集成接线 |
| shadow-core-filehistory | 8 | 179 post-compact restore 因 `file_state` 生产期从不刷新而能力事实上失效 |
| shadow-memory | 8 | stale 提醒用原始文件 stem 未经 033 清洗即注入系统提示词 |
| shadow-lsp | 6 | serve 模式会话退出不回收 LSP server，偏离 204 与 `lsp-configuration.md:192` |
| shadow-cli | 3 | 232 附加根 AGENTS.md 编辑不触发 watcher auto-apply（已兑现承诺的核心偏离） |
| shadow-tui | 2 | 渲染/环境设计面偏离（见 §8） |
| shadow-rollout | 5 | 003/193 设计面与实现差距（facts/清理/迁移） |
| shadow-commands | 6 | **014 自定义命令（markdown/Lua/plugin）生产无加载路径**——`Command::Markdown` 仅测试构造 |
| shadow-hooks | 5 | 事件表与决策面设计差距（roadmap 批 7 为 deferred） |
| shadow-protocol | 12 | HLD §2.4 审计导出未兑现（`--audit-export` + `--format jsonl\|csv`）；pre-v6 omission 绕过 |
| shadow-contract | 10 | 034 `EventRewrite` 事件级迁移机制未接线（`apply_step` 只吃 header、事件行透传） |
| shadow-sdk | 11 | 控制面 `start`/`steer` 未落 RPC/WS 方法表；`serve` 参考面零生产消费者 |
| shadow-server | 15 | PRD §10.2 标 v1 的「CLI 远程模式（本地 CLI 连远程 serve）」全仓零实现 + WS 协议文档缺失 |
| shadow-webui | 10 | HLD §5 定案的「工具卡片」渲染未实现；「单文件 + ES modules」与三文件 + IIFE 不符 |
| shadow-mcp | 8 | 033 边界拓扑（= 复审 P1 MF-1）；CC sampling/elicitation 未实现（设计另立） |
| shadow-lua | 18 | `registerProvider`（roadmap）与 14 模块 stdlib 实测函数面差异 |
| shadow-skills | 9 | 三级发现（项目/全局/marketplace）第三级 marketplace 为 roadmap |
| shadow-agents | 10 | 018 设计面与实现差距 |
| shadow-instructions | 13 | 023/159/172 覆盖层与 lazy 设计面差距 |
| shadow-frontmatter | 10 | 220 切分语义设计面差距 |

合计差距约 **310 条**（各模块 §8 主表数据行）。

## 二、跨模块 roadmap 差距（PRD 非 v1，来源 `prd-non-v1-inventory.md`）

| # | 项 | 归属模块 | 现状 |
| --- | --- | --- | --- |
| 1 | IDE 集成（app-server JSON-RPC） | sdk/protocol/server | 零实现 |
| 2 | 反向穿透轻量 agent | server/ssh | 零实现（v1 覆盖=SSH 远端） |
| 3 | 原生移动 App | webui/server | 零实现（v1 覆盖=浏览器直连 Web UI） |
| 4 | SSO / RBAC / 集中策略 / 审计 dashboard | server/audit/webui | 零实现（v1 覆盖=本地 token + 基础审计） |
| 5 | Git 集成 | cli/tui | 零实现 |
| 6 | 插件 marketplace 分发 | skills/agents/lua/mcp | 项目级 + 全局两级已接线；第三级零实现 |
| 7 | L10n 中文 UI | tui/cli | 英文 UI |
| 8 | macOS / Windows 沙箱强化 | sandbox | v1 仅 Linux |
| 9a | OAuth 订阅类 provider | provider | 零实现（keyring 腿已退役属另一轴） |
| 9b | 自定义 provider（Lua `registerProvider`） | provider/lua | 零实现 |
| 9c | 网络代理（corporate proxy） | provider/protocol | 零实现 |
| 10 | SDK Python / TypeScript | sdk | 官方不做（社区主导）；协议规范 + Rust conformance 已有 |
| 11 | Hooks 扩展事件批 7 | hooks | 未实现（批 5 已兑现） |
| 12 | 全 provider Thinking 对齐 | provider | v1 仅 DeepSeek；其余部分实现 |

**明确不做（排除项，非差距）**：向量记忆、SQLite / 嵌入式 DB、本地模型（Ollama/llama.cpp）、OpenAI Responses API（唯一可重议）。

## 三、关键「设计宣布但未接线」架构项（跨模块优先级最高）

1. **权限模型重设计 P0 整体未落地**（execpolicy/sandbox）——影响面最大：安全模型仍是被该设计判死的 `SAFE_PATTERNS` 白名单路线。
2. **014 自定义命令生产加载路径缺失**（commands）——014 的「自定义命令」交付面缺主体。
3. **034 `EventRewrite` 事件级迁移未接线**（contract）——迁移链只处理 header。
4. **审计导出设计未兑现**（protocol/audit）——HLD §2.4 的 `--audit-export`/CSV 与值级脱敏均缺。
5. **CLI 远程模式零实现**（server/cli）——PRD §10.2 标 v1 的一整模式缺失。
6. **compaction 200 装配面不全**（compaction）——rpc/serve/SDK 静默回退默认参数。
7. **filehistory 179 restore 事实失效**（filehistory）——`file_state` 生产期不刷新。

## 四、说明

- 各模块报告 §8 另含「明确 deferred / excluded（非差距）」小表，避免把 roadmap 与排除项误判为缺陷。
- 本汇总与 §8 均为静态复审结论，未跑 cargo；并发存在的 `specs/shadow-233-resource-profile.spec.md`、`crates/shadow-cli/tests/profile/`、`run.rs`/`prd.md`/`hld.md`/`CLAUDE.md` 改动**不是本次审计产生**（另一 agent 在做 233 resource profile），本审计未触碰。

<!-- 清偿批注 2026-10-13（批6-#4 审计导出设计差距收口）：CSV 与 --format 已接线——`shadow audit <session_id> [--format jsonl|csv] [--out <path>]`（定夺=保持 165 子命令式，HLD §2.4 命令形态归真）；csv=rollout 事件投影 seq,type,turn_id 摘要经 store.rs export_projection 单源序列化（rollout 层早有实现+测试，真差距是 CLI 零接线——原「CSV 零实现」盘点假命题已归真 findings.md §6）；jsonl=shadow-audit 记录投影缺省不变；值级脱敏已于批 1 修复（AU-1）。契约=cli snapshot v12+Surface::Cli v10 additive。 -->
