spec: task
name: "shadow-036-m1r3-credential-resume"
inherits: project
tags: [m1, review-fix, credential, resume, done]
depends: [shadow-004-provider-deepseek, shadow-003-session-persistence]
estimate: 1d
---
## 意图

处置 M1 第三轮评审发现的凭据与恢复缺陷：AuthFileStore 在文件存在但缺 `api_key`（或值类型错误）时
静默返回 None 导致配置错误被 env 旧 key 掩盖（AuthFileMissingKey 错误类型定义零使用）；`--resume`
只回放 UserPrompt 事件导致 assistant 回复与工具结果历史丢失、续会话上下文断裂且首个续轮缓存必然
miss；CLI 手写凭据链路与 CredentialResolver 平行维护。修复后配置错误必须在启动时浮现，恢复必须
还原完整消息历史。

## 已定决策

- AuthFileStore：文件存在但缺 `api_key` 返回 `CredentialError::AuthFileMissingKey`；`api_key` 值
  非字符串返回 `AuthFile` 错误；文件不存在仍返回 `Ok(None)`（可回退 env）
- resume 恢复：`seed_from_session` 除 UserPrompt 外按会话 JSONL 顺序恢复 assistant 文本消息与
  tool_call / tool_result 消息，使续轮的 wire prefix 与原始会话逐字节一致（缓存可命中）
- 凭据链路单源：CLI 的 `resolve_provider_key` 内部委托 `CredentialResolver`（env → auth file；
  [036 修订 2026-09-25 评审 PR-1] OS 钥匙串腿退役——KeyringStore 槽位零安装点，配置 keyring
  来源在装配层显式报错），不另行实现第二套顺序

## 边界

### 允许修改
- crates/shadow-provider/src/credential.rs
- crates/shadow-cli/src/run.rs
- crates/shadow-rollout/src/store.rs
- crates/shadow-protocol/src/event.rs

### 禁止做
- 不在错误信息或事件中暴露明文 key
- 不改变 env → auth file 的解析优先级（[036 修订 2026-09-25 评审 PR-1] keyring 腿退役后
  为两源链）
- 不把 resume 恢复范围扩大到跨会话摘要之外的无关事件

## 完成条件

### Rule: auth-file-missing-key — auth 文件缺失键报错

场景: auth 文件缺 api_key 报错（critical）
  标签: critical
  测试:
    过滤: test_auth_file_missing_key_errors
    层级: 单元
  假设 auth 文件存在且内容为 `foo = 1`
  当 调用 AuthFileStore::get
  那么 返回 `AuthFileMissingKey` 错误且不返回 None

场景: api_key 类型错误报错
  测试:
    过滤: test_auth_file_wrong_type_errors
    层级: 单元
  假设 auth 文件存在且内容为 `api_key = 123`
  当 调用 AuthFileStore::get
  那么 返回 `AuthFile` 错误且不返回 None

场景: auth 文件不存在回退 env
  测试:
    过滤: test_auth_file_absent_falls_back_env
    层级: 单元
  假设 auth 文件路径不存在且 env 变量已设置
  当 调用 CredentialResolver::resolve
  那么 返回 env 中的 key

### Rule: resume-full-history — resume 完整历史

场景: resume 恢复完整消息历史（critical）
  标签: critical
  测试:
    过滤: test_resume_restores_full_message_history
    层级: 集成
  假设 会话 JSONL 含 UserPrompt、assistant 文本、tool_call、tool_result 事件
  当 以该会话 id 调用 `seed_from_session`
  那么 恢复后的消息序列包含 assistant 与 tool 消息且顺序与 JSONL 一致

场景: 续轮 wire prefix 与原始会话一致
  测试:
    过滤: test_resume_preserves_wire_prefix
    层级: 集成
  假设 原始会话第 N 轮已完成且记录其请求前缀
  当 以 `--resume` 发起第 N+1 轮
  那么 第 N+1 轮请求的 wire prefix 与原始会话第 N 轮结尾前缀逐字节相同

场景: resume 不产生重复 UserPrompt
  测试:
    过滤: test_resume_no_duplicate_user_prompt
    层级: 集成
  假设 会话 JSONL 含一条 UserPrompt 事件
  当 以该会话 id 调用 `seed_from_session`
  那么 恢复后的消息序列中该提示只出现一次

### Rule: credential-single-chain — 凭据链路单源

场景: CLI 委托 CredentialResolver
  测试:
    过滤: test_cli_credential_chain_delegates_resolver
    层级: 集成
  假设 env 与 auth 文件均有值
  当 调用 CLI 的凭据解析路径
  那么 返回 env 的 key 且解析顺序只由 CredentialResolver 定义

## 排除范围

- keyring 后端实现差异（[036 修订 2026-09-25 评审 PR-1] keyring 腿已整体退役，配置该来源
  显式报错）
- 跨会话摘要/compaction 后 resume 的语义变化（由合约 027 覆盖）
