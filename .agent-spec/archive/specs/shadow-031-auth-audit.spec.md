spec: task
name: "shadow-031-auth-audit"
inherits: project
tags: [m4, auth, audit, done]
depends: [shadow-029-remote-server, shadow-003-session-persistence]
estimate: 4d
satisfies: [REQ-SHADOW-016]
---
## 意图

实现远程安全：本地 token 认证（启动时生成 / 配置，WS 握手校验）+ 基础审计日志（复用会话 JSONL，
每条工具调用 / 消息 / 决策记录，支持导出）。

## 已定决策

- 本地 token 认证：启动时生成或配置，WS 握手校验
- 审计日志：复用会话 JSONL，记录每条工具调用 / 消息 / 权限决策
- 审计可导出；敏感字段（`key` / 口令）清洗后记录
- 审计错误不阻塞主会话

- [031 修订 2026-10-07 批4c2]（第三方复审 AU-5/AU-7）审计投影两收紧：
  AuditRecord 增 `ts` 字段（RFC 3339 源事件时间戳——无时间的记录不能排序/
  定界）；ToolCall 摘要行 8 KiB 帽（`MAX_TOOL_SUMMARY_CHARS`，超限截断并附
  「…(arguments truncated at the audit row cap)」尾注）——审计文件保持紧凑
  投影，单个超大 write/paste 不再撑爆单行。
  <!-- lint-ack: decision-coverage — 两面由判别测试承载：AU-5 时间戳见证（audit tests record 断言 ts 非空且逐字等源事件）与 AU-7 截断帽（test_tool_summary 截断形），场景不单列 -->

## 边界

### 允许修改
- crates/shadow-server/src/auth/**
- crates/shadow-audit/**

### 禁止做
- 不把 token / key / 口令明文写入审计日志
- 不绕过 token 校验放行连接
- 不因审计失败中断会话

## 完成条件

### Rule: auth — 认证

场景: 有效 token 握手（critical）
  标签: critical
  测试:
    过滤: test_valid_token_handshake
    层级: 集成
  假设 配置或生成了本地 token
  当 携带有效 token 发起 WS 握手
  那么 连接成功且会话可交互

场景: 无效 token 拒绝
  测试:
    过滤: test_invalid_token_rejected
    层级: 集成
  假设 token 错误
  当 WS 握手
  那么 连接被拒绝且返回认证错误

场景: 缺 token 拒绝
  测试:
    过滤: test_missing_token_rejected
    层级: 集成
  假设 未携带 token
  当 WS 握手
  那么 连接被拒绝

### Rule: audit — 审计

场景: 工具调用审计记录
  测试:
    过滤: test_tool_call_audited
    层级: 单元
  假设 一次工具调用
  当 会话事件落盘
  那么 审计日志含该工具调用与权限决策记录

场景: 审计导出
  测试:
    过滤: test_audit_export
    层级: 集成
  假设 一个含多条事件的会话
  当 导出审计日志
  那么 导出文件含每条工具调用 / 消息 / 决策记录

场景: 敏感字段清洗
  测试:
    过滤: test_audit_sensitive_fields_sanitized
    层级: 单元
  假设 一次调用含 API `key` 或口令
  当 写入审计日志
  那么 敏感字段被清洗且不存在明文

场景: 审计错误不阻塞主会话
  测试:
    过滤: test_audit_failure_non_blocking
    层级: 单元
  假设 审计写入失败
  当 会话继续
  那么 主会话不中断且错误进入事件流

### Rule: dream-audit-projection — dream 生命周期审计投影（2026-09-24 自 180 迁入）

场景: dream 生命周期进审计投影（critical）
  标签: critical
  测试:
    过滤: test_dream_events_in_audit_projection
    层级: 单元
  当 对 DreamStarted / DreamFinished 事件跑 is_audit_event 与 audit project
  那么 两变体均过门控且产出审计记录（trigger 与 ok/summary 摘要可见），
  summary 经导出脱敏 sanitize（credential 形态清洗）

## 排除范围

- SSO / RBAC / 集中策略 / 审计 dashboard（roadmap）
- SSH 认证（合约 030）
