---
kind: requirement
id: REQ-SHADOW-057-WAIT
title: "测试等待是有界轮询条件而不是固定时长"
liveness: auto
status: accepted
tags: [testing, harness]
---

## Problem

测试里等待一个异步事实，最顺手的写法是「睡一会儿再读一次」：

```rust
std::thread::sleep(Duration::from_millis(500));
assert!(reader.snapshot().contains("hello"));
```

这句话猜的是事件用多久，而不是断言事实。猜测被超过时——机器负载、冷启动、共享 CI——
读到的是尚未发生的事实，断言就红，而被测代码完全正确。这类失败最坏的地方在于**它看起来
像产品缺陷**：测试名与被断言的行为都对，只有时序假设错了，于是每次都要重新做一遍取证，
得出「单跑绿、全量红」的结论，再判断是不是真 bug。

2026-11-12 全量跑红两条正是这个形状：

- `test_harness_rewake_body_never_enters_prompt_history` 在 UP 键之后等 500ms 再断言回显。
- `test_mid_turn_delegation_completion_injected_at_tool_boundary` 用固定请求数
  （`DELEGATION_BOUNDARY_CAP = 20`）界定子代理完成边界；负载下子代理需要更多边界。

否定面（「这不该发生」）更隐蔽：`sleep(n); assert!(!x)` 只证明它**还没**发生，窗口一旦
短于事件若存在时的落地时间，这条断言就恒真——它不测任何东西。

同一个等待语义在这六个 crate 里各自重造了一份（`wait_for` / `wait_until` /
`eventually` / `wait_idle_arrival`），形状一致而语义各异，正是单源纪律要消灭的重复。

## Requirements

[REQ-SHADOW-057-WAIT] 等待 MUST 由条件的成立与否决定结果，时长 MUST 只决定放弃的时刻。
有界轮询返回该条件判定时的那次观测，好让调用方断言它真正看到的东西。

[REQ-SHADOW-057-WAIT] 否定断言 MUST 持满一个窗口，窗口长度 MUST 取该事件若存在时能落地的
时间；条件一旦成立 MUST 立刻失败，MUST NOT 等到窗口耗尽。

[REQ-SHADOW-057-WAIT] 等待原语 MUST 单源在 `shadow-testkit`。判据不是「新代码不再自造」，
而是既有副本全部迁入——六个 crate 的同名助手是本条要消灭的重复。

[REQ-SHADOW-057-WAIT] 预算耗尽时的失败信息 MUST 点名该等待；MUST NOT 只报「deadline
passed」——那让排错从「读最后一次观测」退化成「重新复现一次」。

[REQ-SHADOW-057-WAIT] 等待预算 MUST NOT 因负载敏感而放宽到失去意义：放宽预算与采用轮询
是两件事，前者把缺陷藏起来，后者把缺陷的判据从时长换成条件。MUST NOT 用放宽超时来让红变绿。

## Dependencies

- REQ-SHADOW-057（父需求：测试夹具资源回收的分组节点）
- REQ-SHADOW-057-PROCESS（同一批的进程侧清理）

## Source Trace

- 2026-11-12 用户追问：「你说 pty 测试时负载敏感型任务，那你的测试代码为什么没有针对这个
  情况进行设计，非得每次测试都要把坑踩一遍吗」
- 实测：`crates/shadow-cli/tests/pty_e2e.rs` 68 处 sleep，其中 31 处不在带 deadline 的
  循环内；`shadow-mcp` 19、`shadow-server` 14、`shadow-webui` 5、`shadow-sandbox` 5
- 既有先例（各自为政）：`pty_e2e.rs` 的 `wait_for` / `wait_idle_arrival`、
  `serve.rs` 的 `wait_until_idle` / `wait_for_steer` / `wait_for_frame`、`lsp` 三份
  `wait_for`、`webui_e2e/mod.rs` 的 `wait_for`、`hooks` 的 `wait_for_notice`、
  `sdk` 的 `wait_for_question_notification`
