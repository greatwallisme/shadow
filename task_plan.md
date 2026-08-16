# M1 R4 修复计划（shadow-042 ~ 051）— 全部完成

10 个修复合约全部实现并验证通过（2026-08-16）。全 workspace：build 零错误、test 全过、
clippy 零警告，10/10 lifecycle pass（92 场景）。

| # | 合约 | 主题 | 状态 |
|---|------|------|------|
| 1 | 042 | 权限与安全 | ✅ 12/12 |
| 2 | 043 | 工具管道 | ✅ 12/12 |
| 3 | 044 | 核心循环 | ✅ 9/9 |
| 4 | 045 | provider 可靠性 | ✅ 10/10 |
| 5 | 046 | 会话存储 | ✅ 11/11 |
| 6 | 047 | 配置层 | ✅ 8/8 |
| 7 | 048 | CLI 模式 | ✅ 8/8 |
| 8 | 049 | 脱敏审计 | ✅ 6/6 |
| 9 | 050 | TUI 接线 | ✅ 9/9 |
| 10 | 051 | 缓存诊断 | ✅ 7/7 |

## 关键实现要点

- **042**：`permissions.mode` 安全键化；SAFE_PATTERNS 整命令令牌匹配（控制符 demote）；
  find/git 只读白名单；`.rules` 加载接线；`with_project_trust` CLI 接线 + `project_instructions`
  消费为 system prompt；PolicyGate/AgentLoop approve 路径。
- **043**：check_path 覆盖全部文件工具；阻塞 IO 移 spawn_blocking；local_shell 进程组 kill
  （`kill -9 -- -pgid`，修复 util-linux 负 pid 解析）；spill call_id 消毒；Semaphore ≤8；
  混合批次保序；串行 panic 保护；聚合预算计入 spill；Todo 原子写。
- **044**：mark_sent 移到工具回填后（超时可恢复）；restore_messages 冻结边界；
  `ToolIterationsExhausted` 可区分错误 + CLI ok:false；超时 kind 统一（timeout/interrupted）；
  Provider::name() + TurnStarted 真实适配器；try_mutate 角色约束；Steer 事件化 + resume 重建。
- **045**：DeepSeek connect+read 超时；max_tokens 转发；Chat-Completions SSE 解析单源
  （chat_completions_sse.rs）；熔断 cooldown 重置 + 401 不计数；jitter 实例种子；
  SecretStore::set 明确报错。
- **046**：resume 环检测 + 深度上限；session_id 校验；fork_point 缓存（只读首行，去 O(M²)）；
  cached_count mtime 校验；count 跳空行；append fsync + 撕裂尾行 trim；目录 0700；
  VersionTooNew 前置可达；fork(None) 拒绝。
- **047**：include 信任门控 + 路径校验；env 单段映射 + 白名单 + 空值忽略 + 确定性排序；
  键小写化（大小写变体可见）。
- **048**：config/doctor/reload 装配一致（with_project_dir + 全链凭据）；rpc cancel 打断
  in-flight run（select + cancel_signal）；全局 flag 显式报错；api_key_env 严格；
  失败轮持久化终端事件。
- **049**：SENSITIVE_KEYS 扩至 18；redact_event 覆盖 UserPrompt/PermissionDenied；
  sanitize_text 键值对解析（词边界防误伤 + 空格/JSON/Bearer 形态）；is_audit_event 单源到
  protocol（含 error 不含 tool_result）。
- **050**：interactive 建 AgentLoop + 输入捕获 + 实时渲染；TermContext/TerminalGuard/
  install_signal_loop 接线；RAII + Ctrl-C；TextBuffer VecDeque + 空行保留；Model 按
  index 排序 + scroll clamp。
- **051**：AgentLoop::mark_post_compact 接线（预热轮排除稳态）；PrefixFingerprint 分区哈希
  （system_prompt 仅 prompt，ToolChanged 可达）+ conversation 字段 + ConversationChanged
  归因；文档去字节等价声称。

## OOM 事件（2026-08-16 处理）

- 根因：16GB 机器上高频 cargo test（09:19/09:42 系统级 OOM）。
- 真缺陷：043 进程组 kill 缺 `--` 致孤儿进程累积（已修）。
- 教训：避免高频/循环全量 cargo test；`pkill/pgrep -f` 自匹配陷阱。已记入项目记忆。
