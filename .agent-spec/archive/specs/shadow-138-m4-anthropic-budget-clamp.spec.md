spec: task
name: "shadow-138-m4-anthropic-budget-clamp"
inherits: project
tags: [m4, fix, provider, anthropic, thinking, correctness, done]
depends:
  - shadow-135-m4-effort-default-wiring
estimate: 0.5d
---

## 意图

136 评审次号发现（135 引入的潜伏雷）：Messages API 要求 `budget_tokens` 严格小于 `max_tokens`，
而 135 的 budget 阶梯 `Max=32_768` 高于 `DEFAULT_MAX_TOKENS=20_000`（build_body 对无显式
max_tokens 的请求兜底 20000）——effort=max + thinking=true 时每请求必 400
（"max_tokens must be greater than thinking.budget_tokens"）；High=16384 在调用方传入更小
max_tokens 时同样越界。CLI 当前不给 anthropic 设 thinking=true 故未触发，但阶梯一旦接线即爆。
本合约把阶梯与 max_tokens 的约束在 wire 组装点闭环。

## 已定决策

- **钳制规则（单点）**：`build_body` 先定 `max_tokens`（`request.max_tokens` 兜底
  `DEFAULT_MAX_TOKENS`），再算 `budget = max(1024, min(阶梯值, max_tokens - 1))`——
  1024 为 API extended-thinking 下限；min 单调不产生档位倒挂（紧预算下高档位饱和到同一值，
  合法且可解释）
- **放不下即省略**：钳制后 `budget >= max_tokens`（仅可能发生在 max_tokens ≤ 1024 的极端
  预算）→ 整个 thinking 块不上 wire——请求形状无法合法承载思考时，省略优于非法请求；这是
  请求形状适配，不是配置错误，不报错
- **阶梯场景修订 `test_anthropic_thinking_budget_effort_ladder`**（135 原决策与 API 约束冲突，
  属「原决策本身错误」例外）：默认 max_tokens=20000 期望值改为
  None=10000 / Low=4096 / Medium=10000 / High=16384 / Max=19999（Max 被钳到
  max_tokens-1）；阶梯常量本身不变，钳制只发生在 wire 组装点
- 阶梯常量、effort 类型化、latch 语义全部保持 135 定案

## 边界

### 允许修改
- crates/shadow-provider/src/anthropic/mod.rs（build_body 钳制 + thinking_budget_tokens
  签名 + 常量文档 + 测试）
- crates/shadow-provider/src/anthropic/tests.rs（阶梯测试期望值更新 + 新表驱动测试）
- specs/shadow-135-*.spec.md（阶梯场景 wire 值随钳制修订，标注 138 修订来源）
- specs/shadow-138-*.spec.md（本合约自身）

### 禁止做
- 不允许改阶梯常量本身（4096/10000/16384/32768 保持 135 定案）
- 不允许改 effort 类型化与 latch 拒绝语义
- 不允许在 max_tokens 充足时改变任何档位的 wire 值（Medium/None 的 10000 与 Low/High 原值
  在默认预算下逐字节不变）
- 不允许用 unwrap()/todo!()

## 完成条件

<!-- lint-ack: error-path — 钳制是纯函数适配无新增错误分支；「放不下」路径已由省略场景显式钉住 -->
### Rule: budget-clamp — 钳制表驱动
场景: 阶梯乘预算全表断言
  测试:
    过滤: test_thinking_budget_clamped_below_max_tokens
    层级: 单元
  假设 thinking enabled 且 effort/max_tokens 组合为 (None,20000)/(Low,20000)/(Medium,20000)/(High,20000)/(Max,20000)/(Max,4096)/(Max,2000)
  当 构建请求体
  那么 budget_tokens 分别为 10000/4096/10000/16384/19999/4095/1999（全部严格小于 max_tokens）

场景: 预算放不下时省略 thinking 块
  测试:
    过滤: test_thinking_dropped_when_budget_cannot_fit
    层级: 单元
  假设 thinking enabled 且 max_tokens 为 1024
  当 构建请求体
  那么 请求体不含 thinking 键且其余字段原样

### Rule: default-budget-regression — 默认预算回归锚
场景: 默认预算下非 Max 档位字节不变
  测试:
    过滤: test_anthropic_thinking_budget_effort_ladder
    层级: 单元
  假设 135 既有阶梯测试 `test_anthropic_thinking_budget_effort_ladder`（Max 期望值修订为 19999）
  当 运行
  那么 全表断言原样通过
