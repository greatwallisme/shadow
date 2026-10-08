spec: capability
name: "shadow-protocol"
tags: [capability]
---

## 意图

事件契约与会话 JSONL wire schema 的长寿命行为真相库（M2 建约；规则自 022 等 promote 累积）。

## 完成条件

<!-- 来源: shadow-022-sdk -->
### Rule: wire-single-source — wire 单源

场景: 方法词表单源
  测试:
    过滤: test_rpc_method_table_matches_vocabulary
    层级: 单元
  假设 shadow-protocol 词表携带方法与传输面标注
  当 SDK 参考面对照词表自查
  那么 实现集恰为 Shared 面且 RpcOnly 方法一律 `-32000` 拒绝

场景: 批内无 method 元素 parse error
  测试:
    过滤: test_batch_methodless_element_answers_parse_error
    层级: 单元
  假设 批请求含缺 `method` 的元素
  当 两面参考 dispatch 应答
  那么 该元素得元素级 `-32700` parse error（码向 doc 收敛单点在 `rpc::respond`）

场景: 中断标记构造器单源
  测试:
    过滤: test_interrupt_marker_event_shape
    层级: 单元
  假设 取消中断标记为协议级合成事件
  当 shadow-protocol 单源构造器产出事件
  那么 事件为真 `Event` 形状（`type:"error"` + `interrupted`）且合成 `seq`/`turn_id` 语义成文于构造器 doc

<!-- 来源: shadow-049-m1r4-redaction-audit -->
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

<!-- 来源: shadow-049-m1r4-redaction-audit -->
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

场景: BashExec 导出 command 清洗且 output 清空（2026-09-28 RO-1 修订新增）
  测试:
    过滤: test_export_redacts_bash_exec_output
    层级: 单元
  假设 会话含 `BashExec` 事件（command 内嵌凭据、output 为捕获的命令输出全文）
  当 `SessionStore::export`
  那么 导出中 command 凭据形串被脱敏且 output 为空串，命令输出全文不进入导出

场景: 注入/审批/钩子三族导出文本被清洗（2026-09-28 RO-1 修订新增）
  测试:
    过滤: test_export_redacts_hook_and_permission_text_families
    层级: 单元
  假设 会话分别含 `HookContextInjected`（content 内嵌凭据）、
  `PermissionRequest`（text 内嵌凭据）、`HookFailed`（reason 内嵌凭据）事件
  当 `SessionStore::export`
  那么 三族文本字段在导出中均被脱敏，无凭据明文

场景: 每个审计族都有 export 行为见证案（2026-09-28 bff91a2 复审 F-2 修订：
  原表对齐守卫退役——编译期穷尽下名称对照恒真，改为族集合 ⊆ 行为覆盖集断言）
  测试:
    过滤: test_export_covers_every_audit_family
    层级: 单元
  假设 `is_audit_event` 收录的审计族清单（源扫描提取）
  当 对照行为覆盖集 `audit_family_cases`（每族一个代表事件）
  那么 每个审计族都有行为见证案（新收录族不进表即红）

场景: 全部审计族的真实 export 行为（2026-09-28 bff91a2 复审 F-2 修订新增）
  测试:
    过滤: test_export_audit_family_redaction_shapes
    层级: 单元
  假设 每个审计族各构造一个代表事件（自由文本族内嵌凭据标记）
  当 `SessionStore::export` 全量导出
  那么 自由文本族凭据标记不落盘、identifier-only 族标识原样在场
  （透传臂配自由文本族、清洗缺口、字段静默丢弃均在此变红）

<!-- 来源: shadow-049-m1r4-redaction-audit -->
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

<!-- 来源: shadow-049-m1r4-redaction-audit -->
### Rule: audit-projection-single-source — 投影集合单源

场景: audit 与 rollout 投影一致（critical）
  标签: critical
  测试:
    过滤: test_audit_rollout_projection_same_set
    层级: 集成
  当 以同一 EventKind 集合分别经 audit 与 rollout 的 `is_audit_event` 谓词
  那么 两个谓词结果完全一致（来自同一单源，含 error 不含 tool_result）
