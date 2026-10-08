spec: task
name: "shadow-108-m3-backoff-predicate-single-source"
inherits: project
tags: [m3, review-fix, provider, class-level, single-source, done]
depends: [shadow-100-m3-anthropic-resilience]
estimate: 0.5d
---

## 意图

处置 M3 七轮评审 finding：**`is_permanent_client_error` 声称共享单源但未落实**——契约 100 把它提为 `backoff.rs` 共享谓词（backoff.rs:36-44，含 `InvalidRequest` 分支），但 deepseek/mod.rs:285-291 与 openai/mod.rs:401-407 仍各持私有副本且**缺 `InvalidRequest` 分支**——三份重复谓词正是契约 091/100 禁止的漂移源；今日分叉潜伏（兄弟适配器 attempt_once 暂不产生该变体），下次只改一处即产生真实行为分叉。

事实链：backoff.rs:36-44 新谓词 `Auth(_) | InvalidRequest(_) || Upstream 400..500`；deepseek/mod.rs:285-291 私有谓词 `Auth(_) || Upstream 400..500`（无 InvalidRequest）；openai/mod.rs:401-407 同；`is_retryable`（backoff.rs:21-26）已是三适配器共享单源（契约 091 纪律）——`is_permanent_client_error` 应同规。

**交互推演**：谓词的消费者是三个适配器的熔断器记录点（`!is_permanent_client_error(&e)` 时 `record_failure`）；同一错误变体在三个适配器必须同一裁决。修复触碰的既有机制：三处熔断器集成、`ProviderError` 变体集、契约 091 的「no adapter may keep a private copy」纪律。

## 已定决策

- **删除 deepseek/openai 私有副本**：deepseek/mod.rs 与 openai/mod.rs 的 `is_permanent_client_error` 私有函数删除，调用点改 `crate::backoff::is_permanent_client_error`——与 anthropic 同源。
- **共享谓词语义定稿**：`Auth` / `InvalidRequest` / `Upstream{status ∈ 400..500}` 为永久客户端错误（不 trip 熔断器）；`RateLimited` / `Network` / `Upstream{status ∉ 400..500}` 非永久（计入熔断器）——共享版本为唯一裁决，行为与 anthropic 现状一致（兄弟适配器若未来产生 InvalidRequest 变体，裁决自动一致）。
- **单源结构守卫（反向实现捕获力）**：结构守卫断言 provider crate 的 deepseek/openai 生产源码不含 `fn is_permanent_client_error` 定义（只允许 backoff.rs 一处）；撤掉修复（恢复私有副本）守卫必须红。
- **零回归纪律**：既有熔断器测试原样通过——anthropic `test_anthropic_breaker_opens_and_fast_fails`、`test_anthropic_auth_error_does_not_trip_breaker`、`test_anthropic_breaker_recovers_on_success`；deepseek/openai 既有 breaker 测试（若有）不动。

## 边界

### 允许修改
- crates/shadow-provider/src/deepseek/mod.rs（删私有谓词 + 调用点改单源）
- crates/shadow-provider/src/openai/mod.rs（删私有谓词 + 调用点改单源）
- crates/shadow-provider/src/backoff.rs（仅注释/文档补充，谓词语义不动）
- 相关测试

### 禁止做
- 不允许 provider crate 出现第二处 `fn is_permanent_client_error` 定义（单源即唯一源）
- 不允许改动共享谓词的裁决语义（Auth/InvalidRequest/Upstream 4xx 永久；RateLimited/Network 计入）
- 不允许把 `is_retryable` 与 `is_permanent_client_error` 合并或互相借用分支

## 完成条件

场景: 三适配器共用同一谓词（critical）
  测试:
    过滤: test_breaker_predicate_single_source
    层级: 守卫
  当 检查 deepseek/mod.rs 与 openai/mod.rs 生产源码
  那么 不存在 `fn is_permanent_client_error` 定义
  并且 两文件调用点引用 `crate::backoff::is_permanent_client_error`
  并且 三适配器熔断读路径失败关闭（`map_or`）且写路径双臂保持 `if let Ok` 无 panic
    形态，均受同一守卫钉住（[108 修订 2026-09-25 复审 F-2]）

场景: 零回归——既有熔断器测试原样通过
  测试:
    过滤: test_anthropic_breaker_opens_and_fast_fails
    层级: 单元
  当 运行既有熔断器场景套件（anthropic 打开/恢复/auth 不 trip、deepseek 同族）
  那么 全部通过且裁决语义不变

<!-- lint-ack: verification-metadata-suggestion — 谓词裁决场景由表驱动单测计算验证，无外部 I/O 需人工审核 -->
<!-- lint-ack: bdd-rule-grouping — 场景按单源/裁决/零回归维度平铺 -->

场景: 共享谓词裁决定稿
  测试:
    过滤: test_backoff_is_permanent_client_error_verdicts
    层级: 单元
  当 对错误变体表逐项调用共享谓词
  那么 Auth / InvalidRequest / Upstream{400..500} 返回 true
  并且 RateLimited / Network / Upstream{500} 返回 false

场景: anthropic 熔断器行为不变（零回归）
  测试:
    过滤: test_anthropic_auth_error_does_not_trip_breaker
    层级: 单元
  当 持续 6 次 auth 错误请求
  那么 每次均返回 Auth 错误而非 CircuitOpen

场景: deepseek 熔断器行为不变（零回归）
  测试:
    过滤: test_auth_error_does_not_open_circuit
    层级: 单元
  假设 401 拒绝端点
  当 持续 6 次请求
  那么 每次均返回 Auth 错误而非 CircuitOpen
