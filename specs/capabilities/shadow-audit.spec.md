spec: capability
name: "shadow-audit"
tags: [capability]
satisfies: [REQ-SHADOW-016-AUDIT, REQ-SHADOW-041-AUDIT]
---

## 意图

会话 JSONL 审计投影的长寿命行为真相库（M2 建约；规则自 031 promote 累积）。

## 完成条件

<!-- 来源: shadow-031-auth-audit -->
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

<!-- 来源: REQ-SHADOW-041-AUDIT（asyncrewake v2 审计投影面） -->
### Rule: hook-rewake-audit — 完成事件投影族

场景: HookRewake 投影族落审计（critical）
  标签: critical
  测试:
    过滤: test_audit_hook_rewake_family_projected
    层级: 集成
  假设 会话 JSONL 含 blocking 与非 blocking 两条 HookRewake 事件且 output 含敏感键
  当 投影为审计记录
  Then 两事件各得一条记录、output 已脱敏且往返成立
