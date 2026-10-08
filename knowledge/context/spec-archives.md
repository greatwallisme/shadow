# Spec Archive Summary

## Archived Specs

### shadow-115-m3-compaction-trigger-zero-copy

- Source: `specs/shadow-115-m3-compaction-trigger-zero-copy.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-115-m3-compaction-trigger-zero-copy.spec.md`
- Satisfies: ``
- Depends: `shadow-104-m3-auto-compaction-preserves-unsent-user`
- Tags: `m3`, `review-fix`, `core`, `compaction`, `class-level`, `efficiency`, `done`
- Last verification: pass at 1791443492 (3/3 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - 借用化后无触发轮仍正常运行（异常路径）
  - 无触发轮零深拷贝（critical）
  - 触发后 restore 语义不变（零回归）
- Test selectors:
  - test_auto_compaction_preserves_unsent_user_prompt
  - test_compact_for_turn_borrow_path_runs_turn
  - test_compact_for_turn_no_full_copy_when_idle

### shadow-116-m3-warmup-prefix-cost-alignment

- Source: `specs/shadow-116-m3-warmup-prefix-cost-alignment.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-116-m3-warmup-prefix-cost-alignment.spec.md`
- Satisfies: ``
- Depends: `shadow-100-m3-anthropic-resilience`
- Tags: `m3`, `review-fix`, `provider`, `anthropic`, `class-level`, `caching`, `done`
- Last verification: pass at 1791443490 (3/3 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - tool-first resume 前缀段一致（critical）
  - 无 user 降级保留（零回归）
  - 长会话成本文档化
- Test selectors:
  - test_warmup_no_legal_prefix_degrades
  - test_warmup_prefix_alignment_tool_tail
  - test_warmup_prefix_docs_note_cost

### shadow-117-m3-compaction-counter-seeding

- Source: `specs/shadow-117-m3-compaction-counter-seeding.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-117-m3-compaction-counter-seeding.spec.md`
- Satisfies: ``
- Depends: `shadow-106-m3-compaction-event-identity`
- Tags: `m3`, `review-fix`, `core`, `class-level`, `lifecycle`, `done`
- Last verification: pass at 1791443498 (4/4 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - resume 会话 compact 计数器种子化（critical）
  - 推导辅助单源
  - 无历史压缩事件时计数器从 0（异常路径）
  - 结构守卫
- Test selectors:
  - test_compact_counter_seeding_guard
  - test_compact_counter_zero_without_history
  - test_last_compact_index_extracts
  - test_resume_seeds_compact_counter

### shadow-118-m3-review-tail-cleanups

- Source: `specs/shadow-118-m3-review-tail-cleanups.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-118-m3-review-tail-cleanups.spec.md`
- Satisfies: ``
- Depends: `shadow-110-m3-compaction-inputs-production-wiring`, `shadow-109-m3-memory-index-name-coordinates`
- Tags: `m3`, `review-fix`, `core`, `cli`, `sdk`, `memory`, `class-level`, `cleanup`, `done`
- Last verification: pass at 1791443495 (5/5 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - file_state 去重确定性
  - harness context 与执行一致
  - micro 触发后 last_assistant_at 重置（critical）
  - resume file_state 数据源单次加载
  - settle 非法名不部分写（异常路径；2026-10-07 M1.2 改绑）
- Test selectors:
  - test_dream_settle_refused_file_kept_and_diagnosed
  - test_file_state_from_events_dedup_deterministic
  - test_micro_compaction_resets_idle_clock
  - test_resume_attach_uses_loaded_events
  - test_sdk_harness_context_matches_execution

### shadow-119-m4-redaction-shape-completeness

- Source: `specs/shadow-119-m4-redaction-shape-completeness.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-119-m4-redaction-shape-completeness.spec.md`
- Satisfies: ``
- Depends: `shadow-049-m1r4-redaction-audit`, `shadow-031-auth-audit`
- Tags: `m4`, `review-fix`, `audit`, `security`, `class-level`, `redaction`, `done`
- Last verification: pass at 1791443508 (9/9 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - JSON 值内转义引号不泄漏（critical）
  - YAML 续行值被脱敏
  - block scalar 体被脱敏
  - 单行形状零回归
  - 折叠续行（非空值的缩进续行）被脱敏（critical）
  - 无值键不误吞下一键行
  - 未闭合引号/孤立转义不 panic（异常路径）
  - 空行间隔续行被脱敏
  - 键表单源静态缓存（结构守卫）
- Test selectors:
  - test_sanitize_blank_line_continuation_value
  - test_sanitize_block_scalar_body
  - test_sanitize_folded_continuation_value
  - test_sanitize_json_escaped_quote_value
  - test_sanitize_key_without_value_keeps_next_key
  - test_sanitize_text_basic_forms
  - test_sanitize_truncated_quote_no_panic
  - test_sanitize_yaml_continuation_value
  - test_sensitive_keys_cached_once

### shadow-120-m4-ssh-security-resource-class

- Source: `specs/shadow-120-m4-ssh-security-resource-class.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-120-m4-ssh-security-resource-class.spec.md`
- Satisfies: ``
- Depends: `shadow-030-ssh-remote`
- Tags: `m4`, `review-fix`, `ssh`, `security`, `class-level`, `resource`, `done`
- Last verification: pass at 1791443510 (12/12 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - EOF 之后到达的 ExitStatus 被接受（critical）
  - Windows home 解析不静默禁用校验
  - exec 期限随工具超时注入
  - known_hosts 不匹配拒绝连接（critical）
  - known_hosts 缺失时告警事件可见
  - write_file 排空循环接受 EOF 后的 ExitStatus
  - 截断标志可判别
  - 截断标记不因多字节字符 panic
  - 正常路径零回归
  - 空路径立即报错
  - 远端输出超 cap 截断
  - 通道关闭无 ExitStatus 报错
- Test selectors:
  - test_ssh_empty_path_rejected
  - test_ssh_exec_cjk_cap_no_panic
  - test_ssh_exec_close_without_status_errors
  - test_ssh_exec_deadline_follows_tool_timeout
  - test_ssh_exec_output_capped
  - test_ssh_exec_roundtrip
  - test_ssh_exec_status_after_eof_accepted
  - test_ssh_exec_truncation_flag_distinguishes
  - test_ssh_host_key_warning_without_known_hosts
  - test_ssh_known_hosts_mismatch_rejects
  - test_ssh_known_hosts_windows_home_fallback
  - test_ssh_write_file_status_after_eof

### shadow-121-m4-ssh-production-wiring

- Source: `specs/shadow-121-m4-ssh-production-wiring.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-121-m4-ssh-production-wiring.spec.md`
- Satisfies: ``
- Depends: `shadow-120-m4-ssh-security-resource-class`, `shadow-032-linux-sandbox`
- Tags: `m4`, `review-fix`, `wiring`, `class-level`, `cli`, `core`, `done`
- Last verification: pass at 1791443513 (5/5 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - ssh exec 过权限管道
  - ssh 工具注册可达（critical）
  - ssh 输出过清洗管道
  - 接线守卫（crate 依赖 + 单点注册）
  - 无配置时返回明确错误
- Test selectors:
  - test_ssh_tool_output_sanitized
  - test_ssh_tool_permission_pipeline
  - test_ssh_tool_registered_in_registry
  - test_ssh_tool_without_config_errors
  - test_ssh_wiring_guard

### shadow-122-m4-subprocess-output-cap-class

- Source: `specs/shadow-122-m4-subprocess-output-cap-class.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-122-m4-subprocess-output-cap-class.spec.md`
- Satisfies: ``
- Depends: `shadow-032-linux-sandbox`
- Tags: `m4`, `review-fix`, `core`, `class-level`, `resource`, `done`
- Last verification: pass at 1791443181 (5/5 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - local_shell 大输出截断
  - spawn 失败返回错误（异常路径）
  - 收集面家族守卫
  - 正常路径零回归
  - 沙箱内无限输出截断（critical）
- Test selectors:
  - test_child_collect_spawn_failure_errors
  - test_child_output_collection_guard
  - test_local_direct_stderr_combined
  - test_local_shell_output_capped
  - test_sandbox_unbounded_output_capped

### shadow-123-m4-ws-seq-session-level

- Source: `specs/shadow-123-m4-ws-seq-session-level.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-123-m4-ws-seq-session-level.spec.md`
- Satisfies: ``
- Depends: `shadow-029-remote-server`
- Tags: `m4`, `review-fix`, `server`, `class-level`, `protocol`, `done`
- Last verification: pass at 1791443514 (4/4 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - 单连接语义零回归
  - 结构守卫（无局部计数器）
  - 重连后 seq 不重号（critical）
  - 错误帧同用会话序
- Test selectors:
  - test_ws_error_frame_session_seq
  - test_ws_reconnect_seq_continues
  - test_ws_seq_session_level_guard
  - test_ws_single_connection_seq_monotonic

### shadow-124-m4-ssh-tool-gate-boundary-class

- Source: `specs/shadow-124-m4-ssh-tool-gate-boundary-class.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-124-m4-ssh-tool-gate-boundary-class.spec.md`
- Satisfies: ``
- Depends: `shadow-121-m4-ssh-production-wiring`, `shadow-032-linux-sandbox`
- Tags: `m4`, `review-fix`, `class-level`, `core`, `security`, `done`
- Last verification: pass at 1791443528 (15/15 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - 121 既有场景原样通过
  - exec 评估文本带工具前缀
  - read 被拒绝规则拦截
  - subagent 子上下文复制 ssh
  - with_ssh 注入点完整装配
  - write 评估文本同构
  - 三动作家族全表
  - 同上下文多次调用复用会话
  - 拨号失败不缓存
  - 换行 path 单行化
  - 未知动作零拨号（critical）
  - 沙箱激活时拒绝执行
  - 生产装配的子上下文携带全部继承面
  - 缺参零拨号
  - 连接中断丢弃缓存（critical）
- Test selectors:
  - test_ssh_context_with_ssh_wires_slot
  - test_ssh_tool_exec_permission_text
  - test_ssh_tool_gate_family_table
  - test_ssh_tool_missing_arg_no_dial
  - test_ssh_tool_path_singlelined_in_evaluation
  - test_ssh_tool_permission_pipeline
  - test_ssh_tool_read_permission_pipeline
  - test_ssh_tool_rejects_when_sandbox_active
  - test_ssh_tool_session_evicted_on_exec_error
  - test_ssh_tool_session_failure_not_cached
  - test_ssh_tool_session_reused
  - test_ssh_tool_unknown_action_no_dial
  - test_ssh_tool_write_permission_text
  - test_subagent_context_carries_ssh
  - test_wire_assembly_child_context_carries_inherited_faces

### shadow-125-m4-ssh-config-endpoint-resolution

- Source: `specs/shadow-125-m4-ssh-config-endpoint-resolution.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-125-m4-ssh-config-endpoint-resolution.spec.md`
- Satisfies: ``
- Depends: `shadow-121-m4-ssh-production-wiring`
- Tags: `m4`, `review-fix`, `core`, `cli`, `class-level`, `done`
- Last verification: pass at 1791443530 (15/15 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - agent 优先于 key_path
  - host 类型错误报 Invalid
  - key_path 类型错误报 Invalid
  - port 边界合法
  - ~ 展开 key_path
  - ~user/ 前缀报 Invalid
  - 字符串 port 报 Invalid
  - 无 [ssh] 段 → Unconfigured
  - 无主配置文件时相对 key_path 报 Invalid
  - 无配置明确错误语义不变
  - 相对 key_path 按配置目录解析
  - 缺 host → Incomplete 点名缺失键
  - 缺 user → Incomplete 点名缺失键
  - 裸 ~ 展开为 home
  - 越界 port 报 Invalid
- Test selectors:
  - test_ssh_config_agent_flag_precedence
  - test_ssh_config_incomplete_missing_host
  - test_ssh_config_incomplete_missing_user
  - test_ssh_config_invalid_host_type
  - test_ssh_config_invalid_key_path_type
  - test_ssh_config_invalid_port_out_of_range
  - test_ssh_config_invalid_port_string
  - test_ssh_config_key_path_bare_tilde
  - test_ssh_config_key_path_no_main_dir_invalid
  - test_ssh_config_key_path_relative_to_config_dir
  - test_ssh_config_key_path_tilde_expansion
  - test_ssh_config_key_path_user_prefix_invalid
  - test_ssh_config_port_bounds_valid
  - test_ssh_config_unconfigured_class
  - test_ssh_tool_without_config_errors

### shadow-126-m4-sandbox-process-tree-kill

- Source: `specs/shadow-126-m4-sandbox-process-tree-kill.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-126-m4-sandbox-process-tree-kill.spec.md`
- Satisfies: ``
- Depends: `shadow-032-linux-sandbox`, `shadow-122-m4-subprocess-output-cap-class`
- Tags: `m4`, `review-fix`, `sandbox`, `class-level`, `done`
- Last verification: pass at 1791443069 (7/7 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - Container 模式超时错误不宣称清理完成
  - bwrap 内层进程随 bwrap 死亡
  - 截断后排空阶段超时杀灭进程树
  - 收割阶段期限触发同样组杀（R8）
  - 既有场景原样通过
  - 超时参数生效
  - 超时路径杀灭进程树（critical）
- Test selectors:
  - test_sandbox_bwrap_tree_cleanup
  - test_sandbox_container_timeout_honest
  - test_sandbox_daemonize_reap_deadline
  - test_sandbox_drain_timeout_kills_process_group
  - test_sandbox_run_timeout_parameter
  - test_sandbox_timeout_kills_process_group
  - test_sandbox_unbounded_output_capped

### shadow-127-m4-child-output-cap-drain-semantics

- Source: `specs/shadow-127-m4-child-output-cap-drain-semantics.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-127-m4-child-output-cap-drain-semantics.spec.md`
- Satisfies: ``
- Depends: `shadow-122-m4-subprocess-output-cap-class`, `shadow-126-m4-sandbox-process-tree-kill`
- Tags: `m4`, `review-fix`, `class-level`, `core`, `sandbox`, `hooks`, `lua`, `done`
- Last verification: pass at 1791443545 (13/13 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - 043 超时组杀期望更新为目标行为
  - 122 既有场景原样通过
  - daemonize 形状收割有界
  - gate exec 期限可注入
  - hook 输出超限截断且 hook 正常完成
  - lua 进程输出有界截断且成功保留
  - 家族守卫扫描面与常量单源
  - 截断后继续排空的输出量不回流
  - 沙箱同构语义
  - 沙箱收割期限触发组杀
  - 流式命令有界返回且最终被杀灭
  - 生产路径内层期限先于外层 drop（critical）
  - 输出超限的有限命令自然完成（critical）
- Test selectors:
  - test_bash_deadline_inner_returns_partial
  - test_bash_timeout_kills_child
  - test_child_output_collection_guard
  - test_collect_child_output_daemonize_reap_bounded
  - test_collect_child_output_drain_discards
  - test_gate_exec_timeout_injectable
  - test_hook_run_output_capped
  - test_local_shell_large_output_success
  - test_local_shell_output_capped
  - test_local_shell_streaming_run_timeout
  - test_sandbox_daemonize_reap_deadline
  - test_sandbox_large_output_success
  - test_shadow_process_output_capped

### shadow-128-m4-ssh-sdk-wiring-test-shape

- Source: `specs/shadow-128-m4-ssh-sdk-wiring-test-shape.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-128-m4-ssh-sdk-wiring-test-shape.spec.md`
- Satisfies: ``
- Depends: ``
- Tags: `m4`, `review-fix`, `wiring`, `sdk`, `test-shape`, `class-level`, `r9`, `collection-family`, `sandbox`, `done`
- Last verification: pass at 1791443550 (18/18 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - daemonize 形状测试组杀收割
  - exec 错误翻译单测
  - gate 传透 cwd
  - gated_context 不读 config
  - sleep 探针唯一时长
  - 不朽生产者宽限中止
  - 储备为封顶减半且小于期限
  - 守卫 Drop 直接 libc kill
  - 守卫覆盖 local_shell 区域
  - 恰好 64KiB 不标截断
  - 既有场景原样通过
  - 有限超量命令宽限内自然结束（回归护栏）
  - 沙箱超时消息报实际生效期限
  - 注入点装配 ssh 端点
  - 生产路径经映射执行（非字符串 grep）
  - 结果映射单测
  - 缝位置守卫
  - 超 cap 仍标截断（回归护栏）
- Test selectors:
  - test_collect_child_output_daemonize_reap_bounded
  - test_collect_child_output_drain_discards
  - test_collect_child_output_post_cap_grace_kills_immortal
  - test_family_guard_scans_local_shell
  - test_live_session_error_translation
  - test_live_session_result_mapping
  - test_reap_reserve_bounded
  - test_sandbox_gate_honors_cwd
  - test_sandbox_guard_kills_via_libc_no_subprocess
  - test_sandbox_timeout_kills_process_group
  - test_sandbox_timeout_message_matches_effective_deadline
  - test_sdk_context_with_ssh
  - test_sdk_gated_context_no_config
  - test_shadow_process_output_capped
  - test_shadow_process_output_exact_cap_no_marker
  - test_ssh_dial_seam_guard
  - test_ssh_production_mapping_executed
  - test_ssh_tool_registered_in_registry

### shadow-129-m4-bash-shell-command-prefix

- Source: `specs/shadow-129-m4-bash-shell-command-prefix.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-129-m4-bash-shell-command-prefix.spec.md`
- Satisfies: `REQ-SHADOW-019`
- Depends: ``
- Tags: `m4`, `feature`, `pending`, `tools`, `bash`, `config`, `security-key`, `done`
- Last verification: pass at 1791443551 (6/6 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - 前缀保留 shell 环境（真实执行实证）
  - 启发式仅对模型命令
  - 拼接后输出面回归护栏
  - 无配置零回归
  - 沙箱内前缀受限
  - 项目层覆盖被拒
- Test selectors:
  - test_bash_command_prefix_is_security_key
  - test_bash_command_prefix_output_surface
  - test_bash_command_prefix_permission_scope
  - test_bash_command_prefix_sandbox_boundary
  - test_bash_command_prefix_sources_env
  - test_bash_no_prefix_default

### shadow-130-m4-tui-keyboard-protocol

- Source: `specs/shadow-130-m4-tui-keyboard-protocol.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-130-m4-tui-keyboard-protocol.spec.md`
- Satisfies: `REQ-SHADOW-009`
- Depends: ``
- Tags: `m4`, `feature`, `pending`, `tui`, `env`, `terminal`, `keyboard`, `done`
- Last verification: pass at 1791443557 (6/6 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - Ctrl+字母与纯字母区分
  - panic 也恢复（不留协议状态）
  - 支持终端启用增强
  - 正常退出 Pop
  - 管道/CI 不启用
  - 超时/不支持回退
- Test selectors:
  - test_interactive_precise_key_dispatch
  - test_keyboard_probe_applicable_non_tty
  - test_keyboard_probe_parses_supported
  - test_keyboard_probe_timeout_degrades
  - test_terminal_guard_keyboard_enhancement_pop_on_exit
  - test_terminal_guard_keyboard_enhancement_pop_on_panic

### shadow-131-m4-tui-visual-overhaul

- Source: `specs/shadow-131-m4-tui-visual-overhaul.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-131-m4-tui-visual-overhaul.spec.md`
- Satisfies: `REQ-SHADOW-009`
- Depends: ``
- Tags: `m4`, `feature`, `tui`, `render`, `visual`, `responsive`, `animation`, `markdown`, `done`
- Last verification: pass at 1791443591 (44/44 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - ANSI 回放等价（真实后端 == 测试 golden）
  - Ctrl+C 双按退出与中断
  - PTY ANSI 输出含颜色
  - PTY 端到端会话（真实子进程）
  - header 纯品牌行且状态词驻活动行（2026-09-23 修订）
  - idle 帧活动行显 idle（2026-09-23 常驻化）
  - model 与 ctx% 恒显
  - prompt 渲染
  - 三态状态符
  - 三色级字形
  - 代码块内部空行渲染恰一空行
  - 会话级 golden 矩阵（穷举真实路径）
  - 全宽度矩阵不 panic
  - 内容区 Saved/Improved 横幅（2026-09-23 三次修订新增）
  - 动画帧序列 golden
  - 动画帧序列（不等真实时间）
  - 单入口守卫（渲染/键路由无分叉）
  - 单行可读摘要
  - 块级语法渲染
  - 宽屏内容区全宽渲染
  - 帮助内容完整
  - 帮助开关
  - 整帧 golden 快照
  - 斜杠命令退出
  - 时长分级格式
  - 有序列表编号递增
  - 有序列表起始号与嵌套
  - 极矮终端丢弃活动行
  - 极窄只剩必显
  - 样式契约逐元素
  - 活动指示驻输入栏上方行（2026-09-21 迁移, critical）
  - 流式表格 holdback
  - 状态栏黄色 dreaming... 随起随灭（critical）
  - 空白提示行渲染恰一空行
  - 窄屏分段折行
  - 翻页键滚动
  - 行内语法渲染
  - 记忆注入渲染为 reminder 样式块
  - 超时可感知
  - 跨尺寸滚动保持
  - 运行中 ⌃C 中断
  - 通栏底部与前缀
  - 闪烁节拍 1Hz 无频闪
  - 静默工作全模式可见闪烁（critical）
- Test selectors:
  - test_activity_blink_cadence_holds_within_phase
  - test_activity_glyph_blinks_in_every_color_mode
  - test_activity_glyph_frame_sequence_differs
  - test_activity_glyph_truecolor_ansi_static
  - test_activity_indicator_renders_above_input
  - test_activity_label_elapsed_over_threshold_warns
  - test_activity_label_tiered_duration_format
  - test_footer_narrow_wraps_all_segments_visible
  - test_golden_session_scenario_matrix
  - test_header_drops_model_footer_keeps
  - test_idle_frame_activity_row_shows_idle
  - test_key_router_ctrl_c_double_exit
  - test_key_router_ctrl_c_interrupts_running
  - test_key_router_page_keys_still_scroll
  - test_key_router_question_help_toggle
  - test_key_router_slash_quit_exit
  - test_markdown_block_heading_bold_code_blockquote
  - test_markdown_code_block_blank_line_renders_one_row
  - test_markdown_inline_code_link_em
  - test_markdown_ordered_list_increments_item_numbers
  - test_markdown_ordered_list_start_number_and_nesting
  - test_markdown_table_holdback_unclosed_off_screen
  - test_memory_recall_injected_renders_as_notice
  - test_memory_saved_banner_rendered
  - test_pty_ansi_replay_matches_testbackend_golden
  - test_pty_e2e_session_scripted_keys
  - test_render_activity_frame_sequence_golden
  - test_render_all_widths_no_panic
  - test_render_extreme_narrow_model_ctx_only
  - test_render_footer_stats_model_ctx_always_visible
  - test_render_golden_frame_snapshot_scenes
  - test_render_help_overlay_lists_exit_scroll_slash
  - test_render_input_prompt_visible
  - test_render_pty_ansi_smoke_colors
  - test_render_resize_keeps_scroll_position
  - test_render_single_entry_guard
  - test_render_style_contract_elements
  - test_render_tool_status_ok_err_pending
  - test_render_user_block_background
  - test_render_wide_screen_full_width_content
  - test_short_terminal_drops_activity_row
  - test_status_bar_yellow_dreaming_starts_and_clears
  - test_tool_arg_summary_extraction
  - test_user_blank_line_renders_one_row

### shadow-132-m4-tui-input-review-fix

- Source: `specs/shadow-132-m4-tui-input-review-fix.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-132-m4-tui-input-review-fix.spec.md`
- Satisfies: `REQ-SHADOW-009`
- Depends: ``
- Tags: `m4`, `fix`, `tui`, `input`, `probe`, `render`, `done`
- Last verification: pass at 1791443573 (17/17 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - 0 宽终端整帧渲染不 panic
  - 0 宽输入区无光标不 panic（C3 回归）
  - EOF 与读错误立即返回假
  - PTY 端到端粘贴渲染
  - WouldBlock 至期限返回假
  - enable 失败降级不退场
  - 光标位于末行文本末尾（单源，C4 回归）
  - 动态高度封顶滚动
  - 协商后置接线（结构守卫）
  - 后置协商对称恢复
  - 响应分片累积
  - 响应首读即达
  - 持续数据越过期限即止（C1 回归）
  - 换行输入多行渲染
  - 空 prompt 输入行仍可见
  - 粘贴多行完整入 prompt
  - 超宽文本按格断行
- Test selectors:
  - test_caret_position_clamped_and_zero_width
  - test_caret_position_multiline_last_row
  - test_key_router_paste_inserts_whole_text
  - test_probe_negotiation_after_guard_structural
  - test_probe_read_loop_deadline_while_data_flows
  - test_probe_read_loop_eof_and_error
  - test_probe_read_loop_response_found
  - test_probe_read_loop_split_frame
  - test_probe_read_loop_would_block_until_deadline
  - test_pty_e2e_bracketed_paste_chinese_input
  - test_render_input_multiline_rows
  - test_render_input_prompt_visible
  - test_render_input_rows_capped_scrolled
  - test_render_zero_width_input_no_panic
  - test_terminal_guard_post_enter_enable_failure_degrades
  - test_terminal_guard_post_enter_keyboard_enhancement
  - test_wrap_cells_cjk_and_ascii

### shadow-133-m4-tool-deadline-spawn-race-fix

- Source: `specs/shadow-133-m4-tool-deadline-spawn-race-fix.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-133-m4-tool-deadline-spawn-race-fix.spec.md`
- Satisfies: ``
- Depends: ``
- Tags: `m4`, `fix`, `core`, `tooling`, `deadline`, `race`, `done`
- Last verification: pass at 1791443599 (6/6 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - inner deadline 不随 spawn 后移（确定性回归测试）
  - 慢 spawn 下 graceful 路径仍胜（原失败回归）
  - 慢 spawn 下截断 marker 仍胜（原失败回归）
  - 既有 128 grace 语义不回归
  - 既有 128 期限语义不回归
  - 既有 cap 排空语义不回归
- Test selectors:
  - test_bash_deadline_inner_returns_partial
  - test_bash_timeout_kills_child
  - test_collect_child_output_daemonize_reap_bounded
  - test_collect_child_output_deadline_anchored_before_spawn
  - test_collect_child_output_drain_discards
  - test_collect_child_output_post_cap_grace_kills_immortal

### shadow-134-m4-config-init-sample

- Source: `specs/shadow-134-m4-config-init-sample.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-134-m4-config-init-sample.spec.md`
- Satisfies: ``
- Depends: ``
- Tags: `m4`, `fix`, `cli`, `config`, `contract`, `done`
- Last verification: pass at 1791443577 (4/4 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - 冻结快照与活表面在 v2 一致
  - 已存在 shadow.toml 时拒绝且字节不变
  - 样例可被 ConfigLoader 解析（round-trip）
  - 空目录生成样例并输出路径
- Test selectors:
  - test_cli_contract_stable
  - test_config_init_refuses_to_overwrite_existing
  - test_config_init_sample_round_trips_through_loader
  - test_config_init_writes_sample_to_cwd

