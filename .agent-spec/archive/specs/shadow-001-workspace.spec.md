spec: task
name: "shadow-001-workspace"
inherits: project
tags: [m1, workspace, rust, done]
depends: []
estimate: 3d
satisfies: [REQ-SHADOW-003, REQ-SHADOW-005]
---
## 意图

建立 shadow 的 Rust workspace 骨架：按领域拆分为多个 crate，产出单一 `shadow` 二进制入口。
这是 v1 的地基，后续全部合约（核心循环 / provider / 工具 / TUI / SDK）都建立在该 crate 划分之上。

## 已定决策

- workspace 成员：`shadow-core`（主循环/工具编排）/ `shadow-provider`（LLM 适配）/ `shadow-protocol`（WS/RPC/事件契约）/ `shadow-rollout`（会话持久化）/ `shadow-execpolicy`（执行策略）/ `shadow-lua`（扩展运行时）/ `shadow-cli`（二进制入口）/ `shadow-tui`（界面）/ `shadow-server`（远程）/ `shadow-sdk`（库接口）
- 仅 `shadow-cli` 产出名为 `shadow` 的可执行文件，其余为库 crate
- 基础依赖：tokio（异步运行时）、serde_json（序列化）、thiserror（错误）
- 协议与策略独立成 crate，以保证可测性与跨进程复用
- Rust edition 采用最新稳定版
<!-- lint-ack: decision-coverage — edition 取工具链最新稳定版，随编译器演进，无可行的行为级验证 -->

## 边界

### 允许修改
- Cargo.toml
- crates/**

### 禁止做
- 不引入 SQLite / 嵌入式数据库依赖
- 不引入 OpenAI Responses API / 本地模型（Ollama / llama.cpp）相关依赖
- 不把 UI 依赖（ratatui）注入 shadow-core 库 crate

## 完成条件

### Rule: workspace-build — 工程骨架

场景: workspace 构建通过（critical）
  标签: critical
  测试:
    过滤: test_workspace_cargo_build
    层级: 集成
  假设 仓库含 workspace Cargo.toml 与各 crate 目录
  当 执行 cargo build --workspace
  那么 退出码为 0

场景: 单二进制产出
  测试:
    过滤: test_single_binary_output
    层级: 集成
  假设 workspace 构建完成
  当 检查 release 目录下的构建产物
  那么 存在名为 shadow 的可执行文件

场景: 稳态内存基线
  测试:
    过滤: test_idle_rss_under_50mb
    层级: 集成
  假设 一个稳态会话（空闲与工作稳态同判）
  当 按 /proc 或 ps 口径测量 RSS
  那么 稳态 RSS 不高于 50MB

场景: 三平台构建
  测试:
    过滤: test_three_platform_build
    层级: 集成
  假设 linux / macOS / windows 三平台 CI 流水线
  当 对同一源码执行 cargo build --release
  那么 三平台均构建通过

场景: 无效 Cargo.toml 被拒绝
  测试:
    过滤: test_invalid_workspace_manifest_rejected
    层级: 单元
  假设 一个含非法 TOML 的 workspace Cargo.toml
  当 执行 cargo metadata
  那么 退出码非 0 且输出解析错误

### Rule: dependency-hygiene — 依赖纪律

场景: 依赖 smoke 测试
  测试:
    过滤: test_deps_smoke_tokio_serde
    层级: 单元
  假设 shadow-protocol 定义的事件 struct 与 tokio 运行时
  当 在 tokio 任务中 serde_json 序列化后再反序列化
  那么 字段与原始值逐项一致

场景: core 层无 UI 依赖
  测试:
    过滤: test_core_crate_no_tui_dep
    层级: 单元
  假设 shadow-core 的 Cargo.toml
  当 检索 ratatui / crossterm 依赖
  那么 依赖清单不存在 ratatui / crossterm

场景: 排除依赖缺席
  测试:
    过滤: test_no_banned_deps
    层级: 单元
  假设 workspace 全部 Cargo.toml 依赖清单
  当 检索 sqlite / responses api / ollama 关键词
  那么 匹配结果为空且不存在对应依赖

## 排除范围

- 具体业务逻辑（主循环 / provider / 工具实现属后续合约 002-034）
- 任何平台沙箱实现
