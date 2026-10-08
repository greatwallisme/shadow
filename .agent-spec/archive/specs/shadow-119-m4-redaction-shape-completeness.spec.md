spec: task
name: "shadow-119-m4-redaction-shape-completeness"
inherits: project
tags: [m4, review-fix, audit, security, class-level, redaction, done]
depends: [shadow-049-m1r4-redaction-audit, shadow-031-auth-audit]
estimate: 1d
---

## 意图

处置 M4 四轮评审最高危 finding：**sanitize_text 的脱敏形状不完备，两种真实形状泄漏秘密明文进审计/会话导出/SSH 日志三面**——
(a) YAML 风格多行值：`api_key:\nsk-abc123` 的冒号后跳过空格不跨换行，`redact_value_end` 在换行处立即结束，
输出 `api_key:<redacted>\nsk-abc123`——真秘密在续行明文可见；(b) JSON 字符串值内转义引号：
`"api_key": "sk-a\"b"` 的值扫描在首个（转义）引号处截断，输出 `"api_key": <redacted>b"`——值尾部明文泄漏。
另含效率 finding：`sensitive_key_at` 在每个字节位置调用 `sensitive_keys_longest_first()` 重新分配+排序敏感键 Vec
（O(n·k·log k) 堆分配，大文本单次审计调用数万次分配）。

事实链：`sanitize_text`（audit/lib.rs:134-171）逐字节位调 `sensitive_key_at` → `sensitive_keys_longest_first`（120-124 每次分配+排序）；
`redact_value_end`（199-229）JSON 分支用 `position(|&b| b == b'"')` 找**首个**引号（不识别 `\"` 转义），
非 auth/bearer/cookie 键的通用分支遇 `\n` 即停（不跨行续扫）。049 的既有测试只覆盖单行无转义形状（tests/audit.rs:189-200）。

R5 复评（同日）实证首批修复仍有三形泄漏：**折叠续行** `api_key: sk-one\n  sk-two`（非空值的缩进续行明文保留）、
**空行间隔续行** `api_key:\n\n  sk-blank`（键行与缩进续行之间的空行阻断续扫）、**block scalar** `api_key: |\n  sk-block`
（`|`/`>` 被当普通值脱敏后缩进体明文保留）——三形均经 cargo test 探针落盘验证。家族表本批补全。

**形状家族推演（强制前置①）**：值形态全集 = 单行 `key=value` / `key: value` / `"key": "value"`（含值内转义引号）/
`Authorization: Bearer <token>` / `Cookie: <value>` / **多行 YAML 续行值 `key:\n  value`** / 无值 `key:` /
**折叠续行 `key: value\n  cont`**（非空值行尾终止+缩进续行）/ **空行间隔续行 `key:\n\n  cont`** /
**block scalar `key: |\n  body` 与 `key: >\n  body`**。
家族表按此全集钉死，任何一行形态缺测即半完成。

## 已定决策

- **值扫描识别反斜杠转义**：JSON 引号值分支改为逐字节扫描，`\` 后字符跳过（`\"` 不是结束引号，
  `\\` 不截断）——值内任何转义序列不提前终止脱敏。
- **值在行尾为空时跨行续扫**：通用键分支在冒号后遇 `\n` 且值区为空时，跳过换行与后续缩进空白
  （YAML 风格续行），把续行内容纳入值区脱敏；`key:` 后确实无值（后随另一键行）时不误吞下一键行
  （续扫仅当下一行以空白缩进开头且非 `key:` 形态）。
- **R5 补全：续行判定不看值是否为空**——非空值的行尾后随缩进续行（YAML plain-scalar 折叠语义
  `key: value\n  cont`）同样把续行纳入值区；键行与缩进续行之间的空行不断续扫
  （`key:\n\n  cont` 空行跳过后继续判定缩进）；`|`/`>` block scalar 头部（`key: |`）的缩进体整段纳入值区。
  续行吞并在「下一行非缩进」或输入结束时终止。
- **键表单源静态缓存**：敏感键排序表（longest-first）改为进程级 `OnceLock` 静态缓存——
  `sanitize_text` 不再逐字节位分配+排序。
- **家族全表（约束力表）**：以下形态全部脱敏且测试绑定——(1) `key=value`、(2) `key: value`、
  (3) `"key": "value"`、(4) `"key": "value-with-\"escape\"`、(5) `Authorization: Bearer <token>`、
  (6) `Cookie: <value>`、(7) YAML 续行 `key:\n  value`、(8) 无值 `key:`（不产生误脱敏标记）、
  (9) 折叠续行 `key: value\n  cont`、(10) 空行间隔续行 `key:\n\n  cont`、
  (11) block scalar `key: |\n  body` / `key: >\n  body`。
- **零回归纪律**：049/031 既有场景原样通过——`test_audit_sensitive_fields_sanitized`、
  `test_sanitize_text_basic_forms`、`test_redact_tree_replaces_sensitive_leaves`（单行形状行为不变；
  [119 修订 2026-10-06 批4c1 评审 C2] 原 bullet 与下方修订注同张的两死名（旧
  `test_audit_projection_redacts_tool_args`/`test_redact_tree_sensitive_keys`）随修订注同批改绑现役真名）。

