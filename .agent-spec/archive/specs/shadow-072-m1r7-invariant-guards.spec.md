spec: task
name: "shadow-072-m1r7-invariant-guards"
inherits: project
tags: [m1, review-fix, invariants, done]
depends: [shadow-002-core-loop, shadow-003-session-persistence, shadow-007-permission-model, shadow-009-cli-modes, shadow-020-cache-diagnostics]
estimate: 1d
---
## 意图

M1 第七轮评审揭示：反复出现的缺陷不是孤立实例，而是**类**——零生产调用者机制（R7 #4/#5，compaction/fork/
InterruptBehavior 接线断层）、resume 重建 well-formedness 缺失（R7 #2 悬挂 ToolCall 永久报废）、CLI 提示持久化
不对称（R7 #3 交互缺 UserPrompt）、ToolDefinition 字段虚设（R7 #5 Block 零消费）。此前这些类只是 CLAUDE.md 里的
散文不变量 + 各修复合约内的点断言，没有任何**独立于单一合约**的 CI 常驻机制守住它们——于是同类缺陷在不同面
反复出现（M4 接线断层 → R7 又见 compaction/fork 零触发；R6 `$()` → R7 `<()`）。本合约把四类可复用的类级守卫
提升为**工作区不变量守卫**（随 `cargo test --workspace` 常驻），任何新代码违反即 CI 失败，不依赖任何一份
修复合约是否被实现。修复合约 064-067 提供行为修复与具体场景，本合约提供跨合约、跨时间的类级封口。

## 已定决策

- 新增工作区守卫测试集，随 `cargo test --workspace` 常驻；守卫以独立测试函数存在，失败即报告具体违反面
- guard-zero-production-caller：扫描 M1 各 crate 生产源码的 `pub fn` / `pub async fn`（排除 trait 方法、
  测试段、derive），零非测试调用者即失败；白名单=刻意导出的库公开 API（如 shadow-sdk 的公开面），白名单项
  必须显式列出并注明理由
- guard-resume-wellformedness：对任意事件形状重建，断言 tool 配对不变量——任何携带非空 tool_calls 的
  assistant 消息，其后紧邻 tool 消息段覆盖其全部 call_id（复用 064 的断言辅助为共享 helper）
- guard-cli-prompt-symmetry：扫描 CLI 注入点，断言每个生产 `agent.inject` 要么同路径持有 user_prompt_event
  持久化、要么所在模式显式声明无会话存储（复用 065 的对称性语义；run/interactive 必须持久化，rpc 显式豁免）
- guard-definition-fields-consumed：断言 ToolDefinition 全部字段（name / description / input_schema /
  is_concurrency_safe / interrupt_behavior / external_output）在执行路径各被读取（复用 067 的语义）
- 守卫白名单 必须显式并注明理由；不得放宽守卫规避失败（放宽即视为违反不变量）

## 边界

### 允许修改
- crates/shadow-core/tests/、crates/shadow-cli/tests/、crates/shadow-rollout/tests/、crates/shadow-execpolicy/tests/
  （守卫测试文件；具体落点按实现调整）
- 必要的共享守卫辅助（如断言/扫描 helper）可放 tests 公共模块

### 禁止做
- 不放行/放宽任何守卫来规避失败（allowlist 必须显式 + 注明理由，否则视为违反）
- 不把守卫逻辑写入 lib 生产代码路径（守卫是测试层；生产路径只承载 064-067 的行为修复）
- 不因守卫触发而修改生产代码的公共 API 可见性来「让扫描通过」（隐藏入口 = 回避问题，不是修复）
- 不把守卫测试标记 skip / ignore（skip≠pass，违反即必须修复）

## 完成条件

### Rule: guard-zero-production-caller — 零生产调用者守卫

场景: 守卫测试集随工作区测试常驻
  测试:
    过滤: guard_suite_runs_with_workspace_tests
    层级: 集成
  当 运行 `cargo test --workspace`
  那么 守卫测试集被执行（非 skip 非 ignore），任何守卫失败即报告具体违反面

