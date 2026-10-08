# Spec Archive Summary

## Archived Specs

### shadow-075-m1r8-policy-and-turn-semantics

- Source: `specs/shadow-075-m1r8-policy-and-turn-semantics.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-075-m1r8-policy-and-turn-semantics.spec.md`
- Satisfies: ``
- Depends: `shadow-007-permission-model`, `shadow-063-m1r7-process-substitution`, `shadow-002-core-loop`, `shadow-027-compaction`
- Tags: `m1`, `review-fix`, `execpolicy`, `core-loop`, `semantics`, `done`
- Last verification: pass at 1791437305 (8/8 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - Compaction 事件使用专用 turn id（critical）
  - resume 的 last_turn 不因压缩事件回退（回归）
  - 两判定式结构一致（守卫）
  - 压缩后下一个真实 turn id 不受影响
  - 压缩忙时返回错误不静默（错误路径）
  - 双引号内行为不回归（负例）
  - 裸位置命令替换仍拆词（负例，061 不回归）
  - 裸位置算术展开不再拆词（critical）
- Test selectors:
  - test_arithmetic_exemption_single_source
  - test_bare_arithmetic_expansion_not_split
  - test_bare_command_substitution_still_splits
  - test_compact_busy_returns_error
  - test_compaction_event_has_dedicated_turn_id
  - test_double_quoted_arithmetic_unchanged
  - test_resume_last_turn_ignores_compaction_prefix
  - test_turn_id_after_compaction_unaffected

### shadow-076-m1r8-prefix-clone-and-persist-invariant

- Source: `specs/shadow-076-m1r8-prefix-clone-and-persist-invariant.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-076-m1r8-prefix-clone-and-persist-invariant.spec.md`
- Satisfies: ``
- Depends: `shadow-068-m1r7-core-efficiency`, `shadow-065-m1r7-interactive-persist`, `shadow-072-m1r7-invariant-guards`
- Tags: `m1`, `review-fix`, `efficiency`, `core`, `altitude`, `done`
- Last verification: pass at 1791437305 (8/8 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - submit_prompt 语义 = inject + 事件构造
  - wire 字节稳定门禁不回归（回归）
  - 命中路径不再全量克隆（critical）
  - 增量与全量重建字节等价（等价性，critical）
  - 守卫能抓回散点形态（阳性证明）
  - 生产调用点全部走单入口（critical，结构守卫）
  - 空 prompt 拒绝语义保持（错误路径）
  - 缓存失效路径正确重建
- Test selectors:
  - test_ci_guard_steady_state_prefix_stable
  - test_incremental_request_matches_full_rebuild
  - test_prompt_entry_guard_detects_scattered_inject
  - test_prompt_submission_single_production_entry
  - test_request_cache_hit_no_full_prefix_clone
  - test_request_cache_invalidation_rebuilds
  - test_submit_prompt_injects_and_builds_event
  - test_submit_prompt_rejects_empty

### shadow-077-m2-lua-plugin-trust-hardening

- Source: `specs/shadow-077-m2-lua-plugin-trust-hardening.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-077-m2-lua-plugin-trust-hardening.spec.md`
- Satisfies: ``
- Depends: `shadow-015-lua-runtime`, `shadow-016-lua-stdlib`, `shadow-012-mcp-client`
- Tags: `m2`, `review-fix`, `lua`, `sandbox`, `security`, `class-level`, `done`
- Last verification: pass at 1791437309 (11/11 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - Lua 注册同名内建工具被跳过（critical）
  - MCP 冲突守卫经单源仍生效（负例不回归）
  - Project tier 读凭证环境变量被拒（critical）
  - 未列入白名单的非敏感变量返回 nil（负例，默认拒绝）
  - 正常有限超时语义不变（正例不回归）
  - 沙箱白名单入口与 14 模块集不增删（负例）
  - 溢出大值不 panic（负例，1e300 封死）
  - 白名单内非敏感变量可读（正例）
  - 结构守卫——扩展工具注册必经守卫面
  - 负/零/NaN 超时回退沙箱上限而非无界（critical）
  - 非冲突 Lua 工具正常注册（正例）
- Test selectors:
  - test_collision_does_not_overwrite_builtin
  - test_env_get_allows_whitelisted_vars
  - test_env_get_default_deny_unknown
  - test_env_get_rejects_credential_vars
  - test_extension_registration_uses_guard
  - test_lua_registers_tool
  - test_lua_tool_collision_does_not_overwrite_builtin
  - test_plugin_source_trust_tiering
  - test_run_with_timeout_huge_value_no_panic
  - test_run_with_timeout_negative_falls_back_to_sandbox
  - test_shadow_process_timeout

### shadow-078-m2-mcp-transport-lifecycle

- Source: `specs/shadow-078-m2-mcp-transport-lifecycle.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-078-m2-mcp-transport-lifecycle.spec.md`
- Satisfies: ``
- Depends: `shadow-012-mcp-client`
- Tags: `m2`, `review-fix`, `mcp`, `transport`, `lifecycle`, `class-level`, `done`
- Last verification: pass at 1791437309 (10/10 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - HTTP head 读取封顶（负例）
  - chunked 响应正确解码（critical）
  - drop McpClient 终结 stdio server 进程（critical）
  - initialize 后发送 notifications/initialized（critical）
  - 入站通知跳过与多行 SSE 帧重组不回归（负例）
  - 响应 body 封顶（负例，不受信 server OOM 封死）
  - 断流后下一请求自动重连（critical）
  - 通知写出失败上浮为 transport 错误（负例）
  - 重连失败按 transport 错误上浮（负例，不无限重试）
  - 非 2xx 状态以状态码上浮（负例）
- Test selectors:
  - test_http_chunked_response_decoded
  - test_http_error_status_surfaced
  - test_initialize_sends_initialized_notification
  - test_initialized_notification_write_failure_surfaces
  - test_response_body_bounded
  - test_sse_head_bounded
  - test_sse_reconnect_failure_bounded
  - test_sse_reconnects_after_stream_drop
  - test_stdio_child_killed_on_drop
  - test_stdio_notification_skipped_not_fatal

### shadow-079-m2-hooks-decision-semantics

- Source: `specs/shadow-079-m2-hooks-decision-semantics.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-079-m2-hooks-decision-semantics.spec.md`
- Satisfies: ``
- Depends: `shadow-013-hooks-system`
- Tags: `m2`, `review-fix`, `hooks`, `decision`, `process`, `class-level`, `done`
- Last verification: pass at 1791437320 (14/14 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - Block 粘滞不被后续覆盖
  - PATH 被种子、裸名解释器可 spawn（critical）
  - asyncRewake 完成产生 rewake 记录（critical）
  - continueOnBlock 不吞 feedback 附加
  - http hook 公告 blocked 可阻断（critical）
  - http 非 2xx 记 Failed 且携带状态码（负例）
  - pre_tool_use 阻断语义不回归（负例）
  - stop hook 公告 blocked 产出阻断（229 修订后语义，critical）
  - 信号杀死判失败语义不回归（负例）
  - 四类命令触发与既有决策语义套件不回归（负例，stdout 面冻结）
  - 多 post_tool_use hook 的 feedback 累积
  - 白名单防泄漏不削弱（负例）
  - 纯 Async 不产生 rewake（负例）
  - 超时 kill 达到后台孙进程（critical）
- Test selectors:
  - test_allowed_env_vars_whitelist
  - test_asyncrewake_records_rewake_signal
  - test_block_decision_sticky_across_hooks
  - test_continue_on_block_keeps_feedback
  - test_four_command_kinds_trigger
  - test_hook_bare_name_resolves_via_seeded_path
  - test_hook_timeout_kills_process_group
  - test_http_hook_decision_can_block
  - test_http_hook_non_2xx_failed_with_status
  - test_multiple_feedback_hooks_accumulate
  - test_plain_async_no_rewake
  - test_pre_tool_use_blocked
  - test_signal_killed_hook_is_failure_not_success
  - test_stop_blocked_announcement_yields_block_decision

### shadow-080-m2-config-provider-reliability

- Source: `specs/shadow-080-m2-config-provider-reliability.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-080-m2-config-provider-reliability.spec.md`
- Satisfies: ``
- Depends: `shadow-008-config-layer`, `shadow-019-config-hot-reload`, `shadow-021-provider-openai`
- Tags: `m2`, `review-fix`, `config`, `provider`, `cli`, `skills`, `class-level`, `done`
- Last verification: pass at 1791437324 (12/12 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - 401 不重试不开闸、404 不开闸（负例，对齐 DeepSeek 纪律）
  - 429 触发指数退避重试后成功（critical）
  - Config Debug 输出不含明文 api_key（critical）
  - ConfigLoader Debug 输出不含明文 api_key（负例）
  - DeepSeek 重试行为不回归（负例）
  - effort=max 映射表饱和到合法档位不再 400（负例）
  - 修技能后 reload 报告真实 diff（critical）
  - 受信项目项目 tier 技能正常（负例）
  - 持续 5xx 打开熔断器（负例）
  - 既有脱敏输出不回归（负例）
  - 未受信项目不发现项目 tier 技能（critical）
  - 首跑无基线记全部 added（负例）
- Test selectors:
  - test_429_exponential_backoff
  - test_config_debug_redacts_api_key
  - test_config_loader_debug_redacts_api_key
  - test_none_global_dir_untrusted_collects_nothing
  - test_openai_429_retries_with_backoff
  - test_openai_auth_and_404_do_not_trip_circuit
  - test_openai_circuit_breaker_opens_on_sustained_5xx
  - test_openai_effort_max_maps_to_high
  - test_project_skill_discovery
  - test_redaction_output_consistent
  - test_reload_command_rebuilds_skill_and_agent_layers
  - test_reload_config_baseline_advances_on_apply

### shadow-081-m2-http-single-source

- Source: `specs/shadow-081-m2-http-single-source.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-081-m2-http-single-source.spec.md`
- Satisfies: ``
- Depends: `shadow-012-mcp-client`, `shadow-013-hooks-system`, `shadow-016-lua-stdlib`
- Tags: `m2`, `review-fix`, `reuse`, `http`, `class-level`, `done`
- Last verification: pass at 1791437327 (20/20 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - SSE over TLS 全链路正向（critical）
  - SSE reader 泛化承载明文与 TLS 双流
  - SSE 对明文 listener 冒充的 https 端点在自身 TLS 栈内失败（critical）
  - TLS 信任面单源守卫封死第二套信任面（负例，第五轮修订）
  - hooks http 行为不回归（负例）
  - https 会话遇绝对 http endpoint 拒绝明文降级（2026-09-27 新增）
  - https 无显式端口默认 443
  - https 请求经 rustls 成功返回（critical）
  - lua stdlib http 行为不回归（负例）
  - sse:// 与 sse+tls:// 方言改写不破坏端点
  - 三 crate 依赖面零新增（负例，reqwest 不引入）
  - 三消费方均无手写 HTTP 解析（critical）
  - 单源解析 chunked 与状态码（critical）
  - 单源读取封顶（负例）
  - 定界优先序 chunked > Content-Length > 读到关闭（负例）
  - 结构守卫封死第四份手写（负例）
  - 脚本可发 POST 带 body 与 headers
  - 脚本重名帧键被具名拒绝
  - 调用方头控制字符具名拒绝而自管键静默派生（2026-09-22 评审修订）
  - 非 http(s) scheme 被拒
- Test selectors:
  - test_all_stdlib_modules_available
  - test_http_consumers_no_new_dependencies
  - test_http_hook_kind_label
  - test_https_request_round_trip
  - test_minimal_http_body_bounded
  - test_minimal_http_delimiting_precedence
  - test_minimal_http_parses_chunked_and_status
  - test_parse_url_https_default_port
  - test_parse_url_rejects_other_schemes
  - test_request_header_control_chars_named_rejected
  - test_shadow_http_forbidden_headers_rejected
  - test_shadow_http_post_with_body_and_headers
  - test_single_http_client_source
  - test_sse_absolute_http_endpoint_downgrade_rejected
  - test_sse_reader_accepts_plain_and_tls_streams
  - test_sse_scheme_rewrite_keeps_https_explicit
  - test_sse_transport_https_connect_tls
  - test_sse_transport_https_round_trip_tls
  - test_tls_trust_face_single_source

### shadow-082-m2-http-parse-hardening

- Source: `specs/shadow-082-m2-http-parse-hardening.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-082-m2-http-parse-hardening.spec.md`
- Satisfies: ``
- Depends: `shadow-081-m2-http-single-source`
- Tags: `m2`, `review-fix`, `http`, `class-level`, `done`
- Last verification: pass at 1791437317 (10/10 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - authority 家族表驱动断言 host_header 形式（负例）
  - chunk size 边界家族零 panic（critical）
  - chunked 数据块内同形字节串不充当终止块（2026-09-22 收尾修订）
  - 头部字面前缀匹配封死（负例）
  - 小写与混合大小写 transfer-encoding 仍按 chunked 重组（critical）
  - 既有单源行为零回归（负例）
  - 明文 chunked 无终止块被拒（critical）
  - 明文声明长度截断被拒（critical）
  - 溢出 chunk size 被错误家族拦截（critical）
  - 非默认端口出现在 Host 头（critical）
- Test selectors:
  - test_chunked_oversize_size_rejected
  - test_chunked_size_boundary_family
  - test_chunked_terminator_in_data_lookalike_rejected
  - test_host_header_includes_port
  - test_minimal_http_request_round_trip
  - test_no_case_sensitive_header_prefix_match
  - test_parse_url_authority_family
  - test_plaintext_truncated_chunked_rejected_on_clean_close
  - test_plaintext_truncation_rejected_on_clean_close
  - test_transfer_encoding_case_insensitive

### shadow-083-m2-mcp-sse-reconnect-bound

- Source: `specs/shadow-083-m2-mcp-sse-reconnect-bound.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-083-m2-mcp-sse-reconnect-bound.spec.md`
- Satisfies: ``
- Depends: `shadow-078-m2-mcp-transport-lifecycle`, `shadow-082-m2-http-parse-hardening`
- Tags: `m2`, `review-fix`, `mcp`, `class-level`, `done`
- Last verification: pass at 1791437327 (6/6 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - POST 已发出的请求不重发（负例）
  - SSE 既有行为零回归（负例）
  - 单次断流重连成功语义不回归（critical）
  - 断流循环下重连预算耗尽报错（critical）
  - 重连失败错误家族措辞稳定（负例）
  - 重连预算单源守卫（负例）
- Test selectors:
  - test_sse_connect
  - test_sse_no_duplicate_post_after_reconnect
  - test_sse_reconnect_budget_exhausted
  - test_sse_reconnect_budget_single_source
  - test_sse_reconnect_failure_bounded
  - test_sse_reconnects_after_stream_drop

### shadow-084-m2-provider-idle-timeout-symmetry

- Source: `specs/shadow-084-m2-provider-idle-timeout-symmetry.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-084-m2-provider-idle-timeout-symmetry.spec.md`
- Satisfies: ``
- Depends: `shadow-080-m2-config-provider-reliability`
- Tags: `m2`, `review-fix`, `provider`, `class-level`, `done`
- Last verification: pass at 1791437369 (6/6 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - OpenAI 配置字段默认值与 deepseek 同构（critical）
  - deepseek 既有 idle 语义不回归（负例）
  - 三适配器挂起流均在配置超时内断流（critical）
  - 三适配器既有行为零回归（负例）
  - 家族结构守卫封死裸 parse_sse（critical）
  - 结构守卫运行（负例）
- Test selectors:
  - test_deepseek_idle_timeout_ends_stalled_stream
  - test_idle_timeout_family
  - test_idle_timeout_family_guard
  - test_openai_effort_max_maps_to_high
  - test_openai_stream_idle_timeout_default

### shadow-085-m2-hooks-async-rewake-nonblocking

- Source: `specs/shadow-085-m2-hooks-async-rewake-nonblocking.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-085-m2-hooks-async-rewake-nonblocking.spec.md`
- Satisfies: ``
- Depends: `shadow-079-m2-hooks-decision-semantics`
- Tags: `m2`, `review-fix`, `hooks`, `class-level`, `done`
- Last verification: pass at 1791437333 (6/6 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - asyncRewake dispatch 非阻塞（critical）
  - dispatch_async 注释与代码一致（负例）
  - rewake 记录事后到达 summary（critical）
  - rewake 记录存储有帽
  - 后台失败与超时 outcome 措辞不回归（负例）
  - 既有 rewake 可观测语义不回归（负例）
- Test selectors:
  - test_asyncrewake_dispatch_nonblocking
  - test_asyncrewake_failure_and_timeout_outcomes
  - test_asyncrewake_record_arrives_after_completion
  - test_plain_async_no_rewake
  - test_rewake_store_caps_at_limit

### shadow-086-m2-single-source-constants-and-reload-observability

- Source: `specs/shadow-086-m2-single-source-constants-and-reload-observability.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-086-m2-single-source-constants-and-reload-observability.spec.md`
- Satisfies: ``
- Depends: `shadow-078-m2-mcp-transport-lifecycle`, `shadow-081-m2-http-single-source`
- Tags: `m2`, `review-fix`, `cleanup`, `class-level`, `done`
- Last verification: pass at 1791437327 (9/9 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - SSE 头上限行为不回归（负例）
  - SSE 行上限行为不回归（负例）
  - endpoint 行 move 语义（负例）
  - mcp 本地 HTTP 上限常量定义删除（critical）
  - reload 既有基线面不回归（负例；2026-10-07 M1.2 改绑）
  - 文件恢复后下次 reload 正常 diff（负例）
  - 激活树 IO 错误与帽命中可见
  - 请求参数不再深拷贝（负例）
  - 读取失败的 skill 跳过并报告（critical）
- Test selectors:
  - test_http_consts_single_source
  - test_reload_no_changes_reports_zero
  - test_reload_revert_to_baseline_reapplies
  - test_reload_unreadable_skill_rejects_class
  - test_skill_activation_tree_errors_and_cap_visible
  - test_sse_connect
  - test_sse_head_bounded
  - test_sse_line_bounded
  - test_sse_reconnects_after_stream_drop

### shadow-087-m2-mcp-transport-id-and-bound

- Source: `specs/shadow-087-m2-mcp-transport-id-and-bound.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-087-m2-mcp-transport-id-and-bound.spec.md`
- Satisfies: ``
- Depends: `shadow-082-m2-http-parse-hardening`, `shadow-083-m2-mcp-sse-reconnect-bound`, `shadow-086-m2-single-source-constants-and-reload-observability`
- Tags: `m2`, `review-fix`, `mcp`, `class-level`, `done`
- Last verification: pass at 1791437339 (10/10 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - GET 的 Host header 携带显式端口
  - id 不匹配的响应被忽略
  - message_url 前缀保留 IPv6 括号
  - notification 先到被跳过（critical）
  - 全事件扫描无匹配 id 报错
  - 既有单次断流重连语义不回归
  - 既有语义零回归
  - 本地 parse_http_url 重定义被封死
  - 重连 connect 挂死有界报错（critical）
  - 重连预算结构守卫不回归
- Test selectors:
  - test_http_ignores_mismatched_id
  - test_http_no_matching_response_errors
  - test_http_notification_before_response_skipped
  - test_sse_connect
  - test_sse_get_host_header_carries_port
  - test_sse_message_url_keeps_ipv6_brackets
  - test_sse_reconnect_budget_single_source
  - test_sse_reconnect_hang_bounded
  - test_sse_reconnects_after_stream_drop
  - test_transport_url_parsing_single_source

### shadow-088-m2-hooks-rewake-signal-death

- Source: `specs/shadow-088-m2-hooks-rewake-signal-death.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-088-m2-hooks-rewake-signal-death.spec.md`
- Satisfies: ``
- Depends: `shadow-079-m2-hooks-decision-semantics`, `shadow-085-m2-hooks-async-rewake-nonblocking`
- Tags: `m2`, `review-fix`, `hooks`, `class-level`, `done`
- Last verification: pass at 1791437374 (6/6 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - Some(0)|None 回归模式被封死
  - 信号死亡记 failed（critical）
  - 既有语义零回归
  - 正常退出记 ok
  - 超时记 timeout 族
  - 非零退出记 failed
- Test selectors:
  - test_async_classification_single_source
  - test_asyncrewake_failure_and_timeout_outcomes
  - test_asyncrewake_records_rewake_signal

### shadow-089-m2-mcp-frame-classification

- Source: `specs/shadow-089-m2-mcp-frame-classification.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-089-m2-mcp-frame-classification.spec.md`
- Satisfies: ``
- Depends: `shadow-087-m2-mcp-transport-id-and-bound`
- Tags: `m2`, `review-fix`, `mcp`, `class-level`, `done`
- Last verification: pass at 1791437348 (17/17 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - HTTP 传输撞号 server 请求帧被跳过（critical）
  - SSE 传输撞号 server 请求帧被跳过
  - SSE 传输断流后重连路径错误同样保真
  - SSE 传输结构化错误码透传（critical）
  - event 行前导的 SSE 体被正确切分（critical）
  - id 行前导的 SSE 体被正确切分
  - initialize notify 错误透传守卫（2026-09-27 新增）
  - stdio 传输撞号 server 请求帧被跳过
  - 全部帧不可解析时报无匹配错误
  - 单 JSON 体路径零回归
  - 无 method 通知帧跳过零回归
  - 既有语义零回归
  - 注释行前导的 SSE 体被正确切分
  - 错误重包模式被封死
  - 非 JSON data 载荷先到被跳过（critical）
  - 非 JSON 单帧体报 malformed response（2026-09-27 新增）
  - 首行嗅探模式被封死
- Test selectors:
  - test_frame_classification_single_source
  - test_http_all_frames_unparseable_errors
  - test_http_comment_line_first_sse_body
  - test_http_event_line_first_sse_body
  - test_http_id_line_first_sse_body
  - test_http_non_json_data_frame_skipped
  - test_http_non_json_single_frame_reports_malformed
  - test_http_server_request_frame_skipped
  - test_initialize_notify_error_passthrough_guard
  - test_response_frames_body_mode_family
  - test_sse_error_pipe_no_rewrap
  - test_sse_protocol_error_code_preserved
  - test_sse_reconnect_budget_exhausted
  - test_sse_server_request_frame_skipped
  - test_stdio_notification_skipped_not_fatal
  - test_stdio_server_request_frame_skipped
  - test_stdio_transport_connect

### shadow-090-m3-anthropic-wire-contract

- Source: `specs/shadow-090-m3-anthropic-wire-contract.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-090-m3-anthropic-wire-contract.spec.md`
- Satisfies: ``
- Depends: ``
- Tags: `m3`, `review-fix`, `anthropic`, `provider`, `class-level`, `done`
- Last verification: pass at 1791437336 (11/11 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - 028 布局与映射基线零回归（critical）
  - TTL 类型禁止裸秒数序列化
  - compact 后三条前导 system 全部到达 wire（critical）
  - skip_cache_write 不产生顶层字段（critical）
  - warm-up 前缀语义（截断至最后一条 user）
  - warm_up 注释与行为一致性守卫
  - 单 system 现状零回归
  - 无 system 前导零回归
  - 生产链路请求体合法性
  - 静态 system 断点 TTL 序列化为 1h（critical）
  - 默认断点不带 ttl 字段
- Test selectors:
  - test_all_adapters_serialize_system
  - test_all_leading_system_messages_reach_wire
  - test_cache_ttl_no_raw_seconds
  - test_max_tokens_zero_warmup_body
  - test_no_system_message_still_places_marker
  - test_normal_request_marker_last
  - test_skip_cache_write_no_top_level_field
  - test_static_core_cache_control
  - test_static_core_ttl_wire_value
  - test_tools_breakpoint_on_last_tool
  - test_warmup_comment_matches_behavior

### shadow-091-m3-anthropic-reliability-symmetry

- Source: `specs/shadow-091-m3-anthropic-reliability-symmetry.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-091-m3-anthropic-reliability-symmetry.spec.md`
- Satisfies: ``
- Depends: ``
- Tags: `m3`, `review-fix`, `anthropic`, `provider`, `core`, `class-level`, `done`
- Last verification: pass at 1791437380 (9/9 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - 084 idle 家族守卫零回归
  - anthropic 429 重试后成功（critical）
  - anthropic 60s idle 窗口真实生效（critical）
  - anthropic 不可重试错误不重试
  - anthropic 重试预算耗尽上抛
  - core 不再叠加外层 idle timeout（critical）
  - is_retryable 共享单源守卫
  - max_retries 为 0 仍做一次尝试
  - openai/deepseek 重试行为零回归
- Test selectors:
  - test_anthropic_429_retries_with_backoff
  - test_anthropic_auth_error_no_retry
  - test_anthropic_idle_window_not_clamped
  - test_anthropic_max_retries_zero_still_attempts
  - test_anthropic_retries_exhausted_errors
  - test_core_no_outer_stream_timeout
  - test_idle_timeout_family
  - test_is_retryable_single_source
  - test_openai_429_retries_with_backoff

### shadow-092-m3-memory-replace-loop-safety

- Source: `specs/shadow-092-m3-memory-replace-loop-safety.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-092-m3-memory-replace-loop-safety.spec.md`
- Satisfies: ``
- Depends: ``
- Tags: `m3`, `review-fix`, `memory`, `class-level`, `done`
- Last verification: pass at 1791437375 (1/1 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - 纯代码 dream 面退役无残留（2026-10-07 M1.2 改绑）
- Test selectors:
  - test_legacy_dream_pass_removed_structural

### shadow-093-m3-constant-semantics-dead-surface

- Source: `specs/shadow-093-m3-constant-semantics-dead-surface.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-093-m3-constant-semantics-dead-surface.spec.md`
- Satisfies: ``
- Depends: ``
- Tags: `m3`, `review-fix`, `cleanup`, `class-level`, `done`
- Last verification: pass at 1791437358 (15/15 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - AgentLoop 与 Compactor 共享同一解析窗口
  - collect_final_text 不复存在
  - message_start 缺 usage 的内容流报 MissingUsage（critical）
  - signature_delta 不产出 chunk
  - subagent 结果面仍经 ResultBudget
  - thinking_delta 作为 Text 产出（critical）
  - 摘要上限不挪用为会话输出上限（critical）
  - 显式 max_tokens 透传不变
  - 标准流零回归
  - 正常流 usage 存在零回归
  - 混排文本分段加权
  - 空流保持非流响应错误优先
  - 纯 CJK 估算 1 char/token
  - 纯拉丁估算逐值零回归（critical）
  - 预算推导路径零回归
- Test selectors:
  - test_anthropic_empty_stream_badframe_first
  - test_anthropic_missing_usage_guard
  - test_anthropic_ping_keeps_tool_accumulator
  - test_anthropic_signature_delta_silent
  - test_anthropic_thinking_delta_text_passthrough
  - test_anthropic_usage_mapping
  - test_budget_default_unchanged
  - test_collect_final_text_removed
  - test_estimate_tokens_ascii_unchanged
  - test_estimate_tokens_cjk_weighted
  - test_estimate_tokens_mixed_script
  - test_event_text_capped_to_result_budget
  - test_explicit_max_tokens_passthrough
  - test_max_tokens_default_semantic_split
  - test_resolved_window_single_source_guard

### shadow-094-m3-anthropic-warmup-wire-compliance

- Source: `specs/shadow-094-m3-anthropic-warmup-wire-compliance.spec.md`
- Archive: `.agent-spec/archive/specs/shadow-094-m3-anthropic-warmup-wire-compliance.spec.md`
- Satisfies: ``
- Depends: `shadow-090-m3-anthropic-wire-contract`, `shadow-091-m3-anthropic-reliability-symmetry`
- Tags: `m3`, `review-fix`, `anthropic`, `provider`, `class-level`, `done`
- Last verification: pass at 1791437346 (12/12 passed, 0 failed, 0 skipped, 0 uncertain)
- Scenarios:
  - anthropic 生产源码无 reasoning_effort 回潮（critical）
  - effort 参与 latch 零回归
  - effort 配置不产出 reasoning_effort 键（critical）
  - thinking 会话跳过预热（critical）
  - thinking 跳过后 latch 一致性保留
  - warm-up body 移除 stream 键（critical）
  - warm-up 通过语义校验端点（critical）
  - 单消息请求 skip 不落末条标记
  - 合并用户 run 压阈值布局不声明（190 评审修复轮）
  - 四种 options 形状的顶层键都在官方清单内（critical）
  - 多消息 skip 同样零消息级标记
  - 非 thinking 预热行为零回归
- Test selectors:
  - test_anthropic_warm_up_invoked_production
  - test_effort_latch_flip_rejected
  - test_effort_never_serializes_reasoning_effort
  - test_no_reasoning_effort_in_anthropic_source
  - test_plan_breakpoints_merged_user_run_no_marker
  - test_skip_cache_write_no_message_marker
  - test_skip_marker_absent_on_single_message
  - test_thinking_session_skips_warmup
  - test_thinking_skip_keeps_latch
  - test_top_level_keys_match_official_reference
  - test_warmup_body_omits_stream
  - test_warmup_passes_strict_endpoint

