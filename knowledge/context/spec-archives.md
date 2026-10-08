# Spec Archive Summary

## Archived Specs

### shadow-095-m3-idle-message-single-source-and-retry-loop-hygiene

- Source: `specs/shadow-095-m3-idle-message-single-source-and-retry-loop-hygiene.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-095-m3-idle-message-single-source-and-retry-loop-hygiene.spec.md`
- Satisfies: ``
- Depends: `shadow-091-m3-anthropic-reliability-symmetry`
- Tags: `m3`, `review-fix`, `provider`, `core`, `class-level`, `done`
- Last verification: pass at 1791437524 (10/10 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - anthropic 循环耗尽上抛末次真实错误
  - core 分类消费同一常量（critical）
  - deepseek 循环终分支收敛零回归
  - drive_turn 文档注释与结构守卫一致（critical）
  - drive_turn 无不可达 TimedOut arm（critical）
  - idle 家族零回归
  - openai 循环终分支收敛零回归
  - phase 超时路径零回归
  - 三适配器无 retries-exhausted 字面量回潮
  - 常量在生产侧消费（critical）
- Test selectors:
  - test_anthropic_retries_exhausted_errors
  - test_drive_turn_doc_matches_091
  - test_drive_turn_match_arms_reachable
  - test_idle_timeout_family
  - test_max_retries_one_allows_one_retry
  - test_no_fabricated_retries_exhausted
  - test_openai_429_retries_with_backoff
  - test_phase_timeout_still_applies
  - test_stream_idle_timeout_kind_is_timeout
  - test_with_idle_timeout_uses_shared_constant

### shadow-096-m3-anthropic-tools-wire-translation

- Source: `specs/shadow-096-m3-anthropic-tools-wire-translation.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-096-m3-anthropic-tools-wire-translation.spec.md`
- Satisfies: ``
- Depends: `shadow-095-m3-idle-message-single-source-and-retry-loop-hygiene`
- Tags: `m3`, `review-fix`, `provider`, `anthropic`, `class-level`, `done`
- Last verification: pass at 1791437481 (7/7 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - 028 工具场景零回归
  - ToolRegistry → build_request → build_body 全链合法（critical）
  - request() 夹具改为 core 生产形状（critical）
  - skip_cache_write 变体工具 marker 落在翻译后形状（critical）
  - 断言 wire 无 function 包装键（critical）
  - 生产形状工具表翻译为 Anthropic wire 形状（critical）
  - 畸形工具条目跳过降级不 panic
- Test selectors:
  - test_end_to_end_anthropic_wire_tools
  - test_malformed_tool_entry_skipped
  - test_request_fixture_is_production_shape
  - test_skip_cache_write_tools_translated_marker
  - test_tools_breakpoint_on_last_tool
  - test_translate_tools_production_shape
  - test_wire_tools_no_function_wrapper

### shadow-097-m3-subagent-result-budget

- Source: `specs/shadow-097-m3-subagent-result-budget.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-097-m3-subagent-result-budget.spec.md`
- Satisfies: ``
- Depends: `shadow-096-m3-anthropic-tools-wire-translation`
- Tags: `m3`, `review-fix`, `core`, `subagent`, `class-level`, `done`
- Last verification: pass at 1791437481 (7/7 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - 026 结果封顶零回归
  - CJK 子代理结果不 4× 欠收（critical）
  - final 来自截断后事件流，不重复计费（critical）
  - 截断不切断多字节字符
  - 拉丁输入预算语义零回归（critical）
  - 每字节一次守卫（critical）
  - 纯 tool 无文本 → final 独立回退预算可达
- Test selectors:
  - test_cjk_result_budget_weighted
  - test_final_text_derived_from_capped_events_not_double_charged
  - test_latin_result_budget_unchanged
  - test_result_budget_charges_bytes_once
  - test_result_capped_1000
  - test_tool_only_turn_final_survives_independent_budget
  - test_truncation_stays_on_char_boundary

### shadow-098-m3-compaction-summary-cap-enforcement

- Source: `specs/shadow-098-m3-compaction-summary-cap-enforcement.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-098-m3-compaction-summary-cap-enforcement.spec.md`
- Satisfies: ``
- Depends: `shadow-097-m3-subagent-result-budget`
- Tags: `m3`, `review-fix`, `core`, `compaction`, `class-level`, `done`
- Last verification: pass at 1791437483 (8/8 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - compaction 仅摘要帽一处独立 20k 字面量（critical）
  - session-memory cap 一致性守卫（critical）
  - session-memory 摘要施加 SUMMARY_CAP_TOKENS（critical）
  - 截断不切断多字节字符
  - 拉丁输入截断零回归（critical）
  - 摘要 cap 20k 零回归
  - 最小保真门在截断前判定
  - 纯 CJK 摘要截断到 cap（critical）
- Test selectors:
  - test_compaction_cap_single_source
  - test_session_memory_and_full_share_cap
  - test_session_memory_min_gate_before_truncate
  - test_session_memory_summary_capped
  - test_summary_cap_20k
  - test_truncate_tokens_char_boundary
  - test_truncate_tokens_cjk_capped
  - test_truncate_tokens_latin_unchanged

### shadow-099-m3-role-alternation-after-failure

- Source: `specs/shadow-099-m3-role-alternation-after-failure.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-099-m3-role-alternation-after-failure.spec.md`
- Satisfies: ``
- Depends: `shadow-098-m3-compaction-summary-cap-enforcement`
- Tags: `m3`, `review-fix`, `core`, `anthropic`, `class-level`, `reference`, `done`
- Last verification: pass at 1791437528 (5/5 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - Cancelled / whole-turn 超时不注入
  - EmptyResponse 也注入（critical）
  - drive_turn 注入去重
  - provider 失败后下轮 user 上方有 assistant（critical）
  - 注入消息标记 sent 进入下一轮请求
- Test selectors:
  - test_cancel_and_timeout_do_not_inject_assistant
  - test_empty_response_injects_assistant
  - test_failed_turn_injects_assistant_error_message
  - test_failure_injection_deduplicated
  - test_injected_assistant_marked_sent

### shadow-100-m3-anthropic-resilience

- Source: `specs/shadow-100-m3-anthropic-resilience.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-100-m3-anthropic-resilience.spec.md`
- Satisfies: ``
- Depends: `shadow-099-m3-role-alternation-after-failure`
- Tags: `m3`, `review-fix`, `provider`, `anthropic`, `class-level`, `done`
- Last verification: pass at 1791437491 (10/10 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - 091/094 warm-up 零回归
  - Warming 中间态不重复触发
  - break 后快败（critical）
  - tool-优先会话 warm-up 不 400（critical）
  - warm_up 不参与熔断器
  - 多非系统消息的 warm-up 保留 marker 前缀（critical）
  - 并发首请求只发一个 warm-up（critical）
  - 成功恢复 breaker
  - 无合法前缀时 warm-up 降级不 400
  - 永久客户端错误不记 failure（critical）
- Test selectors:
  - test_anthropic_auth_error_does_not_trip_breaker
  - test_anthropic_breaker_opens_and_fast_fails
  - test_anthropic_breaker_recovers_on_success
  - test_concurrent_first_requests_single_warmup
  - test_warming_state_no_retrigger
  - test_warmup_no_legal_prefix_degrades
  - test_warmup_not_breaker_gated
  - test_warmup_passes_strict_endpoint
  - test_warmup_preserves_message_marker_prefix
  - test_warmup_tool_first_conversation_not_400

### shadow-101-m3-subagent-production-wiring

- Source: `specs/shadow-101-m3-subagent-production-wiring.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-101-m3-subagent-production-wiring.spec.md`
- Satisfies: ``
- Depends: `shadow-100-m3-anthropic-resilience`
- Tags: `m3`, `review-fix`, `core`, `cli`, `subagent`, `class-level`, `wiring`, `done`
- Last verification: pass at 1791437488 (7/7 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - 026 运行时零回归
  - 三模式共享接线单点
  - 生产 `task` 工具调用注册定义成功（critical）
  - 结构化 task 请求仍解析（critical）
  - 裸文本 prompt 原样透传（critical）
  - 运行时零回归
  - 默认 spec 装配（critical）
- Test selectors:
  - test_build_agent_shares_subagent_wiring
  - test_default_subagent_spec_wired
  - test_production_task_tool_invokes_subagent
  - test_task_runner_bare_prompt_passthrough
  - test_task_runner_caps_and_events
  - test_task_runner_structured_obj_resolves
  - test_task_spawns_by_name

### shadow-102-m3-compaction-production-trigger

- Source: `specs/shadow-102-m3-compaction-production-trigger.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-102-m3-compaction-production-trigger.spec.md`
- Satisfies: ``
- Depends: `shadow-101-m3-subagent-production-wiring`
- Tags: `m3`, `review-fix`, `core`, `cli`, `compaction`, `class-level`, `wiring`, `done`
- Last verification: pass at 1791437494 (8/8 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - 027 既有压缩场景零回归
  - 单轮一次压缩上限
  - 压缩失败尽力而为不中止轮
  - 微压缩孤儿工具结果守卫
  - 微压缩短路自动压缩
  - 空闲超时微压缩触发（critical）
  - 装配经 CLI 共享单点
  - 超阈值上下文自动压缩（critical）
- Test selectors:
  - test_auto_compaction_busy_skips_not_aborts
  - test_auto_compaction_fires_in_turn
  - test_auto_compaction_once_per_turn
  - test_auto_compaction_trigger
  - test_build_agent_wires_compactor
  - test_micro_compaction_fires_in_turn
  - test_micro_compaction_never_orphans_tool_results
  - test_micro_compaction_short_circuits_auto

### shadow-103-m3-memory-hardening-and-dead-surface

- Source: `specs/shadow-103-m3-memory-hardening-and-dead-surface.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-103-m3-memory-hardening-and-dead-surface.spec.md`
- Satisfies: ``
- Depends: `shadow-102-m3-compaction-production-trigger`
- Tags: `m3`, `review-fix`, `memory`, `provider`, `class-level`, `cleanup`, `done`
- Last verification: pass at 1791437534 (9/9 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - 025/028 零回归
  - anthropic 无独立摘要 cap 常量（critical）
  - append 与 dream 两写路径同源消毒（critical）
  - is_warmed_up 无消费者已删（critical）
  - name 含路径分隔符被拒（critical）
  - warmup_status 可观测面保留
  - 合法 name 消毒透明
  - 消毒函数单一来源守卫
  - 输出上限与摘要上限分离保留
- Test selectors:
  - test_append_and_index
  - test_is_warmed_up_removed
  - test_max_tokens_default_semantic_split
  - test_memory_dream_phase_sanitizes_names_too
  - test_memory_legal_name_passthrough
  - test_memory_name_rejects_path_traversal
  - test_memory_sanitize_single_source
  - test_no_anthropic_independent_summary_cap
  - test_warmup_status_observable

### shadow-104-m3-auto-compaction-preserves-unsent-user

- Source: `specs/shadow-104-m3-auto-compaction-preserves-unsent-user.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-104-m3-auto-compaction-preserves-unsent-user.spec.md`
- Satisfies: ``
- Depends: `shadow-102-m3-compaction-production-trigger`
- Tags: `m3`, `review-fix`, `core`, `compaction`, `class-level`, `request-shape`, `done`
- Last verification: pass at 1791437500 (7/7 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - Anthropic 请求形状守卫
  - compactor Busy 时未发送消息保留（异常路径）
  - micro 压缩保留未发送 user 消息
  - 压缩后摘要不吞未发送消息（反向实现捕获）
  - 微压缩 no-op 不发事件（2026-10-05 批3b修订新增）
  - 无未发送消息时行为不变（零回归）
  - 越阈自动压缩保留新注入 user 消息（critical）
- Test selectors:
  - test_auto_compaction_busy_keeps_unsent_user
  - test_auto_compaction_fires_in_turn
  - test_auto_compaction_preserves_unsent_user_prompt
  - test_auto_compaction_unsent_never_in_summary
  - test_end_to_end_anthropic_nonempty_messages_after_compact
  - test_micro_compact_noop_emits_no_event
  - test_micro_compaction_keeps_unsent_user

### shadow-105-m3-subagent-result-budget-fallback-discriminator

- Source: `specs/shadow-105-m3-subagent-result-budget-fallback-discriminator.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-105-m3-subagent-result-budget-fallback-discriminator.spec.md`
- Satisfies: ``
- Depends: `shadow-097-m3-subagent-result-budget`
- Tags: `m3`, `review-fix`, `core`, `subagent`, `class-level`, `budget`, `done`
- Last verification: pass at 1791437496 (5/5 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - child 失败轮不产生回落注入（异常路径）
  - 工具载荷耗尽预算后最终文本与事件面一致（critical）
  - 文本部分计费不被回落覆盖
  - 纯 tool 轮回落保留（097 授权形态）
  - 组合 cap 反向实现捕获
- Test selectors:
  - test_child_failure_no_fallback_injection
  - test_combined_parent_visible_within_cap
  - test_partially_charged_final_not_refunded
  - test_tool_heavy_turn_final_matches_capped_events
  - test_tool_only_turn_final_survives_independent_budget

### shadow-106-m3-compaction-event-identity

- Source: `specs/shadow-106-m3-compaction-event-identity.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-106-m3-compaction-event-identity.spec.md`
- Satisfies: ``
- Depends: `shadow-102-m3-compaction-production-trigger`
- Tags: `m3`, `review-fix`, `core`, `protocol`, `compaction`, `class-level`, `event-identity`, `done`
- Last verification: pass at 1791437500 (5/5 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - micro 轮 reason 为 time
  - seq 硬编码结构守卫（反向实现捕获）
  - 协议 reason 词汇包含 time
  - 显式 /compact 轮 reason 为 manual（零回归）
  - 自动压缩轮事件身份合法（critical）
- Test selectors:
  - test_auto_compaction_event_identity
  - test_compact_session_manual_reason_unchanged
  - test_compaction_seq_not_fixed
  - test_micro_compaction_event_reason_time
  - test_protocol_compaction_reason_vocab_includes_time

### shadow-107-m3-placeholder-dedup-any-assistant

- Source: `specs/shadow-107-m3-placeholder-dedup-any-assistant.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-107-m3-placeholder-dedup-any-assistant.spec.md`
- Satisfies: ``
- Depends: `shadow-099-m3-role-alternation-after-failure`
- Tags: `m3`, `review-fix`, `core`, `class-level`, `role-alternation`, `done`
- Last verification: pass at 1791437539 (6/6 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - 占位符冻结语义不变
  - 同文占位符去重保留
  - 尾部为 assistant 文本时失败不追加占位符（critical）
  - 尾部为 assistant_tool_calls 时失败不追加占位符
  - 尾部为 user 时失败仍注入占位符（099 主职责）
  - 零回归——099 既有场景原样通过
- Test selectors:
  - test_failed_turn_injects_assistant_error_message
  - test_failure_after_assistant_text_no_placeholder
  - test_failure_after_assistant_tool_calls_no_placeholder
  - test_failure_injection_deduplicated
  - test_injected_assistant_marked_sent

### shadow-108-m3-backoff-predicate-single-source

- Source: `specs/shadow-108-m3-backoff-predicate-single-source.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-108-m3-backoff-predicate-single-source.spec.md`
- Satisfies: ``
- Depends: `shadow-100-m3-anthropic-resilience`
- Tags: `m3`, `review-fix`, `provider`, `class-level`, `single-source`, `done`
- Last verification: pass at 1791437505 (5/5 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - anthropic 熔断器行为不变（零回归）
  - deepseek 熔断器行为不变（零回归）
  - 三适配器共用同一谓词（critical）
  - 共享谓词裁决定稿
  - 零回归——既有熔断器测试原样通过
- Test selectors:
  - test_anthropic_auth_error_does_not_trip_breaker
  - test_anthropic_breaker_opens_and_fast_fails
  - test_auth_error_does_not_open_circuit
  - test_backoff_is_permanent_client_error_verdicts
  - test_breaker_predicate_single_source

### shadow-109-m3-memory-index-name-coordinates

- Source: `specs/shadow-109-m3-memory-index-name-coordinates.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-109-m3-memory-index-name-coordinates.spec.md`
- Satisfies: ``
- Depends: `shadow-103-m3-memory-hardening-and-dead-surface`
- Tags: `m3`, `review-fix`, `memory`, `class-level`, `single-source`, `done`
- Last verification: pass at 1791437502 (6/6 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - dream 后索引格式统一（零回归）
  - trim 名 append 的文件与索引坐标一致
  - 同名重复 append 索引单行（critical）
  - 索引写盘为统一格式（file-output 维度）
  - 索引行格式单源守卫（反向实现捕获，2026-09-23 修订为跨 crate；同日二次修订范围与去重形态）
  - 非法名仍拒绝（零回归）
- Test selectors:
  - test_append_and_index
  - test_append_same_topic_dedups_index
  - test_append_trimmed_name_index_matches_file
  - test_index_file_lines_uniform_format
  - test_index_line_single_source
  - test_memory_name_rejects_path_traversal

### shadow-110-m3-compaction-inputs-production-wiring

- Source: `specs/shadow-110-m3-compaction-inputs-production-wiring.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-110-m3-compaction-inputs-production-wiring.spec.md`
- Satisfies: ``
- Depends: `shadow-102-m3-compaction-production-trigger`, `shadow-101-m3-subagent-production-wiring`
- Tags: `m3`, `review-fix`, `cli`, `sdk`, `core`, `class-level`, `wiring`, `done`
- Last verification: pass at 1791437505 (5/5 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - CLI 三模式经 core 装配单源（critical）
  - SDK AgentHarness 装配 subagent + compactor
  - file_state 从会话事件重建
  - summary path 生产派生（resume 会话）
  - 无会话目录时降级不崩（异常路径）
- Test selectors:
  - test_agent_without_session_dir_still_wires
  - test_build_agent_shares_subagent_wiring
  - test_file_state_rebuilt_from_session_events
  - test_resume_agent_derives_session_summary_path
  - test_sdk_harness_wires_runtime_capabilities

### shadow-111-m3-review-test-effectiveness

- Source: `specs/shadow-111-m3-review-test-effectiveness.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-111-m3-review-test-effectiveness.spec.md`
- Satisfies: ``
- Depends: `shadow-102-m3-compaction-production-trigger`, `shadow-100-m3-anthropic-resilience`, `shadow-101-m3-subagent-production-wiring`
- Tags: `m3`, `review-fix`, `test`, `class-level`, `test-effectiveness`, `done`
- Last verification: pass at 1791437543 (5/5 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - 101 no-op 记录修正
  - rpc 反绕过守卫恢复有效
  - warm-up 测试可观测断言
  - 时钟注入贯穿组合体（critical）
  - 时钟错配反向捕获
- Test selectors:
  - test_build_agent_shares_subagent_wiring
  - test_micro_compaction_clock_injected_guard
  - test_micro_compaction_fires_in_turn
  - test_task_runner_bare_prompt_passthrough
  - test_warmup_not_breaker_gated

### shadow-112-m3-role-alternation-timeout-chain

- Source: `specs/shadow-112-m3-role-alternation-timeout-chain.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-112-m3-role-alternation-timeout-chain.spec.md`
- Satisfies: ``
- Depends: `shadow-107-m3-placeholder-dedup-any-assistant`, `shadow-099-m3-role-alternation-after-failure`
- Tags: `m3`, `review-fix`, `core`, `class-level`, `role-alternation`, `done`
- Last verification: pass at 1791437508 (4/4 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - prune 移除 orphan 后补偿 assistant
  - user 尾部失败仍注入占位符（零回归）
  - 超时切断工具段后下轮请求无同角色相邻（critical）
  - 超时轮自身不注入保留（零回归）
- Test selectors:
  - test_cancel_and_timeout_do_not_inject_assistant
  - test_failed_turn_injects_assistant_error_message
  - test_prune_orphan_restores_alternation
  - test_timeout_dropped_tool_segment_next_request_alternates

### shadow-113-m3-subagent-tool-only-result-reachability

- Source: `specs/shadow-113-m3-subagent-tool-only-result-reachability.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-113-m3-subagent-tool-only-result-reachability.spec.md`
- Satisfies: ``
- Depends: `shadow-105-m3-subagent-result-budget-fallback-discriminator`, `shadow-097-m3-subagent-result-budget`
- Tags: `m3`, `review-fix`, `core`, `subagent`, `class-level`, `budget`, `done`
- Last verification: pass at 1791437510 (4/4 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - child 失败无注入（异常路径）
  - 工具轮子代理结果到达父会话（critical）
  - 文本轮行为不变（零回归）
  - 聚合结果受独立预算约束
- Test selectors:
  - test_child_failure_no_fallback_injection
  - test_tool_heavy_turn_final_matches_capped_events
  - test_tool_only_turn_injects_tool_result_summary
  - test_tool_only_turn_result_budget_applies

### shadow-114-m3-micro-preserves-file-state

- Source: `specs/shadow-114-m3-micro-preserves-file-state.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-114-m3-micro-preserves-file-state.spec.md`
- Satisfies: ``
- Depends: `shadow-104-m3-auto-compaction-preserves-unsent-user`, `shadow-110-m3-compaction-inputs-production-wiring`
- Tags: `m3`, `review-fix`, `core`, `compaction`, `class-level`, `file-state`, `done`
- Last verification: pass at 1791437511 (4/4 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - Busy 时 file-state 不动（异常路径）
  - micro 轮保留 file-state 公告（critical）
  - micro 轮后 self.file_state 不丢失
  - 无 file-state 时行为不变（零回归）
- Test selectors:
  - test_micro_busy_keeps_file_state
  - test_micro_compaction_fires_in_turn
  - test_micro_compaction_keeps_self_file_state
  - test_micro_compaction_preserves_file_state_announcement