场景: 已知死机制被守卫抓住（critical）
  标签: critical
  测试:
    过滤: guard_detects_known_dead_mechanism
    层级: 集成
  假设 守卫扫描一个仅测试调用、零生产调用者的 pub 入口（构造临时死函数或回放 R7 前的 compaction/fork 形态）
  当 运行 guard-zero-production-caller
  那么 该入口被标记为违反（守卫有效，能抓回 R7 #4/#5 类接线断层）

场景: 白名单 API 显式豁免
  测试:
    过滤: guard_zero_production_caller_allowlist_explicit
    层级: 集成
  当 运行 guard-zero-production-caller 并检查白名单
  那么 白名单项均有显式理由（刻意导出的库公开 API），无白名单项是「因守卫失败临时放行」

### Rule: guard-resume-wellformedness — resume 重建配对不变量守卫

场景: 任意事件形状重建满足配对不变量（critical）
  标签: critical
  测试:
    过滤: guard_resume_reconstruction_always_wellformed
    层级: 集成
  当 对一组事件形状（全解析/悬挂于流末/批量中途悬挂/有正文悬挂/空）逐条重建消息
  那么 每条输出满足 tool 配对不变量（任何非空 tool_calls 的 assistant 消息，其后 tool 消息段覆盖全部 call_id）

场景: 悬挂形状被断言拦截
  测试:
    过滤: guard_resume_reconstruction_rejects_dangling
    层级: 集成
  当 向共享重建辅助喂入含悬挂 ToolCall 的形状
  那么 断言/校验拦截或净化的悬挂调用不进入任何 assistant 消息（不变量强制，非仅测试期望）

### Rule: guard-cli-prompt-symmetry — CLI 提示持久化对称性守卫

场景: 持有会话存储的注入模式均对称持久化（critical）
  标签: critical
  测试:
    过滤: guard_cli_prompt_persistence_symmetric
    层级: 集成
  当 扫描 CLI 生产源码的 agent.inject 调用点
  那么 每个生产注入点要么同路径持 user_prompt_event 持久化、要么所在模式显式声明无会话存储
  （run/interactive 对称，rpc 显式豁免并注明理由）

场景: 新增注入模式未配持久化即失败
  测试:
    过滤: guard_cli_prompt_symmetry_rejects_unpaired_inject
    层级: 集成
  假设 临时在 CLI 源码加一个无配对持久化的 agent.inject 调用点（或回放 R7 前 interactive 形态）
  当 运行 guard-cli-prompt-symmetry
  那么 该注入点被标记为违反（新增模式必须配持久化，否则守卫失败）

### Rule: guard-definition-fields-consumed — ToolDefinition 字段消费守卫

场景: 全部字段被执行路径读取（critical）
  标签: critical
  测试:
    过滤: guard_tool_definition_fields_all_consumed
    层级: 集成
  当 扫描编排器执行路径对 ToolDefinition 各字段的读取点
  那么 每个字段至少有一个执行路径读取点（name / description / input_schema / is_concurrency_safe /
  interrupt_behavior / external_output 全消费）

场景: 新增字段未消费即失败
  测试:
    过滤: guard_tool_definition_field_consumption_rejects_unread
    层级: 集成
  假设 临时在 ToolDefinition 加一个无读取点的字段（或回放 R7 前 interrupt_behavior 形态）
  当 运行 guard-definition-fields-consumed
  那么 该字段被标记为未消费（新增字段必须接线，否则守卫失败）

### Rule: guard-single-source-allowlist — 守卫白名单单源

场景: 白名单变更须显式理由（守卫自守）
  测试:
    过滤: guard_allowlist_changes_require_explicit_reason
    层级: 集成
  当 检查守卫白名单 定义，每项必须显式并注明理由
  那么 无理由的白名单项即违反（守卫自身不被静默放宽）

## 排除范围

- 各修复合约（064-067）的行为修复与具体场景（本合约只持有跨合约的类级守卫，不重复行为用例）
- 效率类守卫（有界内存等）已由 068 覆盖，不进本合约
- 守护扫描的性能与误报调优（白名单按实际库 API 面演进，属实现细节）
- provider / sandbox / server 等非 M1 面的可达性扫描（后续里程碑按需扩展守卫覆盖面）
