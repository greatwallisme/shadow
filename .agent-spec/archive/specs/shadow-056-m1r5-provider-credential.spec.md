spec: task
name: "shadow-056-m1r5-provider-credential"
inherits: project
tags: [m1, review-fix, provider, security, done]
depends: [shadow-004-provider-deepseek, shadow-036-m1r3-credential-resume, shadow-045-m1r4-provider-reliability]
estimate: 1d
---
## 意图

处置 M1 第五轮评审发现的 provider 凭据与可靠性缺陷（7 项，全部 CONFIRMED）。核心问题：env 凭据仅拒恰空，
`DEEPSEEK_API_KEY="   "`（空白）被当有效且因 env 优先级最高覆盖 auth file 真键 → 401 掩盖好键；auth file
空/空白 `api_key` 被当有效 → 空 Bearer token 不回退 keyring；熔断只豁免 `ProviderError::Auth`，400 非法请求
/404 模型不存在等永久 4xx 也计失败 → 5 次后 CircuitOpen 掩盖真因；`from_auth_file` `.ok().flatten()` 吞所有
文件错误（坏 TOML/错类型/缺键）→ 静默降级「无 API key」，违 036 配置错误须上浮；`max_retries` 被当总
attempts（默认 3 → 仅 2 次重试，`max_retries=1` → 零重试），计数差一；base_url 拼接不剥尾斜杠 →
`v1//chat/completions` 双斜杠（deepseek/openai/anthropic 三处同病）。修复后空白凭据被拒、永久 4xx 不触发
熔断、auth 文件错误上浮、重试次数语义正确、base_url 归一。

## 已定决策

- `EnvCredential::get` 与 `AuthFileStore::get` 拒绝空白值：trim 后为空视为未配置（回退下一来源或报错），
  不发送空/空白 Bearer token
- 熔断记录豁免所有永久 4xx（400/401/404/403 等非 5xx、非 429）：`record_failure` 仅对网络错误与
  5xx/429（可重试类）计失败
- `from_auth_file` 不再 `.ok().flatten()`：坏 TOML/错类型/缺键显式返回 `CredentialError::AuthFile*` 或等价
  配置错误（启动即报，不静默降级）
- `max_retries` 语义改为「重试次数」：总 attempts = max_retries + 1（默认 3 → 首请求 + 3 次重试）
- 三适配器 base_url 拼接前 `trim_end_matches('/')` 归一，杜绝 `//chat/completions` / `//v1/messages` 双斜杠
- `warm_up` 接线：`warm_up_supported` 能力位为 true 的适配器，其静态前缀预热在生产路径被调用（agent 循环/
  CLI 首轮前），使首轮不再必然全 miss；或若确认不接线则能力位改 false（消除死路径声称）

## 边界

### 允许修改
- crates/shadow-provider/src/credential.rs
- crates/shadow-provider/src/deepseek/mod.rs
- crates/shadow-provider/src/openai/mod.rs
- crates/shadow-provider/src/anthropic/mod.rs

### 禁止做
- 不改变凭据来源优先级（env → auth file；[056 修订 2026-09-25 复审 F-11] keyring 腿已随
  评审 PR-1 退役，两源链与修订后 004/036 一致——原「→ keyring，合约 004/036 定义」随
  004/036 的同批修订失效）
- 不把 API key 写入日志/错误消息（保持脱敏）
- 不改变熔断阈值/冷却参数本身（合约 045 定义），只改豁免判定

## 完成条件

### Rule: blank-credential-rejected — 空白凭据拒绝

场景: env 空白键回退下一来源（critical）
  标签: critical
  测试:
    过滤: test_env_whitespace_key_falls_through
    层级: 单元
  假设 `DEEPSEEK_API_KEY="   "` 且 auth file 含有效 key
  当 `EnvCredential::get` 解析 env 值并回退 auth file
  那么 env 空白被忽略，使用 auth file 的有效 key

场景: auth file 空 api_key 视为未配置（critical）
  标签: critical
  测试:
    过滤: test_auth_file_blank_key_treated_absent
    层级: 单元
  假设 auth file 含 `api_key = ""`（或空白）
  当 `AuthFileStore::get` 读取且无其他来源
  那么 返回未配置错误（非空 Bearer token 请求）

### Rule: permanent-4xx-no-breaker — 永久 4xx 不触发熔断

场景: 404 模型不存在不打开熔断（critical）
  标签: critical
  测试:
    过滤: test_404_does_not_trip_circuit_breaker
    层级: 集成
  假设 配置不存在的模型 id
  当 连续请求均返回 404
  那么 错误为 `Upstream{status:404}` 而非 `CircuitOpen`（真因不被掩盖）

场景: 5xx/429 仍计失败触发熔断
  测试:
    过滤: test_5xx_still_trips_breaker
    层级: 集成
  假设 连续请求返回 500
  当 达到阈值
  那么 熔断打开返回 `CircuitOpen`

### Rule: auth-file-error-surfaced — auth 文件错误上浮

场景: 坏 auth 文件显式报错（critical）
  标签: critical
  测试:
    过滤: test_from_auth_file_malformed_errors
    层级: 单元
  假设 auth 文件为坏 TOML 或 `api_key` 类型错误或缺失
  当 构建 provider（from_auth_file 路径）
  那么 返回配置错误（不静默降级为「无 API key 配置」）

### Rule: retries-count-semantics — 重试次数语义正确

场景: max_retries=1 执行一次重试（critical）
  标签: critical
  测试:
    过滤: test_max_retries_one_allows_one_retry
    层级: 集成
  假设 `max_retries = 1`
  当 首次请求 429 后重试
  那么 发生 1 次重试（总 attempts = 2）

场景: 默认 max_retries=3 允许 3 次重试
  测试:
    过滤: test_default_max_retries_allows_three
    层级: 集成
  假设 使用默认 max_retries
  当 请求持续 429
  那么 在失败前发生 3 次重试

### Rule: base-url-normalized — 全部适配器 base_url 尾斜杠归一

场景: deepseek/openai/anthropic 三适配器尾斜杠均归一（critical）
  标签: critical
  测试:
    过滤: test_all_adapters_base_url_normalized
    层级: 单元
  假设 base_url 以 "/" 结尾的三份配置：`https://api.deepseek.com/v1/`、`https://api.openai.com/v1/`、`https://api.anthropic.com/v1/`
  当 分别构造 deepseek、openai、anthropic 适配器请求 URL
  那么 三个 URL 均无 `//`（分别为 `/v1/chat/completions`、`/v1/chat/completions`、`/v1/messages`）

### Rule: warm-up-wired — 预热能力真实接线

场景: 预热在生产路径被调用（critical）
  标签: critical
  测试:
    过滤: test_anthropic_warm_up_invoked_production
    层级: 集成
  假设 Anthropic 适配器 `warm_up_supported` 为 true
  当 首次会话请求前
  那么 `warm_up` 被调用（或能力位改为 false，二者择一，消除死路径）

## 排除范围

- keyring 具体实现（[056 修订 2026-09-25 复审 F-12] keyring 腿已随评审 PR-1 整体退役
  ——配置该来源在装配层显式报错，修订后 004/036 不再覆盖任何 keyring 实现，原覆盖指针
  随之失效，此排除项收敛为空集说明）
- 熔断冷却/阈值参数调整（合约 045 定义，不变）
- 网络层 TLS/代理配置（合约 004 覆盖）