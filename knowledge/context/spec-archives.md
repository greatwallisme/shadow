# Spec Archive Summary

## Archived Specs

### shadow-055-m1r5-provider-sse

- Source: `specs/shadow-055-m1r5-provider-sse.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-055-m1r5-provider-sse.spec.md`
- Satisfies: ``
- Depends: `shadow-004-provider-deepseek`, `shadow-045-m1r4-provider-reliability`
- Tags: `m1`, `review-fix`, `provider`, `done`
- Last verification: pass at 1791435578 (8/8 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - EOF 中断 flush 遗留 tool_use（critical）
  - 共享与 anthropic 解析器坏帧行为一致（critical）
  - 双 usage 帧不双记 TurnUsage（critical）
  - 同 chunk 带 content 与 tool_calls 时文本保留（critical）
  - 工具块中流时 ping 不 flush 累积器（critical）
  - 有终止符的超大事件被拒（critical）
  - 能力声明需 usage 而流缺 usage → 报错（critical）
  - 非 JSON data 帧返回 BadFrame（critical）
- Test selectors:
  - test_anthropic_bad_json_frame_errors
  - test_anthropic_eof_flushes_pending_tool_use
  - test_anthropic_ping_keeps_tool_accumulator
  - test_chat_completions_usage_dedup
  - test_delta_content_with_tool_calls_preserved
  - test_missing_usage_error_surfaced
  - test_parsers_bad_frame_behavior_consistent
  - test_sse_terminated_huge_event_capped

### shadow-056-m1r5-provider-credential

- Source: `specs/shadow-056-m1r5-provider-credential.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-056-m1r5-provider-credential.spec.md`
- Satisfies: ``
- Depends: `shadow-004-provider-deepseek`, `shadow-036-m1r3-credential-resume`, `shadow-045-m1r4-provider-reliability`
- Tags: `m1`, `review-fix`, `provider`, `security`, `done`
- Last verification: pass at 1791435583 (9/9 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - 404 模型不存在不打开熔断（critical）
  - 5xx/429 仍计失败触发熔断
  - auth file 空 api_key 视为未配置（critical）
  - deepseek/openai/anthropic 三适配器尾斜杠均归一（critical）
  - env 空白键回退下一来源（critical）
  - max_retries=1 执行一次重试（critical）
  - 坏 auth 文件显式报错（critical）
  - 预热在生产路径被调用（critical）
  - 默认 max_retries=3 允许 3 次重试
- Test selectors:
  - test_404_does_not_trip_circuit_breaker
  - test_5xx_still_trips_breaker
  - test_all_adapters_base_url_normalized
  - test_anthropic_warm_up_invoked_production
  - test_auth_file_blank_key_treated_absent
  - test_default_max_retries_allows_three
  - test_env_whitespace_key_falls_through
  - test_from_auth_file_malformed_errors
  - test_max_retries_one_allows_one_retry

### shadow-057-m1r5-session-store

- Source: `specs/shadow-057-m1r5-session-store.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-057-m1r5-session-store.spec.md`
- Satisfies: ``
- Depends: `shadow-003-session-persistence`, `shadow-036-m1r3-credential-resume`, `shadow-046-m1r4-session-store`
- Tags: `m1`, `review-fix`, `persistence`, `done`
- Last verification: pass at 1791435583 (13/13 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - ToolCall 与 UserPrompt/PermissionDenied 脱敏同源同级（critical）
  - 劈裂多字节字符的尾行不 brick 会话（critical）
  - 命令串内 Bearer 凭证被脱敏（critical）
  - 并发双写方 append 不产生重复 seq（critical）（2026-09-28 RO-5 修订：
  - 撕裂尾行 trim 后追加 seq 连续
  - 撕裂尾行不计入 count_events（critical）
  - 新建会话 header 立即在盘且可加载（critical）（2026-09-28 RO-8 修订
  - 无换行尾部后追加不产生拼接坏行（critical）
  - 普通命令文本保持可读
  - 热路径追加不整文件重数（critical）（2026-09-28 bff91a2 复审 F-4 修订
  - 计数缓存热路径上的单事件追加 seq 正确（critical）（2026-09-28 RO-8④
  - 超限会话文件拒绝加载（critical）
  - 跨实例（跨进程 flock 面）append 不产生重复 seq（2026-09-28 RO-5
- Test selectors:
  - test_append_after_no_newline_tail_no_concat
  - test_append_after_torn_tail_seq_continuous
  - test_appends_land_on_warm_count_cache
  - test_concurrent_append_no_duplicate_seq
  - test_concurrent_cross_instance_append_no_duplicate_seq
  - test_count_events_skips_torn_tail
  - test_create_session_header_present_and_loadable
  - test_export_keeps_benign_command
  - test_export_redaction_same_source_across_events
  - test_export_redacts_token_in_command_string
  - test_oversized_session_rejected
  - test_torn_multibyte_tail_recoverable
  - test_warm_cache_appends_do_not_reread_file

### shadow-058-m1r5-config-layer

- Source: `specs/shadow-058-m1r5-config-layer.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-058-m1r5-config-layer.spec.md`
- Satisfies: ``
- Depends: `shadow-008-config-layer`, `shadow-047-m1r4-config-layer`
- Tags: `m1`, `review-fix`, `config`, `security`, `done`
- Last verification: pass at 1791435584 (13/13 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - SecurityKeyPolicy 有生产消费者
  - [Provider] 与 [provider] 并存报错或确定性合并（critical）
  - api_key_env 变更要求重启
  - is_security_key 委托 SecurityKeyPolicy（critical）
  - 全部真实凭据类变更均要求重启（critical）
  - 受信项目本地层普通键仍生效
  - 幻影 api_key_file 分支移除
  - 指向项目外的符号链接 include 被拒（critical）
  - 数组含非字符串项不静默丢弃
  - 整数 enabled 报配置错误（critical）
  - 未受信项目本地层安全键被剥离（critical）
  - 长写入过程中不触发 reload（critical）
  - 项目内真实 include 仍生效
- Test selectors:
  - test_all_credential_classes_require_restart
  - test_api_key_env_change_requires_restart
  - test_bool_type_mismatch_errors
  - test_case_variant_section_collision_diagnosed
  - test_include_inside_project_works
  - test_include_symlink_escape_rejected
  - test_is_security_key_delegates_single_source
  - test_no_phantom_api_key_file_leaf
  - test_security_key_policy_has_consumer
  - test_string_array_type_mismatch_errors
  - test_trusted_local_layer_normal_keys_apply
  - test_untrusted_local_layer_security_keys_stripped
  - test_watcher_flushes_on_quiescence

### shadow-059-m1r5-cli-modes

- Source: `specs/shadow-059-m1r5-cli-modes.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-059-m1r5-cli-modes.spec.md`
- Satisfies: ``
- Depends: `shadow-009-cli-modes`, `shadow-048-m1r4-cli-modes`
- Tags: `m1`, `review-fix`, `cli`, `done`
- Last verification: pass at 1791435590 (11/11 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - --continue 无会话输出 ok:false JSON
  - --no-approve 下 bash 拒绝（critical）
  - Ctrl-C 后下一 prompt 正常执行（critical）
  - provider 失败显示错误（critical）
  - resume 会话 agent 有记忆且新轮持久化（critical）
  - resume 失败输出 ok:false JSON
  - run 裸 --resume 输出 ok:false JSON
  - 全部前置失败路径均输出 ok:false JSON（critical）
  - 成功路径 stdout 仅 JSON
  - 批请求按元素处理
  - 通知不回响应（critical）
- Test selectors:
  - test_interactive_ctrl_c_then_next_prompt_works
  - test_interactive_no_approve_denies_bash
  - test_interactive_resume_seeds_agent_and_persists
  - test_interactive_turn_error_visible
  - test_rpc_batch_processed_per_element
  - test_rpc_notification_no_response
  - test_run_json_all_pre_turn_failures_emit_report
  - test_run_json_bare_resume_reports
  - test_run_json_continue_empty_store_reports
  - test_run_json_resume_failure_emits_report
  - test_run_json_success_stdout_only_json

### shadow-060-m1r5-tui-wiring

- Source: `specs/shadow-060-m1r5-tui-wiring.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-060-m1r5-tui-wiring.spec.md`
- Satisfies: ``
- Depends: `shadow-010-tui-framework`, `shadow-011-tui-env-adaptation`, `shadow-050-m1r4-tui-wiring`
- Tags: `m1`, `review-fix`, `tui`, `done`
- Last verification: pass at 1791435592 (9/9 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - stdin 管道时降级 Plain（critical）
  - 内容以 ++ 开头的变更行标 Add（critical）
  - 无换行长流单行被截断（critical）
  - 未手动滚动时新内容可见（critical）
  - 海量工具调用卡片不无界增长（critical）
  - 用户手动滚动后不强制跟随
  - 真实文件头仍标 Other
  - 短内容不露出空行
  - 长单行可滚到底（critical）
- Test selectors:
  - test_diff_add_line_starting_plusplus_classified_add
  - test_diff_file_header_still_other
  - test_long_wrapped_line_scrollable_to_bottom
  - test_manual_scroll_stops_follow
  - test_open_line_truncated_not_unbounded
  - test_piped_stdin_mode_not_tui
  - test_short_content_clamp_no_blank_rows
  - test_streaming_auto_follows_bottom
  - test_tool_cards_evict_oldest

### shadow-061-m1r6-permission-security

- Source: `specs/shadow-061-m1r6-permission-security.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-061-m1r6-permission-security.spec.md`
- Satisfies: ``
- Depends: `shadow-007-permission-model`, `shadow-035-m1r3-permission-security`, `shadow-042-m1r4-permission-security`, `shadow-052-m1r5-permission-security`
- Tags: `m1`, `review-fix`, `security`, `done`
- Last verification: pass at 1791435593 (10/10 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - 单引号内 $(...) 仍惰性
  - 双引号内 $(...) 命令替换被拦截（critical）
  - 双引号内 $(curl|sh) 下载执行被拦截（critical）
  - 双引号内反引号命令替换被拦截（critical）
  - 双引号内算术展开不误伤
  - 双引号内纯字面控制符不误伤
  - 引号内分号 grep 仍 Allow（不误伤回归）
  - 拆词器在双引号内拆分 $( 与反引号
  - 裸命令替换仍被拦截
  - 转义反引号与转义 $( 在双引号内仍惰性
- Test selectors:
  - test_double_quote_arithmetic_still_safe
  - test_double_quote_backtick_not_safe
  - test_double_quote_dollar_paren_not_safe
  - test_double_quote_download_exec_not_safe
  - test_double_quote_literal_semicolon_still_safe
  - test_escaped_substitution_in_double_quote_inert
  - test_quoted_semicolon_grep_not_ask
  - test_single_quote_dollar_paren_inert
  - test_split_segments_double_quote_command_substitution
  - test_unquoted_command_substitution_not_safe

### shadow-062-m1r6-cache-flags-wiring

- Source: `specs/shadow-062-m1r6-cache-flags-wiring.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-062-m1r6-cache-flags-wiring.spec.md`
- Satisfies: ``
- Depends: `shadow-005-cache-discipline`, `shadow-020-cache-diagnostics`, `shadow-027-compaction`, `shadow-051-m1r4-cache-diagnostics`, `shadow-054-m1r5-core-loop`
- Tags: `m1`, `review-fix`, `cache-discipline`, `done`
- Last verification: pass at 1791435592 (8/8 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - 压缩重热轮不影响稳态命中率
  - 工具集变化后系统提示重建且指纹改变（critical）
  - 工具集未变化时系统提示保持冻结
  - 清空门闩使指纹回到空哈希
  - 生产入口翻转门闩改变指纹（critical）
  - 空键门闩写入被拒绝
  - 调用压缩钩子后下一轮标记为 post-compact（critical）
  - 门闩首写锁定语义保持
- Test selectors:
  - test_agent_latch_flip_changes_fingerprint
  - test_clear_latches_resets_fingerprint
  - test_compact_hook_marks_next_turn_post_compact
  - test_latch_first_write_wins_via_agent
  - test_post_compact_turn_excluded_from_steady_rate
  - test_set_latch_rejects_empty_key
  - test_system_prompt_stable_when_toolset_unchanged
  - test_toolset_change_rebuilds_system_prompt_via_loop

### shadow-063-m1r7-process-substitution

- Source: `specs/shadow-063-m1r7-process-substitution.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-063-m1r7-process-substitution.spec.md`
- Satisfies: ``
- Depends: `shadow-007-permission-model`, `shadow-052-m1r5-permission-security`, `shadow-061-m1r6-permission-security`
- Tags: `m1`, `review-fix`, `security`, `done`
- Last verification: pass at 1791435600 (11/11 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - > 后接空白的重定向不拆分
  - allowlist 前缀不自动放行进程替换（critical）
  - 全部命令替换/进程替换形态经 safe 动词不得 Safe（critical，表驱动）
  - 单引号内 $( 与引号内分号仍 Allow（061 回归）
  - 单引号内 <( 仍惰性
  - 双引号内 $( 命令替换仍被拦截（061 回归）
  - 双引号内 <( 仍惰性
  - 双引号内反引号命令替换仍被拦截（061 回归）
  - 拆词器对每个执行形态都拆分（结构守卫）
  - 白名单条目保持、只读动词仍 Safe
  - 非执行构造保持 Safe（负例，表驱动）
- Test selectors:
  - test_allowlist_chain_guard_process_substitution
  - test_double_quote_backtick_still_blocked
  - test_double_quote_command_substitution_still_blocked
  - test_double_quote_process_substitution_inert
  - test_non_executing_forms_stay_safe
  - test_quoted_data_still_safe_regression
  - test_redirect_with_space_not_split
  - test_safe_whitelist_verbs_unchanged
  - test_shell_execution_forms_not_safe
  - test_single_quote_process_substitution_inert
  - test_split_segments_handles_every_documented_form

### shadow-064-m1r7-resume-dangling-toolcall

- Source: `specs/shadow-064-m1r7-resume-dangling-toolcall.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-064-m1r7-resume-dangling-toolcall.spec.md`
- Satisfies: ``
- Depends: `shadow-003-session-persistence`, `shadow-036-m1r3-credential-resume`, `shadow-044-m1r4-core-loop`
- Tags: `m1`, `review-fix`, `correctness`, `resume`, `done`
- Last verification: pass at 1791435600 (8/8 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - 中断会话经 resume 后首个续轮请求无悬挂 tool_calls（集成）
  - 全解析会话重建结果与现状一致（回归）
  - 全部失败形状的重建输出满足配对不变量（critical，表驱动）
  - 悬挂事件写入磁盘会话文件后 resume 净化（file-output 覆盖）
  - 有正文的悬挂段保留正文、清空调用（critical）
  - 纯悬挂 ToolCall（无正文）不进入重建消息（critical）
  - 部分解析批量只保留已解析调用
  - 重建路径内建 well-formedness 断言（结构守卫）
- Test selectors:
  - test_dangling_toolcall_persisted_to_file_then_resume_cleans
  - test_interrupted_session_resume_continuation_wellformed
  - test_reconstruct_drops_dangling_tool_call
  - test_reconstruct_keeps_text_of_interrupted_segment
  - test_reconstruct_normal_resume_unchanged
  - test_reconstruct_output_always_wellformed
  - test_reconstruct_partial_batch_keeps_resolved_only
  - test_reconstruct_wellformedness_guard_active

### shadow-065-m1r7-interactive-persist

- Source: `specs/shadow-065-m1r7-interactive-persist.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-065-m1r7-interactive-persist.spec.md`
- Satisfies: ``
- Depends: `shadow-009-cli-modes`, `shadow-031-auth-audit`, `shadow-048-m1r4-cli-modes`
- Tags: `m1`, `review-fix`, `correctness`, `persistence`, `done`
- Last verification: pass at 1791435600 (7/7 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - 交互 turn 后会话 JSONL 含用户提示（critical）
  - 交互会话 resume 重建 user-first 会话
  - 失败 turn 的终态事件持久化到会话（critical）
  - 成功 turn 与提示各写一次、不重复
  - 持久化入口与 run.rs 事件构造语义一致
  - 持有会话存储的注入模式均产生 UserPrompt 事件（critical，表驱动）
  - 结构性守卫：每个生产注入点有对称持久化（结构守卫）
- Test selectors:
  - test_inject_sites_have_symmetric_persist
  - test_interactive_failed_turn_persists_terminal_events
  - test_interactive_persist_helper_shared_with_run
  - test_interactive_prompt_written_exactly_once
  - test_interactive_resume_reconstructs_user_first
  - test_interactive_turn_persists_user_prompt
  - test_prompt_persistence_symmetric_across_modes

### shadow-066-m1r7-compaction-fork-wiring

- Source: `specs/shadow-066-m1r7-compaction-fork-wiring.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-066-m1r7-compaction-fork-wiring.spec.md`
- Satisfies: ``
- Depends: `shadow-027-compaction`, `shadow-062-m1r6-cache-flags-wiring`, `shadow-003-session-persistence`, `shadow-014-slash-commands`
- Tags: `m1`, `review-fix`, `wiring`, `compaction`, `done`
- Last verification: pass at 1791435601 (9/9 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - /compact 斜杠命令可派发（critical）
  - /compact 时 fork 零点且 child 续号正确（critical，027 修订）
  - compact_session 替换会话消息并追加压缩事件（critical）
  - fork 未知父会话返回错误（错误路径）
  - fork 父链 resume 端到端（回归）
  - 交互命令入口路由 /compact 到压缩路径
  - 压缩与 fork 入口均有生产调用者（critical，结构守卫）
  - 可达性守卫能抓回已知死机制（守卫有效）
  - 生产构造经 provider 完成压缩（2026-09-29 修订：生产生成器 = 027 修订的
- Test selectors:
  - test_compact_fork_unknown_parent_errors
  - test_compact_forks_session_and_child_continues
  - test_compact_session_replaces_messages_and_marks_post_compact
  - test_compact_slash_command_dispatch
  - test_compaction_fork_have_production_callers
  - test_fork_resume_chain_end_to_end
  - test_interactive_compact_command_wires_compact_session
  - test_production_generator_default_compacts_via_provider
  - test_reachability_guard_detects_dead_mechanism

### shadow-067-m1r7-interrupt-behavior

- Source: `specs/shadow-067-m1r7-interrupt-behavior.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-067-m1r7-interrupt-behavior.spec.md`
- Satisfies: ``
- Depends: `shadow-006-tool-system`, `shadow-043-m1r4-tool-pipeline`
- Tags: `m1`, `review-fix`, `correctness`, `tooling`, `done`
- Last verification: pass at 1791435606 (5/5 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - Block 在途调用解决前后续调用不启动（critical）
  - Block/Cancel 行为差异（行为回归）
  - ToolDefinition 全部字段在编排路径被读取（critical，结构守卫）
  - 同参数 Cancel 工具仍超时（对照）
  - 慢 Block 工具在每调用超时内未完成仍得到真实结果（critical）
- Test selectors:
  - test_block_tool_blocks_subsequent_calls
  - test_block_tool_runs_to_completion_on_slow
  - test_block_vs_cancel_behavior_difference
  - test_cancel_tool_times_out_on_slow
  - test_tool_definition_fields_all_consumed

### shadow-068-m1r7-core-efficiency

- Source: `specs/shadow-068-m1r7-core-efficiency.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-068-m1r7-core-efficiency.spec.md`
- Satisfies: ``
- Depends: `shadow-020-cache-diagnostics`, `shadow-043-m1r4-tool-pipeline`, `shadow-005-cache-discipline`
- Tags: `m1`, `review-fix`, `efficiency`, `done`
- Last verification: pass at 1791435610 (10/10 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - spill 文件删除后聚合预算仍正确计量（critical）
  - spill 文件删除后聚合预算仍正确计量（行为回归）
  - 多阶段请求消息序列与全量重建逐字节一致（critical）
  - 失败 turn 后 last_events 含错误事件（回归）
  - 成功 turn 不克隆 last_events
  - 携带计数与字符数一致
  - 窗口内稳态命中率与破坏检测仍正确
  - 计量路径不调用整文件读取（critical，结构守卫）
  - 记录数封顶
  - 请求体缓存跨 turn 不残留
- Test selectors:
  - test_aggregate_budget_no_disk_read
  - test_diagnostics_records_bounded
  - test_diagnostics_window_rate_and_break_correct
  - test_failed_turn_last_events_contains_error
  - test_request_body_cache_resets_per_turn
  - test_request_body_matches_full_rebuild_across_phases
  - test_spilled_bytes_counted_without_reading_file
  - test_spilled_count_matches_char_count
  - test_successful_turn_does_not_grow_last_events

### shadow-069-m1r7-execpolicy-efficiency

- Source: `specs/shadow-069-m1r7-execpolicy-efficiency.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-069-m1r7-execpolicy-efficiency.spec.md`
- Satisfies: ``
- Depends: `shadow-007-permission-model`, `shadow-061-m1r6-permission-security`
- Tags: `m1`, `review-fix`, `efficiency`, `done`
- Last verification: pass at 1791435604 (4/4 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - 判定路径不自行二次拆词（critical，结构守卫）
  - 安全命令单次拆词仍 Allow
  - 拆词次数收敛为每次评估一次（结构约束）
  - 链式命令经单次拆词仍正确拒绝（critical）
- Test selectors:
  - test_chained_command_single_split_equivalent
  - test_evaluate_raw_splits_once
  - test_judgement_paths_do_not_resplit
  - test_safe_command_single_split_equivalent

### shadow-070-m1r7-cli-efficiency

- Source: `specs/shadow-070-m1r7-cli-efficiency.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-070-m1r7-cli-efficiency.spec.md`
- Satisfies: ``
- Depends: `shadow-009-cli-modes`, `shadow-048-m1r4-cli-modes`
- Tags: `m1`, `review-fix`, `efficiency`, `done`
- Last verification: pass at 1791435606 (5/5 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - resume 渲染的历史与 store 一致
  - seed 返回的事件与 store.resume 逐项一致（critical）
  - 一次 resume 启动只读文件一次（行为证明）
  - 未知/损坏会话的 seed 仍返回错误且不落空渲染
  - 渲染侧使用 seed 事件且不再二次 resume（结构约束）
- Test selectors:
  - test_resume_renders_restored_history
  - test_resume_restores_without_second_resume_call
  - test_resume_seed_error_surfaces
  - test_resume_startup_reads_file_once
  - test_seed_returns_events_matching_store_resume

### shadow-071-m1r7-tui-efficiency

- Source: `specs/shadow-071-m1r7-tui-efficiency.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-071-m1r7-tui-efficiency.spec.md`
- Satisfies: ``
- Depends: `shadow-010-tui-framework`, `shadow-050-m1r4-tui-wiring`
- Tags: `m1`, `review-fix`, `efficiency`, `done`
- Last verification: pass at 1791435613 (7/7 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - resize 后高度重算
  - 内容变更入口全部触发缓存失效（critical，结构守卫）
  - 内容变更后缓存失效、高度反映新内容（critical）
  - 内容未变时连续渲染复用缓存（结构约束）
  - 多帧渲染输出与未缓存基线一致（回归）
  - 对未知 call_id 展开/折叠不污染缓存（错误路径）
  - 展开卡片参数行缓存且不陈旧
- Test selectors:
  - test_render_cache_invalidated_on_all_mutation_sites
  - test_render_output_equivalent_across_frames
  - test_toggle_unknown_card_does_not_poison_cache
  - test_tool_card_args_cached_and_not_stale
  - test_unchanged_render_reuses_cache
  - test_wrapped_height_recomputes_on_resize
  - test_wrapped_height_updates_after_push_delta

### shadow-072-m1r7-invariant-guards

- Source: `specs/shadow-072-m1r7-invariant-guards.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-072-m1r7-invariant-guards.spec.md`
- Satisfies: ``
- Depends: `shadow-002-core-loop`, `shadow-003-session-persistence`, `shadow-007-permission-model`, `shadow-009-cli-modes`, `shadow-020-cache-diagnostics`
- Tags: `m1`, `review-fix`, `invariants`, `done`
- Last verification: pass at 1791435620 (10/10 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - 任意事件形状重建满足配对不变量（critical）
  - 全部字段被执行路径读取（critical）
  - 守卫测试集随工作区测试常驻
  - 已知死机制被守卫抓住（critical）
  - 悬挂形状被断言拦截
  - 持有会话存储的注入模式均对称持久化（critical）
  - 新增字段未消费即失败
  - 新增注入模式未配持久化即失败
  - 白名单 API 显式豁免
  - 白名单变更须显式理由（守卫自守）
- Test selectors:
  - guard_allowlist_changes_require_explicit_reason
  - guard_cli_prompt_persistence_symmetric
  - guard_cli_prompt_symmetry_rejects_unpaired_inject
  - guard_detects_known_dead_mechanism
  - guard_resume_reconstruction_always_wellformed
  - guard_resume_reconstruction_rejects_dangling
  - guard_suite_runs_with_workspace_tests
  - guard_tool_definition_field_consumption_rejects_unread
  - guard_tool_definition_fields_all_consumed
  - guard_zero_production_caller_allowlist_explicit

### shadow-073-m1r8-compact-fork-continuation

- Source: `specs/shadow-073-m1r8-compact-fork-continuation.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-073-m1r8-compact-fork-continuation.spec.md`
- Satisfies: ``
- Depends: `shadow-066-m1r7-compaction-fork-wiring`, `shadow-003-session-persistence`, `shadow-065-m1r7-interactive-persist`
- Tags: `m1`, `review-fix`, `session`, `compaction`, `wiring`, `done`
- Last verification: pass at 1791435615 (10/10 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - /compact 后下一条 prompt 写入 child 会话（critical）
  - Compaction 事件持久化失败时指针不切换（错误路径）
  - fork 失败时指针不切换且错误可见（错误路径）
  - rpc agent.compact 豁免不回归（负例，066 豁免决策的覆盖）
  - 修复后守卫通过（阴性证明）
  - 切换语义被结构性约束（指针切换不可绕过）
  - 压缩后的后续 turn 事件批量写入 child
  - 守卫抓回本断层（守卫有效，阳性证明）
  - 无会话存储时行为不变（负例）
  - 连续两次 /compact 形成 fork 链
- Test selectors:
  - test_compact_command_signature_requires_session_slot
  - test_compact_event_persist_failure_no_half_switch
  - test_compact_fork_failure_keeps_parent_session
  - test_compact_switches_session_and_next_prompt_writes_child
  - test_compact_without_store_compacts_in_memory
  - test_guard_detects_dropped_fork_session_id
  - test_guard_fork_session_id_consumed_after_fix
  - test_post_compact_turns_append_to_child
  - test_repeated_compact_forks_from_child
  - test_rpc_compact_stores_no_session

### shadow-074-m1r8-redirect-target-family-guard

- Source: `specs/shadow-074-m1r8-redirect-target-family-guard.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-074-m1r8-redirect-target-family-guard.spec.md`
- Satisfies: ``
- Depends: `shadow-007-permission-model`, `shadow-052-m1r5-permission-security`, `shadow-061-m1r6-permission-security`, `shadow-063-m1r7-process-substitution`
- Tags: `m1`, `review-fix`, `security`, `execpolicy`, `permission`, `done`
- Last verification: pass at 1791435618 (11/11 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - HOME 归一化覆盖波浪号与变量
  - 判定链按序生效（deny 规则 → 本守卫 → safe 启发式）
  - 启动配置与凭证族重定向被拒
  - 守卫能抓回旧形态（阳性证明）
  - 家族表可扩展走单源路径（结构 + 行为）
  - 已批准前缀不能豁免敏感重定向
  - 引号内的重定向符号是数据（负例，061/063 语义不回归）
  - 敏感路径字面量不允许散落正则（结构守卫）
  - 良性重定向不回归（负例）
  - 认证文件重定向被拒（critical，探针复现用例）
  - 重定向形态族全覆盖（表驱动）
- Test selectors:
  - test_approved_prefix_with_sensitive_redirect_demoted
  - test_benign_redirect_stays_safe
  - test_family_table_extension_single_source
  - test_quoted_redirect_operator_is_data
  - test_redirect_guard_precedence_chain
  - test_redirect_home_normalization
  - test_redirect_operator_forms_all_covered
  - test_redirect_to_auth_files_dangerous
  - test_redirect_to_shell_and_credential_targets
  - test_sensitive_targets_single_source
  - test_single_source_guard_detects_scattered_literal

