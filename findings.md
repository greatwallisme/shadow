# M2 发现记录

## M1 架构要点（2026-08-14）

- `shadow-protocol`: Event/EventKind（内部标签 snake_case）、SessionHeader；事件流全组件共享
- `shadow-provider`: Provider trait（`stream_chat -> BoxFuture<Streaming>`）、ProviderCapability（camelCase serde）、ChatMessage/ChatRequest/ToolCall wire 契约、CredentialResolver（env→auth-file→keyring）
- `shadow-core`: AgentLoop（主循环 + ControlCommand + Clock 注入）、ContextManager（wire_prefix 字节稳定、Latch 门闩、schema 缓存）、ToolRegistry（IndexMap 固定序）、ToolContext（cwd/spill/permission/subagent/timeout）、ToolOrchestrator（4 层编排）
- `shadow-config`: ConfigLoader 5 层合并（default→managed→global→project→local→env）、安全键白名单（project 层剥离）、projectTrust、redact_security
- `shadow-cli`: main（三模式+config/doctor/reload）、run.rs（build_provider/seed_from_session/持久化）、rpc.rs（JSON-RPC 2.0 over stdio）
- `shadow-rollout`: SessionStore（JSONL 会话/fork/resume/append_batch）
- `shadow-execpolicy`: PermissionGate 三层权限
- 工程教训：lifecycle 全绿 ≠ wire 正确（ScriptedProvider 掩盖形状 bug）；注释勿含 `todo` 子串；`use` 不置于函数体；Rust 1.96 dyn async 用 BoxFuture

## M2 契约要点

- 012 MCP：三种传输 + 同 schema 同审批管线 + 可信度分级（不可信强制清洗）+ 传输错误进事件流
- 013 Hooks：16 事件（v1 core）、4 命令类（command/prompt/http/agent）、pre_tool_use block/continue、config_change exit2 veto、continueOnBlock soft-fail、FailedAbort/FailedContinue、async/once/timeout、allowedEnvVars、disable_all_hooks/allow_managed_hooks_only
- 014 Slash：内建 + markdown/Lua 自定义、`plugin:<name>:<cmd>` 命名空间、unknown_command
- 015 Lua：mlua vendored、shadow.* 唯一白名单、内存/timeout/嵌套限制、沙箱可重建、插件可信度分级
- 016 stdlib：14 模块（fs/path/process/http/json/regex/glob/time/env/terminal/hashing/strings/compression/os）
- 017 Skills：SKILL.md frontmatter、发现层级、skill_listing 增量注入（sentSkillNames/resetSentSkillNames）、条件 paths、双门控
- 018 Agents：frontmatter（name/description 必填、无 temperature）、优先级 built-in>plugin>user>project>flag>managed、文件胜 toml、Task 按名 spawn
- 019 热加载：watch（notify crate，depth/防抖）+ /reload 双触发、作用域三分、子代理不打断、prefix_rebuild
- 020 缓存诊断：稳态命中率≥99%（剔除首请求/压缩后首请求）、破缓存告警（跌>5% 且 ≥2000tok 归因 7 类）、/status、CI 守卫（wire 前缀字节一致）
- 021 OpenAI：Chat Completions（禁 Responses）、prompt_cache_key（clamp 64）/retention 24h、cached_tokens 映射、Effort 四档 + fast + thinking 门闩纪律
- 022 SDK：双轨（进程内 AgentHarness API + 进程外 shadow rpc/WS）、conformance 套件、docs/protocol
- 023 指令文件：逐级发现、全局<项目<工作区、@import 递归、prefix_inject 稳定前缀、projectTrust 门控
- 024 Flags：构建期 cfg + 运行期开关、过期机制、/experimental、flag 翻转不破缓存键
