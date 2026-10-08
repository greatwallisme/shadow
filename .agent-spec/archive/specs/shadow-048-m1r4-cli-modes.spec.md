spec: task
name: "shadow-048-m1r4-cli-modes"
inherits: project
tags: [m1, review-fix, correctness, cli, done]
depends: [shadow-009-cli-modes, shadow-036-m1r3-credential-resume]
estimate: 1.5d
---
## 意图

处置 M1 第四轮评审发现的 CLI 模式接线缺陷（VER-22/H8，全部 CONFIRMED）。核心问题：`config`/`doctor`/`reload` 装配
`ConfigLoader::system()` 缺 `with_project_dir`，显示的有效配置与实际执行（run/rpc）不一致；rpc 循环顺序 await
`handle()` 与 `next_line()`，`agent.cancel` 无法打断进行中的 run（cancel 行缓冲到 run 完成才处理，协议承诺的
`interrupted` 结果不可达）；全局 `--resume`/`--no-approve` 被 rpc/serve/config/doctor/reload 静默丢弃；
`shadow doctor` 对放在 `*_API_KEY` env 或 auth_file 的凭据误报"missing"（只查 `config.api_key()` 不查 CredentialResolver 全链）；
`api_key_env` 配置但变量未设置时静默回退常规 `<PROVIDER>_API_KEY` 而非报配置错误；失败轮次 prompt 已持久化而事件未持久化，
resume 后出现悬挂未应答 prompt 且每次失败重复追加。修复后各模式装配一致、cancel 可打断、凭据诊断准确、失败不污染会话历史。

## 已定决策

- `config`/`doctor`/`reload` 与 run/rpc 一致调用 `with_project_dir(cwd)`，显示与实际生效配置一致
- rpc 循环改造：`agent.cancel` 可打断 in-flight run（select 并发读取消信号，run_turn 支持取消，返回
  `interrupted` 结果），协议承诺可达到
- 全局 `--resume`/`--no-approve` 对不支持的模式显式报错（而非静默忽略）
- `doctor` 凭据检查走 `resolve_provider_key`/`CredentialResolver` 全链（env→auth_file→inline），不再只看 `config.api_key()`
- `api_key_env` 配置但变量未设置时返回配置错误，不回退常规 env 变量
- 失败路径事件持久化对称：run 失败时同样 append 已产生的终端事件（或失败时回滚 prompt 持久化），
  resume 不出现悬挂未应答 prompt

## 边界

### 允许修改
- crates/shadow-cli/src/lib.rs
- crates/shadow-cli/src/run.rs
- crates/shadow-cli/src/rpc.rs

### 禁止做
- 不改变 JSON-RPC 2.0 响应格式（id 回显、错误对象形状）
- 不改变 run `--json` 输出 schema
- 不引入阻塞 cancel 的新锁

## 完成条件

### Rule: mode-config-consistent — 各模式配置装配一致

场景: doctor 展示项目层配置（critical）
  标签: critical
  测试:
    过滤: test_doctor_reads_project_layer
    层级: 集成
  假设 项目 shadow.toml 设 `permissions.mode="never"`
  当 运行 `shadow doctor`
  那么 输出反映 `mode="never"`（与 run 一致）

### Rule: rpc-cancel-interrupts — rpc cancel 可打断

场景: cancel 打断 in-flight run（critical）
  标签: critical
  测试:
    过滤: test_rpc_cancel_during_parked_turn
    层级: 集成
  假设 客户端写入 `agent.run` 后立即写 `agent.cancel`
  当 运行 rpc
  那么 run 被打断并返回 `{"ok":false,"interrupted":true}`，且 run 立即返回（不等到超时或完成）

### Rule: global-flags-not-dropped — 全局标志不静默丢弃

场景: rpc --resume 报错而非忽略
  测试:
    过滤: test_rpc_resume_flag_not_silently_dropped
    层级: 集成
  当 运行 `shadow rpc --resume s1`
  那么 返回明确错误（不支持 resume）而非静默忽略

场景: serve --no-approve 生效或报错
  测试:
    过滤: test_serve_no_approve_not_silently_dropped
    层级: 集成
  当 运行 `shadow serve --no-approve`
  那么 该模式接线到权限策略或返回明确错误

### Rule: doctor-credential-truth — doctor 凭据诊断准确

场景: env 凭据被 doctor 识别（critical）
  标签: critical
  测试:
    过滤: test_doctor_detects_env_credential
    层级: 集成
  假设 仅设置 `DEEPSEEK_API_KEY` 环境变量
  当 运行 `shadow doctor`
  那么 报告凭据存在（不报 missing）

场景: auth_file 凭据被 doctor 识别
  测试:
    过滤: test_doctor_detects_auth_file_credential
    层级: 集成
  当 存在含合法 api_key 的 auth_file 且无 env
  那么 doctor 报告凭据存在

### Rule: api-key-env-strict — api_key_env 配置错误显式化

场景: 未设置的 api_key_env 报错（critical）
  标签: critical
  测试:
    过滤: test_unset_api_key_env_errors_not_fallback
    层级: 集成
  假设 配置 `api_key_env="MY_CUSTOM_KEY"` 且该变量未设置，但 `DEEPSEEK_API_KEY` 已设置
  当 解析凭据
  那么 返回配置错误而非静默使用 `DEEPSEEK_API_KEY`

### Rule: failed-turn-no-dangling-prompt — 失败不悬挂 prompt

场景: 失败轮次不残留未应答 prompt（critical）
  标签: critical
  测试:
    过滤: test_failed_turn_no_dangling_prompt_on_resume
    层级: 集成
  假设 一次 run 因 provider 401 失败
  当 检查会话文件并以该会话 resume
  那么 会话中该 prompt 有对应终止事件（或 prompt 未持久化），resume 不出现悬挂 `[user "p"]`

## 排除范围

- 交互式 TUI 的完整对话功能（合约 050 覆盖）
- serve 模式的 WS 传输细节