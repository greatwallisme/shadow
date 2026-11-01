spec: capability
name: "shadow-audit"
tags: [capability]
satisfies: [REQ-SHADOW-016-AUDIT, REQ-SHADOW-041-AUDIT, REQ-SHADOW-043-AUDIT]
---

## 意图

会话 JSONL 审计投影（contract 031）。审计复用会话 JSONL 作为真源：工具调用、消息、
权限决策已作为类型化事件落盘；本 crate 把事件投影为可审计、已脱敏的导出，并提供
**永不阻塞主会话**的追加路径——审计写失败只记录（tracing）并作为 `error` 事件浮出，
不中断 agent。

三条铁律：

1. **脱敏先于落盘**。敏感字段（`api_key`/`key`/passwords/tokens）写盘/导出前替换
   `<redacted>`；敏感键清单 re-export 自 `shadow-protocol::SENSITIVE_KEYS` 单源，
   键名匹配 + 值内联凭据形态（`api_key=…`、`"api_key": "…"`、`Authorization: Bearer …`、
   YAML 续行/块标量体）双层清洗，单次 protocol 融合走（2026-10-12 P0-4 残差，
   与已退役两遍形态逐字节一致）
2. **审计族集合单源**。`is_audit_event` 谓词委托 `shadow-protocol::EventKind::
   is_audit_event`（contract 049），与 rollout 导出面不可漂移；含 `error` 不含
   `tool_result`
3. **审计文件是紧凑投影**。工具调用 summary 8 KiB 行帽（`MAX_TOOL_SUMMARY_CHARS`），
   截断带显式 marker（非静默切割）；门控臂按原始树量尺寸、只按脱敏后 summary 切割，
   两种臂输出逐字节一致；超大载荷走截断单走避免全尺寸中间副本

审计文件格式（contract 165）：首行头（`format`/`version`/`session_id`/`generated_at`
单源 `header_line` 构造，session id JSON 转义防断行），逐行 `\n` 终结与 serve 面
`writeln!` 字节形状一致；unix 下目录 0700 / 文件 0600，已存在松权限文件在 open 时收紧
（AU-6）。克隆共享同一追加状态（Arc<Mutex<SharedState>>），整写（头+记录）在同一
锁内不交错；外部删除后经 link-count 检测走慢路径重开，头行重新武装。

## 边界

### Allowed Changes

- 本能力契约的变更面：它自己的 crate 与其既有跨层接触点（见下方细化范围）、以及本契约文件本身

