spec: task
name: "shadow-095-m3-idle-message-single-source-and-retry-loop-hygiene"
inherits: project
tags: [m3, review-fix, provider, core, class-level, done]
depends: [shadow-091-m3-anthropic-reliability-symmetry]
estimate: 1d
---

## 意图

处置 M3 五轮评审确认的「跨 crate 隐式契约与死分支」类级缺陷两族：(1) **idle 错误
消息的魔法字符串耦合**——shadow-provider `with_idle_timeout`（lib.rs）生产
`Upstream { status: 0, message: "stream idle timeout" }`，shadow-core
`drive_turn` 错误分类（agent/mod.rs:615）用 `message == "stream idle timeout"`
字符串精确匹配把它归类为事件 kind `timeout`（044 语义）。两侧无共享常量、无跨
crate 守卫钉等值：provider 侧任何改写（如附加窗口信息 "stream idle timeout
(60s)"）都让 core 分类**静默**退化为 `provider`，044 的事件语义破坏且无测试报
警——违反「词汇表单源」纪律（敏感键 redaction / 事件词汇表都以 protocol 单源
为纲，错误分类词汇不应例外）。(2) **重试循环死分支 + core 死 arm + 过时文档
注释**——三适配器的 `response.ok_or_else("retries exhausted")` 兜底在
`attempts >= 1` 时不可达（循环末次 `Err` 必走 `return e`，`Ok` 必 break），
伪造错误类型会掩盖真实上抛错误误导诊断；core `drive_turn` 的
`LoopError::TimedOut => "timeout"` arm 在 091 后不可达（唯一构造点是
run_turn 外层 whole-turn timeout，它自推事件后直接返回，drive_turn future 被
drop 不会进该 match）；drive_turn 的 doc 注释仍写「Each phase keeps its own
stream-idle fallback」与 091 建立的结构守卫（断言 core 无 stream_idle）直接
矛盾。本合约把「idle 错误词汇单源 + 重试循环终分支收敛 + 注释与行为一致」固化为
类级不变量。

## 已定决策

- **idle 消息常量单源**：shadow-provider `lib.rs` 新增
  `pub const STREAM_IDLE_MESSAGE: &str = "stream idle timeout";`，
  `with_idle_timeout` 的错误构造改为消费该常量。shadow-core 的匹配改为
  `message == shadow_provider::STREAM_IDLE_MESSAGE`。零行为变化（字节相等），
  纯单源化——这是把 091 已裁决的「idle 家族由 Upstream+消息承载」机制补上
  缺失的编译期锚点，不是重新设计。
- **跨 crate 等值守卫**：shadow-provider 侧新增守卫测试（`with_idle_timeout`
  产出的错误消息 == `STREAM_IDLE_MESSAGE`）；shadow-core 侧既有
  `test_stream_idle_timeout_kind_is_timeout` 场景钉死消费端分类。两侧各自钉
  常量语义，任一侧改写立即在己方 crate 测试失败（不需要跨 crate 测试——常量
  本身就是共享锚点，两侧引用同一符号后「改写」只能通过改常量发生，而改常量
  必然同时通过两侧编译并触发两侧语义测试重评）。
- **重试循环终分支收敛（三适配器一致）**：`attempts` 循环保证循环正常退出时
  `response` 必为 `Some`（末次 `Err` 必 return、`Ok` 必 break），将
  `let response = response.ok_or_else(...)?` 改为对循环形状的直接断言形态：
  统一重构为「循环内 `Ok` 即返回流构造、循环耗尽即 `Err(final_error)` 上抛」
  的结构（`final_error` = 末次真实错误，循环外不再存在伪造分支）——三种实现
  形态等价，选「循环返回真实错误」形态消除死分支。anthropic / deepseek /
  openai 三处**必须同型收敛**（只改一处即半完成形态）。行为零变化：可重试
  错误重试次数、退避序列、不可重试错误立即上抛、成功路径全部不变。
