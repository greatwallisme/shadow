spec: task
name: "shadow-049-m1r4-redaction-audit"
inherits: project
tags: [m1, review-fix, security, privacy]
depends: [shadow-041-m1r3-reuse-cleanup]
estimate: 1.5d
---
## 意图

处置 M1 第四轮评审发现的脱敏与审计投影缺陷（VER-28/J4，全部 CONFIRMED）。核心问题：`SENSITIVE_KEYS` 仅 8 个精确叶名
（api_key/apikey/key/password/passwd/passphrase/token/secret），漏掉 `access_token`/`auth_token`/`client_secret`/
`private_key`/`secret_key`/`authorization`/`cookie`/`bearer`/`api-key`/`x-api-key` 等常见凭据拼写且为精确叶匹配（非子串），
带后缀的叶子全部漏脱；rollout `redact_event` 的 `other => other.clone()` 让 `UserPrompt.text`/`PermissionDenied.reason`
明文进入导出 JSONL（而 audit 投影对同一字段做 sanitize，两表面不一致）；audit `project()` 对 `PermissionDenied.reason`
不经过 `sanitize_text` 直接拼入 summary；`sanitize_text` 用裸 `key=`/`key: ` 子串匹配——`monkey=banana` 过度脱敏，
而 `api_key = sk`（带空格）/JSON 引号形态/`Authorization: Bearer` 全部漏脱敏；audit 与 rollout 的 `is_audit_event`
投影集合不一致（audit 含 ToolResult 不含 Error，rollout 含 Error 不含 ToolResult）。修复后敏感键覆盖完整、导出/审计/SSH
各表面脱敏一致、投影集合单源。

## 已定决策

- `SENSITIVE_KEYS` 扩充：加入 `access_token`/`auth_token`/`client_secret`/`private_key`/`secret_key`/`authorization`/
  `cookie`/`bearer`/`api-key`/`x-api-key` 等拼写（仍小写精确叶匹配，单源 shadow-protocol）
- `redact_event` 覆盖 `UserPrompt` 与 `PermissionDenied`：`text`/`reason` 经 `sanitize_text`/`redact_tree` 处理后再导出
- audit `project()` 对 `PermissionDenied.reason` 与 `PermissionRequest.decision` 过 `sanitize_text`
- `sanitize_text` 改为键值对解析匹配：允许 `=` 周围空白、JSON 键值对（`"key": value`）、`Authorization: Bearer` 形态；
  采用词边界避免 `monkey=` 过度脱敏
- `is_audit_event` 投影集合单源到 `shadow-protocol`（或 `shadow-audit` 导出共享谓词），rollout 复用；集合以 HLD §2.4
  为准（含 `error`，不含 `tool_result`）

## 边界

### 允许修改
- crates/shadow-protocol/src/lib.rs
- crates/shadow-protocol/src/redact.rs
- crates/shadow-rollout/src/store.rs
- crates/shadow-audit/src/lib.rs

### 禁止做
- 不删除 `shadow-protocol::redact` 作为脱敏单源的地位
- 不改变会话 JSONL wire schema（脱敏只在导出/投影表面）
- 不引入第三个 `is_audit_event` 副本

## 完成条件

### Rule: sensitive-keys-coverage — 敏感键覆盖完整

场景: 常见凭据拼写被脱敏（critical）
  标签: critical
  测试:
    过滤: test_common_credential_spellings_redacted
    层级: 单元
  假设 输入 JSON 含 `access_token`/`auth_token`/`client_secret`/`private_key`/`secret_key`/`authorization`/
  `cookie`/`bearer`/`api-key`/`x-api-key` 各键
  当 经 redact_tree
  那么 所有值被替换为 `REDACTED`

### Rule: export-projection-sanitized — 导出与审计脱敏一致

场景: 导出 UserPrompt 文本被脱敏（critical）
  标签: critical
  测试:
    过滤: test_export_redacts_user_prompt_text
    层级: 集成
  假设 会话含 UserPrompt 文本 `my api key is sk-abc123`
  当 `SessionStore::export`
  那么 导出 JSONL 中该文本经脱敏，不出现 `sk-abc123` 明文

场景: PermissionDenied.reason 被脱敏
  测试:
    过滤: test_permission_denied_reason_sanitized
    层级: 集成
  假设 deny reason 含 `api_key=sk-live-xyz`
  当 audit project 生成 summary
  那么 summary 中该凭据被脱敏

### Rule: sanitize-no-over-no-under — sanitize 匹配精确

场景: 带空格键值对被脱敏（critical）
  标签: critical
  测试:
    过滤: test_sanitize_matches_spaced_key_value
    层级: 单元
  当 文本含 `api_key = sk-live-abcdef`、`"api_key": "sk-..."`、`Authorization: Bearer sk-...`
  那么 凭据部分被脱敏

场景: 普通词不被误伤
  测试:
    过滤: test_sanitize_no_false_positive_on_substring
    层级: 单元
  当 文本含 `monkey=banana`、`turnkey=value`、`hockey=stick`
  那么 文本不被过度脱敏（保持原样）

### Rule: audit-projection-single-source — 投影集合单源

场景: audit 与 rollout 投影一致（critical）
  标签: critical
  测试:
    过滤: test_audit_rollout_projection_same_set
    层级: 集成
  当 以同一 EventKind 集合分别经 audit 与 rollout 的 `is_audit_event` 谓词
  那么 两个谓词结果完全一致（来自同一单源，含 error 不含 tool_result）

## 排除范围

- 会话 JSONL 文件本身的明文存储（仅导出/审计表面脱敏）
- provider 请求/响应日志脱敏（由 provider 层自管）