## 边界

### 允许修改
- crates/shadow-audit/src/lib.rs（sanitize_text / redact_value_end / 键表缓存 + 测试）
- crates/shadow-audit/tests/audit.rs（形状家族测试）

### 禁止做
- 不允许 JSON 值内转义引号截断导致值尾部明文泄漏（半完成形态：只修单行不修转义）
- 不允许 `key:` 后换行的续行值明文保留（半完成形态：冒号后只跳空格不跨行）
- 不允许续行判定以「值区为空」为前提（半完成形态：只修空值续行不修折叠续行/空行间隔/block scalar——R5 实证三形泄漏）
- 不允许每个字节位置重新分配敏感键表（效率半完成形态：OnceLock 即完成条件）
- 不允许删除 049 既有单行形状断言（零回归）

## 完成条件

场景: JSON 值内转义引号不泄漏（critical）
  测试:
    过滤: test_sanitize_json_escaped_quote_value
    层级: 集成
  假设 文本为 `"api_key": "sk-a\"b"`（值内含转义引号）
  当 sanitize_text 处理该文本
  那么 输出不含 `b"` 尾部明文
  并且 输出含 `<redacted>`

场景: YAML 续行值被脱敏
  测试:
    过滤: test_sanitize_yaml_continuation_value
    层级: 集成
  假设 文本为 `api_key:\n  sk-abc123`
  当 sanitize_text 处理该文本
  那么 输出不含 `sk-abc123`
  并且 输出含 `<redacted>`

场景: 折叠续行（非空值的缩进续行）被脱敏（critical）
  测试:
    过滤: test_sanitize_folded_continuation_value
    层级: 集成
  假设 文本为 `api_key: sk-one\n  sk-two-leak`（值非空，行尾后随缩进续行）
  当 sanitize_text 处理该文本
  那么 输出不含 `sk-two-leak`
  并且 输出不含 `sk-one`

场景: 空行间隔续行被脱敏
  测试:
    过滤: test_sanitize_blank_line_continuation_value
    层级: 集成
  假设 文本为 `api_key:\n\n  sk-blank-leak`（键行与缩进续行之间有空行）
  当 sanitize_text 处理该文本
  那么 输出不含 `sk-blank-leak`
  并且 输出含 `<redacted>`

场景: block scalar 体被脱敏
  测试:
    过滤: test_sanitize_block_scalar_body
    层级: 集成
  假设 文本为 `api_key: |\n  sk-block` 或 `api_key: >\n  sk-folded`
  当 sanitize_text 处理该文本
  那么 输出不含 `sk-block` 且不含 `sk-folded`
  并且 输出含 `<redacted>`

场景: 无值键不误吞下一键行
  测试:
    过滤: test_sanitize_key_without_value_keeps_next_key
    层级: 集成
  假设 文本为 `api_key:\nother_key: value`
  当 sanitize_text 处理该文本
  那么 `other_key` 行原样保留
  并且 `value` 不因 api_key 行被误吞

场景: 键表单源静态缓存（结构守卫）
  测试:
    过滤: test_sensitive_keys_cached_once
    层级: 集成
  当 检查 sanitize_text 生产代码
  那么 键表构建经 OnceLock 静态缓存（每字节位不再分配）
  并且 敏感键清单仍来自 SENSITIVE_KEYS 单源

场景: 单行形状零回归
  测试:
    过滤: test_sanitize_text_basic_forms
    层级: 集成
  当 单行 key=value / key: value / "key": "value" / Authorization: Bearer（既有场景
      `test_audit_sensitive_fields_sanitized`、`test_sanitize_text_basic_forms`、
      `test_redact_tree_replaces_sensitive_leaves` 原样通过）
  那么 值全部替换为 `<redacted>`
    （[119 修订 2026-10-06 批4c1，第三方复审 audit N-6] 零回归纪律所引两测试名系死绑：
    `test_audit_projection_redacts_tool_args` 与 `test_redact_tree_sensitive_keys` 全仓
    零匹配——改绑现役真名：审计投影脱敏=`test_audit_sensitive_fields_sanitized`
    （shadow-audit tests/audit.rs），redact_tree 遍历契约=`test_redact_tree_replaces_sensitive_leaves`
    （shadow-protocol redact.rs））

场景: 未闭合引号/孤立转义不 panic（异常路径）
  测试:
    过滤: test_sanitize_truncated_quote_no_panic
    层级: 集成
  假设 文本为 `"api_key": "sk-\`（值截断，引号未闭合）或 `api_key: sk\`（孤立转义）
  当 sanitize_text 处理该文本
  那么 不 panic
  并且 已匹配的键值仍被脱敏（截断处不泄漏）

<!-- lint-ack: verification-metadata-suggestion — 形状脱敏由文本夹具计算验证，无外部 I/O 需人工审核 -->
<!-- lint-ack: bdd-rule-grouping — 场景按形状家族维度平铺 -->
<!-- lint-ack: decision-coverage — 零回归纪律由「单行形状零回归」场景绑定既有测试名覆盖，测试选择器即覆盖证据 -->
