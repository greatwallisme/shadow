spec: task
name: "shadow-045-m1r4-provider-reliability"
inherits: project
tags: [m1, review-fix, provider, done]
depends: [shadow-004-provider-deepseek, shadow-021-provider-openai, shadow-037-m1r3-provider-wiring]
estimate: 2d
---
## 意图

处置 M1 第四轮评审发现的 provider 适配器缺陷（VER-10/11/C9/C10，全部 CONFIRMED）。核心问题：DeepSeek 客户端用
reqwest 总超时（1 分钟）在流式生成中途切断响应体，而 OpenAI/Anthropic 兄弟适配器用 connect+read 超时保证流动流不被中止；
DeepSeek 请求体丢失调用方 `max_tokens`；DeepSeek SSE 解析缺非流响应守卫与 error 后 `terminated` 标记（OpenAI 已修而
DeepSeek 未传播）；OpenAI SSE 坏帧仍 `Err(_) => Ok(Vec::new())` 静默吞错（037 BadFrame 修复只落在 DeepSeek 副本）；
熔断器 cooldown 到期不重置 `consecutive_failures` 致阈值退化为 1，且 401 认证错误计入容量熔断；"jitter" 为固定 LCG
无随机性致惊群重试；`MissingUsage` 变体零构造；`EnvCredential::set`/`AuthFileStore::set` 静默 `Ok(())` 不持久化。
修复后两个 Chat-Completions 解析器单一来源且错误语义一致，流式生成不被总超时切断，熔断器语义正确。

## 已定决策

- 统一流式超时策略：DeepSeek 客户端改 `connect_timeout + read_timeout`（与 OpenAI/Anthropic 一致），
  流动流不被切断；`REQUEST_TIMEOUT` 常量语义对齐
- DeepSeek 请求体转发 `request.max_tokens`
- SSE 解析单源：将 OpenAI/DeepSeek 的 Chat-Completions SSE 解析合并为共享解析器（参数化 usage 字段映射），
  同时具备非流响应守卫（`saw_stream_data`）+ error 后 `terminated` 标记 + `BadFrame` 报错
- 熔断器：cooldown 到期重置 `consecutive_failures`；401/4xx 认证错误不计入容量熔断（或独立计数不触发 CircuitOpen）
- jitter 改进程级随机种子（或真实随机源），避免全客户端同步重试
- `ProviderError::MissingUsage`：接线（流缺 usage 时报错）或删除死变体
- `SecretStore::set` 对 env/file 存储返回明确的不支持错误，不再静默 `Ok(())`

## 边界

### 允许修改
- crates/shadow-provider/src/deepseek/mod.rs
- crates/shadow-provider/src/deepseek/sse.rs
- crates/shadow-provider/src/deepseek/backoff.rs
- crates/shadow-provider/src/openai/mod.rs
- crates/shadow-provider/src/openai/sse.rs
- crates/shadow-provider/src/credential.rs
- crates/shadow-provider/src/error.rs
- crates/shadow-provider/src/provider.rs

### 禁止做
- 不回归 Responses API（OpenAI 仅 `/chat/completions`）
- 不改变 429/503 重试、500/502/504 不重试的既有 HLD §7 语义
- 不删除 OpenAI 已实现的非流响应守卫能力

## 完成条件

### Rule: streaming-never-aborted — 流式生成不被总超时切断

场景: 流动流超过 1 分钟不中止（critical）
  标签: critical
  测试:
    过滤: test_deepseek_flowing_stream_not_aborted_by_total_timeout
    层级: 集成
  假设 生成持续稳定输出超过 60 秒且每次 read 间隔 < 空闲阈值
  当 使用 `connect_timeout + read_timeout` 装配的 DeepSeek 客户端流式返回
  那么 流不被切断，整段输出完整返回

### Rule: max-tokens-forwarded — DeepSeek 转发输出上限

场景: DeepSeek 请求体含调用方 max_tokens（critical）
  标签: critical
  测试:
    过滤: test_deepseek_request_carries_max_tokens
    层级: 单元
  假设 ChatRequest.max_tokens = Some(512)
  当 构建 DeepSeek 请求体
  那么 请求体 JSON 含 `"max_tokens": 512`

### Rule: sse-parser-single-source — Chat-Completions SSE 解析单源且错误一致

场景: OpenAI 坏帧报 BadFrame（critical）
  标签: critical
  测试:
    过滤: test_openai_bad_frame_surfaces_error
    层级: 单元
  假设 流中出现非 JSON 数据帧
  当 parse 该帧
  那么 返回 `BadFrame` 错误而非静默空结果

场景: 非流响应被拒绝
  测试:
    过滤: test_non_stream_response_rejected
    层级: 单元
  假设 200 响应体无任何 `data:` 载荷
  当 parse 该流
  那么 返回明确错误（`BadFrame` 非流响应），不产生空成功

场景: 解析错误后流不再产出
  测试:
    过滤: test_sse_error_terminates_stream
    层级: 单元
  当 解析器已产生一个错误
  那么 后续 poll 返回结束而非继续产出块

场景: DeepSeek/OpenAI 共用同一解析实现
  测试:
    过滤: test_adapters_share_sse_parser
    层级: 单元
  当 检查实现
  那么 DeepSeek 与 OpenAI 解析路径来自同一函数（参数化 usage 映射），无重复副本
    （[045 修订 2026-09-25 复审 F-14] 家族成员由内容派生：凡生产段含引号端点字面量
    `"{}/chat/completions"` 的 `impl Provider for` 文件自动纳入并须有同级 sse.rs——
    第四适配器零登记受约束；引号字面量判定不含自由子串，文档注释提及不误扫非成员）

### Rule: circuit-breaker-resets — 熔断器 cooldown 重置

场景: cooldown 后单次失败不再立即重开（critical）
  标签: critical
  测试:
    过滤: test_breaker_resets_after_cooldown
    层级: 单元
  假设 熔断器已 open 且 cooldown 已过
  当 发生一次失败
  那么 不因残留计数立即重开

场景: 401 不触发容量熔断
  测试:
    过滤: test_auth_error_does_not_open_circuit
    层级: 单元
  当 连续发生 401 认证错误
  那么 熔断器不 open（或返回真实 Auth 错误而非 CircuitOpen）

### Rule: jitter-seed-variability — 重试抖动种子可变

场景: 不同种子实例抖动偏移不同
  测试:
    过滤: test_jitter_differs_across_instances
    层级: 单元
  假设 两个背压实例使用不同的注入种子
  当 以相同尝试计数计算 `jitter`
  那么 两实例的偏移值不同

### Rule: set-not-silent — 存储 set 不静默

场景: env/file 存储 set 返回明确错误
  测试:
    过滤: test_env_file_store_set_returns_explicit_error
    层级: 单元
  当 对 EnvCredential/AuthFileStore 调用 set
  那么 返回明确的不支持错误而非 `Ok(())`

## 排除范围

- 缓存参数（min tokens/TTL/命中定价）调整（合约 005/039 覆盖）
- Anthropic 适配器 max_tokens 默认值语义