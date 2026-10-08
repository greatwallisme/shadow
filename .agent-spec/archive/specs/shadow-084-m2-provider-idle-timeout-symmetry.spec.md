spec: task
name: "shadow-084-m2-provider-idle-timeout-symmetry"
inherits: project
tags: [m2, review-fix, provider, class-level, done]
depends: [shadow-080-m2-config-provider-reliability]
estimate: 0.5d
---

## 意图

处置 M2 二轮评审发现的**三适配器 idle timeout 家族不对称缺陷**（080 修复自身引入）：HLD §7
可靠性常数要求三个 chat 适配器行为一致，实际仅 DeepSeek 消费 `stream_idle_timeout`——
`shadow-provider/src/openai/mod.rs:377-379` 尾部裸 `parse_sse` 无 idle 包裹，连
`stream_idle_timeout` 配置字段都不存在；`shadow-provider/src/anthropic/mod.rs:491-493`
更矛盾：**字段存在且配置了** `STREAM_IDLE_TIMEOUT` 常数，但 `stream_chat` 尾部同样裸
`parse_sse`，配置面形同虚设（用户设置了也不生效）。后果：OpenAI/Anthropic 端点连接存活但
停止发字节（代理挂起、上游半死）时，流永不产出也永不报错，agent 主循环无限期停在该 turn——
正是 DeepSeek 引入 idle timeout 所防御的场景。本合约把「idle timeout 家族完备」固化为
provider 层不变量，并以家族表驱动测试 + 结构守卫封死第四适配器裸奔。

## 已定决策

- **家族完备（类级）**：`deepseek::stream_chat` 既有包裹提为 crate 级共享包装
  `with_idle_timeout(stream, idle)` 上移公开（`backoff.rs` 同层落位或 provider 公开面），
  openai/anthropic 两侧 `stream_chat` 尾部同样经 `with_idle_timeout(sse,
  self.config.stream_idle_timeout)` 包裹；三适配器共用同一包装单源，禁止各自手写 idle 逻辑。
- **OpenAI 配置面补齐**：`OpenAIProviderConfig` 增 `stream_idle_timeout: Duration` 字段
  （default `STREAM_IDLE_TIMEOUT`，常数从 deepseek 同名私有提升为 crate 级共享常数），CLI/SDK
  侧任何构造点按既有 deepseek 字段同构补齐（含 `Default`/builder 链）。
- **idle 错误家族单源**：超时错误归入 `ProviderError::Upstream { status: 0 }` 家族
  （[084 修订 2026-09-25 评审 PR-9] 原文误写 `Network`，与本约负例场景、deepseek 既有映射及
  095 裁定相抵，原地改正——idle 断流不是可合成的 `reqwest::Error`，归 `Upstream`，不新增
  错误变体），错误消息含 `idle` 语义词（`stream idle` 家族措辞），三面措辞单源（包装内部
  一处产生）。
- **`test_idle_timeout_family` 家族表驱动测试**：新增表驱动测试逐适配器
  （deepseek/openai/anthropic）注入「接受请求后挂起不发字节」的本地 stub，断言三面均在
  `stream_idle_timeout` 内以 `ProviderError::Upstream { status: 0 }` 家族错误结束流（家族级
  断言，非单适配器例证）。
- **结构守卫（`test_idle_timeout_family_guard`）**：provider 测试内新增守卫——扫描适配器
  实现源码的 `stream_chat` 尾部（`bytes_stream()` 之后）必须经 `with_idle_timeout` 包裹，
  缺任何一面守卫即失败（对齐 081 守卫写法，扫描源码结构不扫注释）。
  [084 修订 2026-09-25 评审 PR-4] 扫描形态从固定三文件清单改为目录扫描：凡生产段含
  `impl Provider for` 的 src 源文件自动纳入，第四适配器零登记即受约束。
- 既有行为零变化：deepseek 既有 idle 测试（`deepseek/mod.rs` tests）不回归；三适配器既有
  全部测试不回归。

## 边界

### 允许修改
- crates/shadow-provider/src/lib.rs（with_idle_timeout/STREAM_IDLE_TIMEOUT 公开落位）
- crates/shadow-provider/src/deepseek/mod.rs（包裹调用改共享单源 + 测试）
- crates/shadow-provider/src/openai/mod.rs（包裹 + stream_idle_timeout 字段 + 测试）
- crates/shadow-provider/src/anthropic/mod.rs（包裹消费既有字段 + 测试）
- crates/shadow-provider/Cargo.toml（仅当共享包装需要，预期零新增）
- crates/shadow-cli、crates/shadow-sdk（仅当 OpenAIProviderConfig 新字段波及构造点；预期仅
  默认值链，无行为变化）