- **core 死 arm 删除**：`drive_turn` 错误分类 match 删除
  `LoopError::TimedOut` arm（不可达：唯一构造点在 run_turn 外层 timeout，
  该路径自推 `interrupted` 事件并直接构造 `Err(TimedOut)` 返回，错误不再流入
  drive_turn 的 phase 错误处理）。删除后 match 只剩 `Provider(Upstream`
  idle 匹配 → "timeout"` 与 `_ => "provider"` 两臂。`LoopError::TimedOut`
  变体本身保留（run_turn 外层 timeout 仍用它）。
- **drive_turn doc 注释如实化**：删除「Each phase keeps its own stream-idle
  fallback so a single hanging request cannot block the turn forever」表述，
  改写为「流的 idle 判定唯一权威在 provider 层 `with_idle_timeout`（091）；
  core 只受 caller 的 whole-turn timeout 约束」——与
  `test_core_no_outer_stream_timeout` 结构守卫一致。注释-行为一致性由新增
  守卫测试钉死（见场景）。
- 零回归纪律：091/044/038/084 既有场景原样通过——
  `test_phase_timeout_still_applies`、`test_stream_idle_timeout_kind_is_timeout`、
  `test_anthropic_idle_window_not_clamped`、`test_idle_timeout_family`、
  `test_anthropic_429_retries_with_backoff`、
  `test_anthropic_retries_exhausted_errors`、
  `test_max_retries_zero_still_attempts`（deepseek）、
  `test_openai_429_retries_with_backoff`。

## 边界

<!-- lint-ack: decision-coverage — 常量单源决策由 idle-message-constant-single-source 前两个场景覆盖（生产侧消费 + core 分类消费同一符号），终分支收敛决策由 retry-loop-terminal-branch 全部 4 个场景覆盖；决策关键词为技术中文表述未被 matcher 识别；零回归纪律由各 Rule 的零回归场景覆盖 -->

### 允许修改
- crates/shadow-provider/src/lib.rs（STREAM_IDLE_MESSAGE 常量 +
  with_idle_timeout 消费 + 守卫测试）
- crates/shadow-core/src/agent/mod.rs（匹配改用常量、死 arm 删除、doc 注释
  如实化、注释一致性守卫测试）
- crates/shadow-provider/src/anthropic/mod.rs、deepseek/mod.rs、openai/mod.rs
  （重试循环终分支收敛，行为零变化）
- crates/shadow-provider/src/lib.rs（pub use 补充 STREAM_IDLE_MESSAGE，若
  lib.rs 已是定义处则直接 pub）

### 禁止做
- 不允许只单源化 core 匹配而不让 with_idle_timeout 消费常量（生产侧与消费侧
  必须引用同一符号——只改一侧即半完成形态）
- 不允许三适配器只收敛一或两处重试循环死分支（anthropic/deepseek/openai
  必须全部迁移到「循环返回真实错误」形态）
- 不允许删除 `LoopError::TimedOut` 变体或 run_turn 外层 whole-turn timeout
  语义（091 禁止做条款继续有效）
- 不允许在重试循环收敛中改动可重试判定集合 / 退避参数 / breaker 记录行为
  （is_retryable 单源与 OPENAI_MAX_RETRIES 常量原样）
- 不改 `with_idle_timeout` 的超时语义与 STREAM_IDLE_TIMEOUT 常量值（216 修订：常数值
  放宽为 60s 家族同值，超时语义与 STREAM_IDLE_MESSAGE 单源纪律不变，常数冻结由 216
  承接）
- 不新增依赖

## 完成条件

### Rule: idle-message-constant-single-source — idle 错误词汇跨 crate 单源

场景: 常量在生产侧消费（critical）
  标签: critical
  测试:
    过滤: test_with_idle_timeout_uses_shared_constant
    层级: 单元
  假设 一个超时窗口内不产 chunk 的流
  当 with_idle_timeout 包装该流并等待窗口耗尽
  那么 产出的错误为 Upstream { status: 0 } 且 message 与
  STREAM_IDLE_MESSAGE 常量字节相等
  并且 shadow-provider 生产源码中该消息字面量仅出现在常量定义处（守卫扫描）

场景: core 分类消费同一常量（critical）
  标签: critical
  测试:
    过滤: test_stream_idle_timeout_kind_is_timeout
    层级: 集成
  假设 044/091 建立的 idle 错误分类基线（HangingProvider 短 idle 窗口）
  当 provider 层 idle 错误流入 drive_turn 错误处理
  那么 终态错误事件的 kind 为 timeout
  并且 agent/mod.rs 非测试源码中不存在 "stream idle timeout" 字面量
  （匹配经 STREAM_IDLE_MESSAGE 符号引用，守卫扫描钉死）

场景: idle 家族零回归
  测试:
    过滤: test_idle_timeout_family
    层级: 单元
  假设 084 建立的三适配器 idle 家族基线
  当 家族测试执行
  那么 三适配器 idle 错误族原样通过

### Rule: retry-loop-terminal-branch — 三适配器重试循环无伪造终分支

场景: anthropic 循环耗尽上抛末次真实错误
  测试:
    过滤: test_anthropic_retries_exhausted_errors
    层级: 集成
    替身: 本地 TCP 全 429 端点
  假设 全 429 端点与 max_retries = 1 的 anthropic provider 且循环耗尽时持有末次 429 错误
  当 stream_chat 发起请求
  那么 恰发 2 次请求（1 + 1 重试）且上抛的末次错误归入 RateLimited 族而非伪造的
  Upstream 族合成错误

场景: deepseek 循环终分支收敛零回归
  测试:
    过滤: test_max_retries_one_allows_one_retry
    层级: 单元
  假设 deepseek 重试基线
  当 max_retries = 1 全失败场景执行
  那么 恰发 2 次且错误为末次真实错误族

场景: openai 循环终分支收敛零回归
  测试:
    过滤: test_openai_429_retries_with_backoff
    层级: 单元
  假设 openai 重试基线
  当 429 后 200 场景执行
  那么 重试后成功且退避序列不变

场景: 三适配器无 retries-exhausted 字面量回潮
  标签: critical
  测试:
    过滤: test_no_fabricated_retries_exhausted
    层级: 单元
  假设 伪造的重试耗尽合成错误字符串为已知字面量
  当 守卫扫描三适配器非测试源码
  那么 不存在该字面量
  （循环耗尽路径上抛末次真实错误，无伪造分支）

### Rule: core-error-classification-hygiene — core 错误分类与注释如实

场景: drive_turn 无不可达 TimedOut arm（critical）
  标签: critical
  测试:
    过滤: test_drive_turn_match_arms_reachable
    层级: 单元
  当 守卫解析 agent/mod.rs 的 drive_turn 错误分类 match
  那么 不含 LoopError::TimedOut 模式臂
  并且 含 STREAM_IDLE_MESSAGE 引用臂与兜底 provider 臂

场景: drive_turn 文档注释与结构守卫一致（critical）
  标签: critical
  测试:
    过滤: test_drive_turn_doc_matches_091
    层级: 单元
  当 守卫扫描 agent/mod.rs 非测试源码的 drive_turn doc 注释
  那么 不含 stream-idle fallback 表述
  并且 含 idle 权威在 provider 层的表述（与 test_core_no_outer_stream_timeout
  同向）

场景: phase 超时路径零回归
  测试:
    过滤: test_phase_timeout_still_applies
    层级: 单元
  假设 091 迁移后的 provider 层 idle 窗口基线
  当 挂起流超过 idle 窗口
  那么 错误为 provider 层 Upstream idle 族（kind = timeout）
