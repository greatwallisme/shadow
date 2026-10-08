spec: task
name: "shadow-148-m4-subagent-boundary-inheritance"
inherits: project
tags: [m4, review-fix, subagent, core-loop, done]
depends: [shadow-143-m4-turn-boundary-no-hard-ceiling, shadow-147-m4-session-limits-resolution-chain-assembly]
estimate: 1d
---
## 意图

处置 debda5f（143–145）max 评审 findings：143 删除迭代帽与 2 分钟默认整轮超时后，
子代理 child loop 仍是裸 `AgentLoop::new`——无 compactor、无 turn timeout、不继承
父会话任何 `[provider.*]` limits，合约声称的物理边界「上下文窗口 + auto-compaction」
对子代理不存在：tool-only child 可使父 `task` 调用无限悬挂，直至端点以上下文超限拒绝
（deepseek 默认 1M = 巨额消耗后才失败）。同时软完成平移遗留两处判别缺陷：
EmptyResponse 软完成臂丢失旧实现的显式 break，maxTurns>1 时已收工的 child 被继续驱动，
且第二轮请求历史尾部是 EmptyResponse 失败路径注入的 `[assistant error:]` 占位；
零产物（无工具结果亦无文本）的首轮 EmptyResponse 由 Failed 改判 ok:true 空成功，掩盖
委派失败。另有 spec 099 已定决策残留耗尽注入断言未随原地修订清除。
本合约类级修复「child 边界继承 × 软完成判别与终止 × 合约文本一致」三个缺陷家族。

## 已定决策

- child 边界继承族：SubagentRuntime 持有一组边界参数（resolved 窗口 / auto-compactor /
  opt-in 整轮 timeout / 输出上限），child loop 构造经单一继承路径应用全部参数；生产段
  禁绝未经 limits 应用的裸构造形态；参数集一处定义、表驱动传递，禁止逐字段散落赋值
<!-- lint-ack: decision-coverage — 由 child-boundary-inheritance 规则四场景覆盖 -->
- [148 修订 2026-09-26 复审随车] 单一继承路径函数化收编：child loop 构造收敛为
  `SubagentRuntime::build_child_loop` 关联函数（provider/registry/context/clock/boundary
  五参，clock 可选——memory 子代理无运行时时钟），`build_child_loop_with` 退化为 runtime
  自面委托；memory dream / extraction / recall selector 三面手写装配副本（含 recall
  selector 残留的 window-先-output-后反模式序与 selector 无 compactor 的裸形态）全部改经
  此单函数——「生产段禁绝裸构造」由结构性单点兑现而不再依赖各面自觉；预算 builder 经
  `AgentLoop::rebuild_budget` 顺序无关（144 随车），装配序不再是需要各面遵守的约定
  （由 child-boundary-inheritance 规则既有四场景覆盖）
- 软完成终止语义：软完成（有产物的 tool-only 安静收工）即终止本轮委派驱动，恢复旧
  break 语义；软完成后不再消耗 max_turns 剩余轮次驱动同一 child
<!-- lint-ack: decision-coverage — 由 soft-completion-discrimination 规则场景覆盖 -->
- 零产物判别：无任何工具结果亦无文本增量的 EmptyResponse 不构成软完成——委派以
  Failed 终止并照常上报错误事件（ok:false 形态不变）
<!-- lint-ack: decision-coverage — 由零产物场景覆盖 -->
- 占位隔离：软完成聚合进父会话的产物不得包含失败占位文本（"[assistant error:" 不进入
  聚合结果）；后续轮次的请求历史不得以其为尾部
<!-- lint-ack: decision-coverage — 由占位隔离场景覆盖 -->
- spec 一致：specs/shadow-099 已定决策列表的耗尽注入残留句清除，与 143 原地修订对齐
<!-- lint-ack: decision-coverage — 由结构守卫场景覆盖 -->

## 边界

### 允许修改
- crates/shadow-core/src/subagent/**
- crates/shadow-core/src/agent/**
- specs/shadow-099-m3-role-alternation-after-failure.spec.md

### 禁止做
- 不重新引入任何形式的工具轮次计数上限（143 禁令延续：常量/配置键/环境变量均不允许）
- 不改变 RESULT_TOKEN_CAP 数据预算语义（合约 097 面不动）
- 不改变父循环四出口臂与占位注入的既有语义（099/037 其余面不动）
- 不改变会话 JSONL 事件 schema 字段

## 完成条件

### Rule: child-boundary-inheritance — child 边界参数继承族

<!-- lint-ack: error-path — 超时场景本身即失败路径 -->

场景: child 继承 resolved 窗口与压缩驱动（critical）
  标签: critical
  测试:
    过滤: test_child_loop_inherits_resolved_window_and_compactor
    层级: 单元
  假设 父装配链以 resolved 窗口 500000 与同参 compactor 构造 SubagentRuntime
  当 驱动一个 child 任务并检查其内部 loop
  那么 child 的 context_window 为 500000 且装有同参 auto-compactor

场景: child 继承 opt-in 整轮超时
  测试:
    过滤: test_child_loop_inherits_turn_timeout
    层级: 单元
  假设 父会话显式启用 turn_timeout=1s 且脚本化 provider 每 phase 耗时超限
  当 child 运行
  那么 child 以 TimedOut 结束而非无限执行

场景: child 继承输出上限覆盖
  测试:
    过滤: test_child_loop_inherits_max_output_tokens
    层级: 单元
  假设 limits 的 max_output_tokens 为 Some(4096)
  当 child 发起 provider 请求
  那么 请求 max_tokens 为 4096

场景: 裸构造无边界形态禁绝（结构守卫）
  测试:
    过滤: test_subagent_child_bare_construction_guard
    层级: 单元
  当 对 subagent 生产段做结构检查
  那么 child loop 构造全部经过单一继承路径（不存在未经边界参数应用的裸 AgentLoop::new 形态）

### Rule: soft-completion-discrimination — 软完成判别与终止

场景: 软完成后终止驱动不耗尽剩余轮次（critical）
  标签: critical
  测试:
    过滤: test_soft_completion_stops_turn_driving
    层级: 单元
  假设 max_turns=3 且 tool-only child 在第 1 轮产出工具结果后安静收工
  当 委派运行
  那么 provider 恰被请求 2 次（1 工具轮 + 1 收工相）且父可见产物为聚合工具结果

场景: 零产物空响应仍为失败
  测试:
    过滤: test_zero_product_empty_response_fails_delegation
    层级: 单元
  假设 child 首个 phase 即返回无文本无工具调用的空响应
  当 委派运行
  那么 返回 SubagentError::Failed 且事件流含错误事件

场景: 聚合产物不含失败占位
  测试:
    过滤: test_aggregation_excludes_failure_placeholder
    层级: 单元
  假设 child 经历一次失败态（历史含 "[assistant error:" 占位）后以工具结果收工
  当 软完成聚合
  那么 父可见产物不含该占位文本

### Rule: spec-text-consistency — 合约文本与实现一致

场景: spec 099 决策列表无耗尽残留（结构守卫）
  测试:
    过滤: test_spec_099_exhaustion_residue_removed
    层级: 单元
  当 对 spec 099 源做结构检查
  那么 已定决策段不存在 ToolIterationsExhausted 注入断言

## 排除范围

- 工具迭代轮次语义（143 禁令延续）
- RESULT_TOKEN_CAP 数据预算（097 面）
- TUI 出口与输入源生命周期（146 承载；core 四出口臂语义不动）
