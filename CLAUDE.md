# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

# 背景

Shadow 是一个轻量、极速、模块化、多平台的 agent harness，定位为 Claude Code / Codex / pi 的同级替代品。
CLI / SDK / Remote Control 三支柱共享同一 core 与协议层，Rust 单静态二进制分发。

# 原则

- 轻量
- 模块化
- 极速
- 多平台（linux、mac、windows）

# 功能

- cli
- sdk
- remote control

# 当前阶段：规格已锁定，尚未有实现代码

- **greenfield**：仓库中**没有任何 Rust 源码**（无 `crates/`、无 `Cargo.toml`），全部是设计与规格文档。
- v1 已定义 **34 个开发合约**（`specs/shadow-001..034-*.spec.md`）+ **26 条 KLL 需求**（`knowledge/requirements/req-shadow-*.md`），
  全部评审通过并**锁定为实现基线**（见 `doc/dev-plan.md` §合约评审记录）。
- 里程碑：M1 核心循环（001-011）→ M2 扩展层（012-024）→ M3 智能层（025-028）→ M4 远程与企业（029-034）。
  合约依赖与关键路径见 `doc/dev-plan.md`，可运行 `agent-spec graph --spec-dir specs` 生成 DOT。
- 实现每完成一个合约，即绑定该合约的 `测试:` 选择器跑 `agent-spec lifecycle` 验证，再进入下一个。

# 文档体系（先文档后代码）

| 文件 | 内容 |
| --- | --- |
| `doc/prd.md` | 产品需求：26 REQ + 17 REL；**§1.3 非目标为硬约束**（禁 SQLite/禁 Responses API/禁本地模型/禁向量检索） |
| `doc/hld.md` | HLD 决策定案：crate 划分（共享 crate+子模块）、会话 JSONL schema、shadow.toml、Lua stdlib 14 模块、零构建 Vanilla JS Web UI、基准 M3、provider 可靠性常数 |
| `doc/dev-plan.md` | 34 合约 × 里程碑 × 依赖关键路径 + 评审记录（实现推进的依据） |
| `doc/contract-audit.md` | 全量合约审计（P0/P1/P2/P3 缺口与修复过程） |
| `specs/*.spec.md` | agent-spec 任务合约，含 `意图 / 已定决策 / 边界 / 完成条件(BDD 场景+测试选择器)`；`project.spec.md` 为项目级规格 |
| `knowledge/requirements/req-*.md` | KLL 需求记录（EARS/29148，`[REQ-NNN] MUST/SHOULD/MAY`），规格用 `satisfies:` 反向追溯 |

# agent-spec 工作流（核心工具链）

工具：`agent-spec`（CLI，`/root/.cargo/bin/agent-spec`）。路径配置在 `.agent-spec/config.yaml`（specs / knowledge）。

质量门禁（**零警告零错误为硬性标准**，不因测试通过而放宽 lint）：
```bash
agent-spec lint --min-score 0.7 specs/shadow-*.spec.md   # 34 任务合约；project.spec.md 无场景属正常，排除
agent-spec lint-knowledge --gate                          # knowledge 语料
agent-spec requirements graph --gate                      # KLL 依赖图
agent-spec requirements plan --gate                       # KLL 计划 DAG
```

其他常用：
```bash
agent-spec audit                                          # 库健康度总览（specs/rules/scenarios/open questions）
agent-spec graph --spec-dir specs                         # 合约依赖 DOT（关键路径）
agent-spec lifecycle --code <dir> <spec>                  # 实现某合约后跑：lint → verify → report
agent-spec trace <req-id>                                 # 需求 → 满足规格 → 场景 → 裁决 追踪
```

# 技术栈与硬约束（来自 `specs/project.spec.md` + `doc/hld.md`）

- Rust（最新稳定 edition）单静态二进制，linux/macOS/windows 同源；workspace 内共享领域 crate + 子模块划分
- 依赖方向：core 库 crate 不注入 UI；协议与策略独立成 crate 保证可测性
- TUI：ratatui + crossterm；HTTP/WS：tokio + axum；JSON：serde/serde_json
- Lua 5.4 + mlua，**必须用 `vendored` 特性编译**（内嵌 Lua 源码，不依赖系统 Lua 开发库，跨平台）
- 会话存储：JSONL 事件日志，纯文件化（零数据库依赖）；**禁止 SQLite / 嵌入式数据库**
- 配置：`shadow.toml` 单文件 + 可选 include，5 层合并 + 安全键白名单
- Provider 顺序：DeepSeek → OpenAI/兼容（仅 `/chat/completions`，**禁止 Responses API**）→ Anthropic
- 缓存：前缀稳定纪律为第一法则，稳态 token 命中率 ≥ 99% 为硬指标
- 记忆：结构化 markdown 文件（**禁止向量 / embedding / 语义检索**）
- 遥测：默认零遥测，opt-in；许可：Apache-2.0
- 沙箱：v1 仅 Linux；远程：v1 含 serve/WS/Web UI 托管/SSH/认证审计

# 参考项目

1. pi
- [local path](/root/project/reference/pi)（TS/Bun 实现，非 Rust）
- [deepwiki site](https://deepwiki.com/earendil-works/pi)
- [github repo](https://github.com/earendil-works/pi.git)
- [third party analysis](/root/project/reference/pi-book)

2. claude code 泄漏源代码
- [local path](/root/project/reference/claude-code/)
- [deepwiki site](https://deepwiki.com/claude-code-best/claude-code)
- [third party analysis](/root/project/reference/harness-engineering-from-cc-to-ai-coding)

3. codex
- [local path](/root/project/reference/codex)（Rust 实现）
- [deepwiki site](https://deepwiki.com/openai/codex)
- [github repo](https://github.com/openai/codex.git)

# 实现纪律

- 复杂/相互依赖任务直接执行；简单/机械任务委托子代理（并行读、串行写）。
- 改动前先读对应合约的 `边界`（允许修改/禁止做）；**禁止做即绝对规则**。
- 报告完成前必须跑真实验证命令（cargo build / test / agent-spec lint），零警告零错误才算完成。
- 不写占位/mock 代码，不用 emoji；注释只写复杂代码并集中化。
- 多平台约束贯穿实现：任何依赖/路径/特性都必须考虑 linux/macOS/windows 三平台同源。