细化范围（说明性，不参与边界匹配）：crates/shadow-audit/**：src/lib.rs、tests/audit.rs

能力契约不列路径 glob：guard 把同一份变更集套给目录内全部契约，per-crate 的 glob 会让任一单 crate
提交把其余契约判 not covered；对显式 change set 的机械执法属 task 层契约（agent-spec 项目规则）。

### Forbidden
- 禁自建敏感键清单——SENSITIVE_KEYS 唯一真源在 shadow-protocol，本 crate 只 re-export
- 禁让 redaction 匹配实现无界（历史上有清洗匹配死循环教训）
- 禁让截断先于脱敏发生——门控臂保留前缀必须是已清洗文本（审计红线）
- 禁重引入已退役的 String 形态 `export`——`export_bytes` 是唯一字符串装配面
- 禁让审计写失败向上传播中断主会话——失败只记录 tracing 并作为 `error` 事件浮出
- 禁在本 crate 直写 CLI 命令分派、TUI 渲染或消费面接线——消费面（serve 自动落盘、 `shadow audit` 导出命令）属 shadow-server / shadow-cli 合约
- 禁让审计文件权限比其投影的数据面更松——unix 0700/0600 纪律与 session store 对齐

## 完成条件

### Rule: projection-core — 投影核心与脱敏

场景: 工具调用与权限决策投影为审计记录 等 6 项见证
  标签: critical
  测试:
    过滤: test_tool_call_audited
    过滤: test_audit_export
    过滤: test_audit_sensitive_fields_sanitized
    过滤: test_audit_inline_credentials_in_values_redacted
    过滤: test_audit_error_event_summary_carries_kind_and_message
    过滤: test_common_credential_spellings_redacted
    层级: 单元
  假设 工具调用与权限决策投影为审计记录：一次 bash 工具调用与同一回合的权限决策事件；导出字节装配唯一面：一个含 UserPrompt/ToolCall/PermissionDenied/TextDelta 四事件的会话；敏感键与内联凭据双层清洗：参数树含 api_key 顶层键、nested.token 键、自由文本内联 api_key=… 形态；非敏感叶键下的内联凭据被值层剥除：参数树 args 键（非敏感名）的命令串内嵌 Bearer 令牌、input 键内嵌 key=value 凭据；错误事件 summary 携带 kind 与 message：Error 事件 kind=ssh_host_key、message 含未验证主机名；另一事件 message 内嵌凭据；常见凭据拼写键全表覆盖：JSON 含 access_token/auth_token/client_secret/private_key/secret_key/ authorization/cookie/bearer/api-key/x-api-key 十键
  当 工具调用与权限决策投影为审计记录：project 逐一投影；导出字节装配唯一面：AuditLog::export_bytes 装配；敏感键与内联凭据双层清洗：sanitize_value 清洗；非敏感叶键下的内联凭据被值层剥除：sanitize_value 清洗；错误事件 summary 携带 kind 与 message：project 投影；常见凭据拼写键全表覆盖：sanitize_value 清洗
  那么 以下各条同时成立：
    - 工具调用与权限决策投影为审计记录：各得一条 AuditRecord、kind 分别为 tool_call 与 permission_request、 summary 含工具名/命令与决策拼写
    - 导出字节装配唯一面：输出恰 3 行（TextDelta 非审计族被排除）、逐行换行终结、含各审计族拼写 且不含 text_delta
    - 敏感键与内联凭据双层清洗：敏感键值替换为 <redacted>、普通键保留原值、整树序列化不含任何明文密钥； project 路径 summary 同样不含明文且含 <redacted>
    - 非敏感叶键下的内联凭据被值层剥除：两处内联凭据全部剥除、普通命令文本保留；project summary 同样不泄漏
    - 错误事件 summary 携带 kind 与 message：第一条 summary 逐字节等于 kind: message 拼写；第二条 message 内凭据被值层剥除—— 错误族不再有空 summary 洞（SS-1 未验证主机键警告曾骑此洞出境）
    - 常见凭据拼写键全表覆盖：十键值全部替换为 REDACTED——SENSITIVE_KEYS 单源覆盖常见拼写变体（contract 049）

场景: 审计写失败不阻塞主会话（031 核心纪律）
  测试:
    过滤: test_audit_failure_non_blocking
    层级: 单元
  假设 审计路径被文件占位（文件当目录组件）强制 I/O 失败
  当 AuditLog::append
  那么 返回 AppendOutcome::Failed 且文案以 audit write failed 起头（调用方继续运行， 失败不向上传播）；正常路径 Written 且落盘含记录

### Rule: sanitize-shape-family — 脱敏形态完备族（contract 119）

场景: 五种基本值形态全覆盖 等 6 项见证
  标签: critical
  测试:
    过滤: test_sanitize_text_basic_forms
    过滤: test_sanitize_json_escaped_quote_value
    过滤: test_sanitize_yaml_continuation_value
    过滤: test_sanitize_key_without_value_keeps_next_key
    过滤: test_sanitize_folded_continuation_value
    过滤: test_sanitize_blank_line_continuation_value
    层级: 单元
  假设 五种基本值形态全覆盖：文本含 key=value、key: value、"key": "value"、Authorization: Bearer、Cookie 五形态；JSON 转义引号值整体剥除：值内含 \" 转义引号或 \\ 转义反斜杠；YAML 续行值剥除：键行后接一行或多行缩进续行（或同行值后跟缩进续行）；无值键不插 marker 不吞下行：文本含 api_key: 后紧跟 other_key: value（无值键形态）；折行续行值剥除：非空同行值后接缩进续行（YAML 纯标量折行）；空行分隔续行不终结值区：键行与缩进续行之间隔一空行，或空行后接键行
  当 五种基本值形态全覆盖：sanitize_text 清洗；JSON 转义引号值整体剥除：sanitize_text 清洗；YAML 续行值剥除：sanitize_text 清洗；无值键不插 marker 不吞下行：sanitize_text 清洗；折行续行值剥除：sanitize_text 清洗；空行分隔续行不终结值区：sanitize_text 清洗
  那么 以下各条同时成立：
    - 五种基本值形态全覆盖：各形态值均替换为 REDACTED 且不含明文
    - JSON 转义引号值整体剥除：值头值尾均不泄漏（首处转义引号不是终结符）、marker 落盘
    - YAML 续行值剥除：全部续行值替换为 REDACTED、同行值优先、下一键行不被跨行吞掉
    - 无值键不插 marker 不吞下行：other_key 行原样保留、api_key: 形态不变、全文零 marker（无秘不插标）
    - 折行续行值剥除：同行值头与续行值全部剥除、marker 落盘
    - 空行分隔续行不终结值区：续行值剥除、键行不被吞

场景: 块标量体剥除 等 6 项见证
  标签: critical
  测试:
    过滤: test_sanitize_block_scalar_body
    过滤: test_sensitive_keys_cached_once
    过滤: test_sanitize_truncated_quote_no_panic
    过滤: test_single_quoted_key_form_redacted
    过滤: test_sanitize_matches_spaced_key_value
    过滤: test_sanitize_no_false_positive_on_substring
    层级: 单元
  假设 块标量体剥除：键行接 | 字面块或 > 折块标量、体部缩进；敏感键表 OnceLock 单源缓存：生产 redact.rs 源被扫描；截断/孤儿转义输入不 panic：未闭合引号、值尾孤儿反斜杠、引号内孤儿反斜杠、空输入、纯键输入；shell 单引号键形态剥除：文本含 'api_key': 'sk-live-123' 单引号形态；空格与 JSON 与 Bearer 三形态：文本分别含 `api_key = sk-live-abcdef`（键值间带空格）、`"api_key": "sk-quoted"` （JSON 引号形）、`Authorization: Bearer sk-bearer-token`（头形）；词边界内的近似键不误伤：文本含 `monkey=banana`、`turnkey=value`、`hockey=stick`（键只是更大单词的后缀）
  当 块标量体剥除：sanitize_text 清洗；敏感键表 OnceLock 单源缓存：检查键表构造路径；截断/孤儿转义输入不 panic：sanitize_text 清洗；shell 单引号键形态剥除：sanitize_text 清洗；空格与 JSON 与 Bearer 三形态：sanitize_text 清洗；词边界内的近似键不误伤：sanitize_text 清洗
  那么 以下各条同时成立：
    - 块标量体剥除：体部值全部剥除、marker 落盘
    - 敏感键表 OnceLock 单源缓存：经 OnceLock 缓存、无逐调用 Vec 分配、键清单出自 SENSITIVE_KEYS 单源—— 最长优先匹配语义在缓存两侧一致
    - 截断/孤儿转义输入不 panic：不 panic、已匹配值头仍剥除、空与纯键输入形状保留原样
    - shell 单引号键形态剥除：秘值剥除、marker 落盘；双引号孪生形态回归守卫同样剥除
    - 空格与 JSON 与 Bearer 三形态：三种形态的凭据值均不出现、均落 REDACTED 标记——空格与引号不得让匹配落空
    - 词边界内的近似键不误伤：三行逐字节原样返回——匹配要求词边界，子串命中即过度脱敏

场景: 拒绝原因里的凭据被脱敏
  测试:
    过滤: test_permission_denied_reason_sanitized
    层级: 集成
  假设 一条 PermissionDenied 事件的 reason 里嵌着 `api_key=sk-live-xyz`
  当 投影成审计记录
  那么 记录的 summary 不含该凭据——拒绝原因是自由文本，正是凭据最容易漏出的位置

### Rule: projection-single-source — 投影集合单源与族覆盖

场景: 审计与 rollout 投影谓词逐字节一致 等 4 项见证
  标签: critical
  测试:
    过滤: test_audit_rollout_projection_same_set
    过滤: test_projection_covers_every_audit_family
    过滤: test_projection_family_summaries_nonempty_and_witnessed
    过滤: test_sanitize_value_fused_walk_matches_two_pass_form
    层级: 单元
  假设 审计与 rollout 投影谓词逐字节一致：同一 EventKind 集合（含 ToolResult/Error/SubagentStart/TextDelta 等九族）；源扫描族覆盖守卫：is_audit_event 函数体被源扫描提取全部 Self:: 族名；全族 summary 非空且见证履约：行为覆盖表每族携带内嵌凭据/标识 witness 与期望（Absent/Redacted/RoundTrip）；融合单走与两遍形态逐字节一致：深树/数组/嵌套敏感键/内联凭据长串/空键名等八类形态
  当 审计与 rollout 投影谓词逐字节一致：分别经 shadow_audit::is_audit_event 与 EventKind::is_audit_event；源扫描族覆盖守卫：对照 audit_family_cases 行为覆盖表；全族 summary 非空且见证履约：逐族 project；融合单走与两遍形态逐字节一致：sanitize_value 与退役两遍参考实现逐一对照
  那么 以下各条同时成立：
    - 审计与 rollout 投影谓词逐字节一致：两谓词逐族结果一致（同源于 protocol 单源）；Error 族在集、ToolResult 族不在集
    - 源扫描族覆盖守卫：每族至少一条行为见证案——新收录族不进表即红（防 catch-all 空 summary 静默落地）
    - 全族 summary 非空且见证履约：每条 summary 非空；Absent/Redacted 族不含 witness、RoundTrip 族含 witness—— 透传臂配自由文本族、清洗缺口、字段静默丢弃均变红
    - 融合单走与两遍形态逐字节一致：输出逐字节相等——融合走不引入行为漂移

### Rule: append-file-lifecycle — 追加文件生命周期（contract 165）

场景: 头行先于首记录且全文件唯一 等 5 项见证
  测试:
    过滤: test_with_header_writes_header_before_first_record
    过滤: test_header_re_armed_after_external_removal
    过滤: test_export_bytes_newline_terminated
    过滤: test_header_line_escapes_session_id
    过滤: test_existing_loose_file_tightened_to_0600
    层级: 单元
  假设 头行先于首记录且全文件唯一：with_header 预装头行后连续追加同一条记录两次；外部删除后头行自愈：审计文件在会话中被外部 remove；导出字节逐行换行终结：单事件会话经 export_bytes 装配；头行 session id 转义防断行：session id 含双引号与反斜杠；已存在松权限文件 open 时收紧：预置 0644 审计文件
  当 头行先于首记录且全文件唯一：读回文件；外部删除后头行自愈：再次 append；导出字节逐行换行终结：检查末字节；头行 session id 转义防断行：header_line 构造；已存在松权限文件 open 时收紧：AuditLog::append 触发 open
  那么 以下各条同时成立：
    - 头行先于首记录且全文件唯一：首行含 format/version/session_id、记录紧随其后、全文恰一处 format 串、 逐行换行终结（与 serve writeln! 字节形状一致）
    - 外部删除后头行自愈：慢路径重开（link-count 检测）、新文件以头行起头、记录随后—— 记录不落入无头孤立 inode
    - 导出字节逐行换行终结：输出以换行终结、恰一行——与 serve writeln! 形状逐字节一致（contract 165）
    - 头行 session id 转义防断行：输出仍是合法 JSON、反序列化后 id 逐字节还原——id 不经格式插值（N-7）
    - 已存在松权限文件 open 时收紧：文件权限收紧为 0600——mode 标志只管创建期，已存在松文件终身收紧

### Rule: execution-faces — 执行面投影族

场景: 无门执行面命令与终态投影 等 6 项见证
  测试:
    过滤: test_audit_projects_bash_exec
    过滤: test_audit_projects_hook_failed_summary
    过滤: test_dream_events_in_audit_projection
    过滤: test_subagent_usage_in_audit_projection
    过滤: test_subagent_cache_guard_in_audit_projection
    过滤: test_spawn_records_depth_in_audit
    层级: 单元
  假设 无门执行面命令与终态投影：BashExec 事件含命令、SECRET-OUTPUT-BODY 输出与 exit 1 终态；另一事件 timed_out；钩子失败 summary 完整：HookFailed 事件携 hooks.pre_tool_use 标签、pre_tool_use 事件、分类 reason；dream 生命周期投影：DreamStarted trigger=manual、DreamFinished ok=true summary 内嵌内容；子代理用量归属投影：SubagentUsage 事件携 origin（agent_name=sub-1 归属）；子代理缓存守卫漂移警告投影：SubagentCacheGuard 事件携 previous/current 两个指纹；子代理深度链投影：三层 SubagentStart 链（depth 1/2/3）
  当 无门执行面命令与终态投影：project 投影；钩子失败 summary 完整：project 投影；dream 生命周期投影：project 投影；子代理用量归属投影：project 投影；子代理缓存守卫漂移警告投影：project 投影；子代理深度链投影：逐层 project
  那么 以下各条同时成立：
    - 无门执行面命令与终态投影：summary 含清洗后命令与 exit 1 终态、输出全文绝不进入 summary； 超时kill 的 summary 含 timeout 可区分于取消
    - 钩子失败 summary 完整：summary 完整含标签/事件/reason 三要素——不再有空 summary 行
    - dream 生命周期投影：started summary 含 trigger、finished summary 含 ok=true；LLM summary 正文 绝不进入审计 summary（记忆邻接内容导出边脱敏纪律）
    - 子代理用量归属投影：summary 含 subagent_usage reviewer (sub-1) 归属与 rounds=2—— 归属读信封 origin 记录（与 TUI 同面）
    - 子代理缓存守卫漂移警告投影：summary 含 subagent_cache_guard 标签与前缀稳定性两个指纹—— 操作者面前缀稳定性事实可审计
    - 子代理深度链投影：三层各得一条记录、summary 含递增 depth——仅从审计记录即可重建 spawn 树； 投影若丢 depth 此处即红

场景: Lua 运行报告成本形态投影（227）
  测试:
    过滤: test_audit_projects_lua_run_report
    层级: 单元
  假设 LuaRunReport 事件携 wall/cpu/mem 成本、terminal_output 内嵌凭据；另一事件无 cpu 样本
  当 project 投影
  那么 有样本 summary 含 wall/cpu/mem 成本形态、terminal 文本与错误体绝不进入； 无样本事件 cpu 为独立 n/a 标记（ms 后缀不粘附）

### Rule: hook-family-projection — 钩子族投影

场景: HookRewake 双臂投影 等 3 项见证
  标签: critical
  测试:
    过滤: test_audit_hook_rewake_family_projected
    过滤: test_audit_hooks_lua_kind_projected
    过滤: test_audit_hook_families_witness_lua_kind
    层级: 单元
  假设 HookRewake 双臂投影：blocking 臂携失败 outcome 与含凭据 output；silent 臂携 ok outcome 与含凭据 output；lua kind 钩子入 hook 族同规则：lua:init 标签的 HookRewake 与 HookFailed 各一条，对照 command kind 孪生；族表 lua 形态见证守卫：族表被遍历
  当 HookRewake 双臂投影：project 双臂；lua kind 钩子入 hook 族同规则：project 全部；族表 lua 形态见证守卫：检查 lua: 前缀钩子存在性
  那么 以下各条同时成立：
    - HookRewake 双臂投影：blocking summary 含 hook 标签/失败 outcome/woke the agent 且不含凭据； silent summary 含 ok、不含 woke the agent、不含凭据——output 尾（会话邻接子输出） 绝不进入 summary
    - lua kind 钩子入 hook 族同规则：lua 记录落 hook 族（非 catch-all）、lua 标签逐字往返、outcome/reason 同 command kind 规则脱敏；标签对齐后字段面逐字节一致
    - 族表 lua 形态见证守卫：至少一条 lua kind 钩子见证——族覆盖守卫保 lua 形态于投影证据之下

### Rule: record-timestamp — 记录时间戳（AU-5）

场景: 审计记录携带事件时间戳
  测试:
    过滤: test_record_carries_event_timestamp
    层级: 单元
  假设 UserPrompt 事件以当前时刻发出
  当 project 投影并解析 record.ts
  那么 ts 为合法 RFC 3339、与事件发出时刻偏差在 5 秒内—— 审计工件可回答 when，可排序可界定事件（非默认值填充）

### Rule: tool-summary-cap — 工具调用 summary 行帽（N-3）

场景: 超大载荷截断带显式 marker 且不泄漏 等 3 项见证
  测试:
    过滤: test_tool_summary_capped_with_marker
    过滤: test_tool_call_summary_gated_truncating_walk_is_byte_identical
    过滤: test_tool_call_summary_gated_cut_survives_a_char_split_at_the_byte_cap
    层级: 单元
  假设 超大载荷截断带显式 marker 且不泄漏：超帽载荷（纯 x 重复）、含内联秘超帽载荷、巨秘缩至帽下、正常小载荷四形态；门控截断单走与完整管线逐字节一致：超大 content（30 万字符）+ 内联 api_key 秘；字节帽中点多字节字符切分修复后仍一致：content 为单 ASCII 字节 + 15 万 CJK 字符（帽落在多字节字符中点）
  当 超大载荷截断带显式 marker 且不泄漏：project 投影；门控截断单走与完整管线逐字节一致：project 走门控臂；字节帽中点多字节字符切分修复后仍一致：project 走门控臂
  那么 以下各条同时成立：
    - 超大载荷截断带显式 marker 且不泄漏：行字符数有界、截断带显式 truncated marker；保留前缀是脱敏序列化（内联秘仍 <redacted>）；巨秘缩至帽下时 summary 整体保留（门按原始树量尺寸、只按脱敏后 summary 切割，与无门形态逐字节一致）；正常载荷无 marker
    - 门控截断单走与完整管线逐字节一致：summary 与「全量脱敏→sink 字节帽→UTF-8 修复→行帽切割」参考管线逐字节一致—— 门控臂不离开完整管线字节路径
    - 字节帽中点多字节字符切分修复后仍一致：UTF-8 修复后 summary 仍与参考管线逐字节一致——截断与未截断管线在修复后 字节形状上达成一致
