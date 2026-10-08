spec: task
name: "子代理记录面全量与注入面有界解耦（arguments null 可追溯性修复）"
inherits: project
tags: [subagent, budget, traceability, observability, done]
depends: [shadow-208-subagent-budget-harvest-result-fix, shadow-213-tui-subagent-live-view]
estimate: 0.5d
---

## 意图

实机取证（会话 01a0bd3b 子代理 01a0bd3f，73 条 tool_call 中 70 条 arguments 为 null）：审计型
子代理首轮三个 read 的大结果打穿 208 载荷钱包（900 token）后，发射锚逐事件计费把其后全部
ToolCall `arguments` 清洗为 null、ToolResult 文本清空——镜像、收割、211 子日志三个记录面
同源受损，213 实时视图显示 bash null，运行可追溯性归零。参数从不进入注入报告（报告只由文本面
派生），把它计入载荷钱包对注入体积零保护、纯粹摧毁记录面。本合约把单点计费从发射锚迁至
run_child 的注入克隆：注入报告维持 208 上限，记录面收全量事件——参数与结果文本完整可追溯。

## 已定决策

- D1 计费点搬迁（场景 `预算在文本投影单点计费`/`发射锚计费面结构性移除`）：`emit_event` 的
  `charge_tail_budgets` 调用删除，`with_tail_budgets` 挂载与 `tail_budgets` 字段删除；
  `TailBudgets` 改由 `run_child` 持有，每轮对 `turn_events` 克隆执行一次 cap，
  `capped_final_text` 从 capped 克隆派生。扣费仍每字节恰一次（结构性测试钉定 cap 调用面恰一处）
- D2 记录面全量（场景 `记录面参数全量`/`记录面结果文本全量`）：镜像（213 relay 轮询源）、
  轮尾收割、211 分流子日志收到未经预算裁剪的原始事件——载荷耗尽后 `arguments`
  逐字节保留（不再为预算置 null），ToolResult Inline 文本全量保留（不再为预算清空）
- D3 注入面有界（场景 `注入报告有界且带标记`）：报告=文本面经投影派生，
  `SUBAGENT_TEXT_TOKEN_CAP` 与 `RESULT_TOKEN_CAP` 与 `WRAPPER_RESERVE_TOKENS` 常量不动
  （105 冻结保持）；截断标记落首个截断轮的报告投影尾部（二次修订落点，与 `capped_final_text`
  逐字节同源）。原「只落注入克隆最后一个文本事件」随二次修订的零拷贝投影废止——落点逐字节等价
- D4 机制原样（场景 `预算内双面一致回归`，二次修订收窄）：`fit_tokens` 加权、
  per-delegation 共享钱包、`take()` 擦除原语不变；原「三 pass 计费序不变」由二次修订
  废止——payload/reasoning 两趟在记录面全量解耦后零消费者，随注入克隆一并退役，文本趟+独立回落保留
- D7 零拷贝文本投影（215 二次修订条，场景 `预算在文本投影单点计费`）：评审确认注入克隆
  逐轮三趟计费中 payload/reasoning 两趟零消费者、纯 tool 委派整轮 clone 为死功——
  `TailBudgets` 瘦身为文本钱包+标记旗标，run_child 以 `take_report_text`/`take_view`/
  `place_truncation_marker` 逐轮零拷贝计费，报告字节与原克隆派生逐字节一致；
  `ERROR_MESSAGE_FLOOR_TOKENS`/`SUBAGENT_REASONING_TOKEN_CAP`/`take_with_floor` 退役，
  其保护对象由记录面全量承接。可观测面=场景 `预算在文本投影单点计费`、`注入报告有界且带标记`
- D5 回落原样（场景 `纯 tool 轮回落回归`）：纯 tool 轮独立预算回落（097/113）不动，
  回落产物仍在载荷上限内
- D6 父循环零行为（场景 `发射锚计费面结构性移除`）：父循环本就无预算（None 分支从不 spend），
  移除挂载后父循环事件面无任何裁剪
- D7 重试边界（216 修订，2026-09-21）：报告的文本源=保留流片段——废弃的停滞尝试
  片段不入投影、不计费；零拷贝文本投影与单点计费不变量原样（判定单源在 protocol，
  场景见 216）
  <!-- lint-ack: decision-coverage — 指向 216 的 子代理报告排除废弃片段 场景，本约场景不重复绑定跨约测试 -->

