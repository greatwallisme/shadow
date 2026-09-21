spec: task
name: "shadow-034-contract-stability"
inherits: project
tags: [m4, contract, compatibility]
depends: [shadow-003-session-persistence, shadow-022-sdk, shadow-008-config-layer]
estimate: 4d
satisfies: [REQ-SHADOW-023]
---
## 意图

确立外部契约稳定性：CLI / SDK / 会话格式 / 配置 schema / 权限流程 / MCP 格式在 v1 后冻结，
破坏性变更版本化 + 自动迁移；跟踪上游 provider API 变更并 port 行为带测试。

## 已定决策

- 外部契约冻结范围：CLI 标志与命令语义、SDK 类型面、会话 JSONL 格式、配置 schema、权限流程语义、MCP 配置格式
- 破坏性变更必须版本化（`versioned`）+ 自动迁移，禁止静默替换
- 会话 JSONL 带 `version` 字段，加载时自动迁移
- v22 迁移步（2026-09-21 修订注）：shadow-219 词汇 v22（`tool_call_started` 事件
  + `tool_result.duration_ms`）按本合约迁移步机制登记，EVENT-line-only 加法、
  header 恒等
- 上游兼容性基线：固定 provider SDK / API 版本，映射到 owner 模块，port 行为并测试；有意排除项记录
- 契约回归：协议 conformance 扩展为「外部契约回归」（`contract_regression`），变更前跑兼容快照

## 边界

### 允许修改
- crates/shadow-contract/**

### 禁止做
- 不静默替换破坏性契约
- 不绕过 `version` 迁移直接读取旧格式
- 不跳过上游变更回归测试

## 完成条件

### Rule: freeze — 冻结

场景: CLI 契约稳定
  测试:
    过滤: test_cli_contract_stable
    层级: 集成
  假设 v1 已发布
  当 运行 `contract_regression` 契约回归
  那么 既有标志与命令语义保持兼容

场景: 破坏性变更版本化
  测试:
    过滤: test_breaking_change_versioned
    层级: 单元
  假设 一个破坏性变更
  当 发布
  那么 变更带 `versioned` 版本号且旧版本自动迁移

### Rule: migration — 迁移

场景: 会话格式自动迁移
  测试:
    过滤: test_session_format_migration
    层级: 单元
  假设 旧版会话 JSONL 含 `version`
  当 加载
  那么 自动迁移到当前版本且事件不丢失

场景: 未知版本拒绝
  测试:
    过滤: test_unknown_version_rejected
    层级: 单元
  假设 会话文件版本高于当前支持
  当 加载
  那么 返回明确错误且拒绝加载

### Rule: upstream — 上游

场景: 上游变更映射 owner
  测试:
    过滤: test_upstream_change_mapped
    层级: 单元
  假设 provider API 字段变更
  当 上游兼容性基线检测
  那么 变更映射到 owner 模块且 port 行为

场景: 上游回归失败
  测试:
    过滤: test_upstream_regression_fails
    层级: 集成
  假设 provider API 行为漂移
  当 运行上游兼容回归
  那么 测试失败且退出码非 0

## 排除范围

- SDK 协议规范本身（合约 022）
- 配置热加载（合约 019）