### 允许修改（补充）
- crates/shadow-provider/src/backoff.rs（`with_idle_timeout` 若落位 backoff.rs 同层单源）

### 禁止做
- 不改 `Provider` trait / `Streaming` 形状（idle 包裹是流内部机制，外部形状不变）
- 不改 deepseek 既有 idle 行为语义（错误变体、超时值、STREAM_IDLE_TIMEOUT 常数值不变；
  216 修订：常数值放宽为 60s 家族同值，错误变体与措辞纪律不变，超时值冻结由 216 承接）
- 不新增 ProviderError 变体（idle 断流归 `Upstream { status: 0 }` 家族，沿用 deepseek 映射；
  [084 修订 2026-09-25 评审 PR-9] 原文 `Network` 系过时文本，改正）
- 不做请求级（非流级）timeout（请求级已有 request_timeout 家族，不重叠）
- 不引入重试/退避（idle 断流不自动重试；退避属 backoff.rs 既有机制，本合约不扩其语义；
  216 修订：provider 层纪律不变，core 流相位有界重试由 216 另立承接）

## 完成条件

### Rule: idle-timeout-family — 三适配器 idle timeout 家族完备

<!-- lint-ack: external-io-error-strength — 场景使用本地 127.0.0.1 TcpListener stub（项目既有 provider 测试纪律），无外部网络依赖 -->
场景: 三适配器挂起流均在配置超时内断流（critical）
  标签: critical
  测试:
    过滤: test_idle_timeout_family
    层级: 单元
  假设 三适配器（deepseek/openai/anthropic）各自的本地 stub 端点（127.0.0.1 TcpListener）接受请求后挂起不发字节，
    超时设 200ms:
    | 适配器    | 字段                     |
    | deepseek  | stream_idle_timeout      |
    | openai    | stream_idle_timeout      |
    | anthropic | stream_idle_timeout      |
  当 各自 `stream_chat` 后逐 chunk 消费
  那么 三面均在 2s 内以 `ProviderError::Upstream { status: 0 }` 家族错误结束流
  并且 错误消息含 `idle` 语义词（家族措辞单源）

场景: OpenAI 配置字段默认值与 deepseek 同构（critical）
  标签: critical
  测试:
    过滤: test_openai_stream_idle_timeout_default
    层级: 单元
  假设 模型名参数取固定值 m（任意合法模型名，断言与模型无关）
  当 `OpenAIProviderConfig::new` 以该参数构造
  那么 `stream_idle_timeout == STREAM_IDLE_TIMEOUT`（crate 级共享常数，三面同值）

场景: 家族结构守卫封死裸 parse_sse（critical）
  标签: critical
  测试:
    过滤: test_idle_timeout_family_guard
    层级: 单元
  当 `test_idle_timeout_family_guard` 守卫扫描三适配器 mod.rs 的 `stream_chat` 尾部
    （任一尾部移除 `with_idle_timeout` 包裹即触发）
  那么 守卫测试失败（家族完备是结构事实，未来第四适配器同样受约束）
  并且 错误消息指出缺失包裹的适配器名（stdout 可观测的守卫输出）

<!-- lint-ack: external-io-error-strength — 场景复用 deepseek 既有本地 stub 测试，无外部网络依赖 -->
场景: deepseek 既有 idle 语义不回归（负例）
  测试:
    过滤: test_deepseek_idle_timeout_ends_stalled_stream
    层级: 单元
  假设 deepseek 端点接受请求后挂起不发字节（本地 127.0.0.1 测试服务器），超时设 200ms
  当 `test_deepseek_idle_timeout_ends_stalled_stream` 运行
  那么 通过（超时语义与常数值不变；错误家族随共享单源 `with_idle_timeout` 保持 deepseek 既有 `Upstream` 映射，`stream idle` 措辞不变）

场景: 结构守卫运行（负例）
  测试:
    过滤: test_idle_timeout_family_guard
    层级: 单元
  当 守卫扫描三适配器源码 `stream_chat` 尾部
  那么 三面均经 `with_idle_timeout` 包裹（守卫通过；移除任一包裹后守卫失败）

场景: 三适配器既有行为零回归（负例）
  测试:
    过滤: test_openai_effort_max_maps_to_high
    层级: 单元
  当 `test_openai_effort_max_maps_to_high` 与 provider crate 既有全部测试运行
  那么 全部通过（新字段默认值不改变既有构造与流行为）