## 边界

### Allowed Changes

- crates/shadow-core/src/agent/events.rs
- crates/shadow-core/src/agent/mod.rs
- crates/shadow-core/src/subagent/mod.rs
- crates/shadow-core/src/subagent/tests.rs
- specs/shadow-208-subagent-budget-harvest-result-fix.spec.md
- specs/shadow-209-subagent-review-fixes.spec.md
- specs/shadow-215-subagent-record-full-injection-bounded.spec.md

### Forbidden

- 不改 shadow-protocol 事件词汇与 wire schema（Event 与 EventKind 形状不变）
- 不改三个预算常量与 `TailBudgets` 文本趟计费算法（二次修订废止三 pass 冻结：payload/reasoning 面退役）
- 不改 211 分流写入器（shadow-rollout subagent_log）与 213 视图消费器
- 不改父会话 `persists_mid_turn` 排除（父会话文件继续不落子代理载荷流）
- 不引入新依赖

## 完成条件

场景: 记录面参数全量
  测试:
    过滤: test_payload_exhaustion_keeps_arguments_full
    层级: 单元
  假设 子代理首轮产出超载荷预算的大结果、其后轮请求 bash 工具调用
  当 载荷钱包耗尽后的轮次产出事件
  那么 记录面事件流中其后每条 ToolCall `arguments` 与发射逐字节一致且不为 null

场景: 记录面结果文本全量
  测试:
    过滤: test_payload_exhaustion_keeps_arguments_full
    层级: 单元
  假设 同一超载荷预算运行
  当 载荷钱包耗尽后产出 ToolResult
  那么 记录面事件流中 Inline 文本全量保留且不为空串

场景: 注入报告有界且带标记
  测试:
    过滤: test_truncation_marker_report_sourced_records_full
    层级: 单元
  假设 文本超出 SUBAGENT_TEXT_TOKEN_CAP
  当 文本投影计费与标记追加执行
  那么 注入报告以截断标记结尾且 `capped_final_text` 与标记逐字节同源且记录面保存全量文本

场景: 预算内双面一致回归
  测试:
    过滤: test_final_text_derived_from_capped_events_not_double_charged
    层级: 单元
  假设 子代理文本在文本预算内
  当 文本投影计费执行
  那么 记录面文本与注入报告逐字节一致且无截断标记

场景: 预算在文本投影单点计费
  测试:
    过滤: test_tail_budget_charge_is_single_sited
    层级: 单元
  假设 run_child 持有共享 TailBudgets（二次修订：零拷贝文本投影）
  当 扫描生产代码的计费调用面
  那么 投影计费点恰一处、零拷贝擦除原语定义恰一处且 `charge_tail_budgets` 不复存在

场景: 发射锚计费面结构性移除
  测试:
    过滤: test_tail_budget_charge_is_single_sited
    层级: 单元
  假设 `emit_event` 发射锚生产源码
  当 扫描发射锚路径
  那么 `with_tail_budgets` 与 `tail_budgets` 字段在生产源码零匹配且父循环无裁剪分支

场景: 工具载荷回落面上限不放大
  测试:
    过滤: test_payload_budget_still_caps_1000
    层级: 单元
  假设 无文本事件、仅大 ToolResult::Inline 载荷
  当 回落聚合执行
  那么 记录面保存全量载荷文本且回落产物仍在 RESULT_TOKEN_CAP 预算内

场景: 纯 tool 轮回落回归
  测试:
    过滤: test_tool_only_turn_final_survives_independent_budget
    层级: 单元
  假设 子代理仅产出工具载荷无文本
  当 聚合回落执行
  那么 最终文本来自独立预算聚合（原语义原样）

<!-- lint-ack: error-path — 修复合约场景面即预算耗尽/超限异常路径与结构性守卫，无新增运行时错误分支面 -->
<!-- lint-ack: verification-metadata-suggestion — 结构性场景以源码扫描为命中面（include_str 零匹配断言），非外部 I/O 行为 -->
<!-- lint-ack: bdd-rule-grouping — 修复合约平铺场景与 105/187/206/208 既有修复合约结构一致，无 Rule 提升面 -->
