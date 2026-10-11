---
kind: requirement
id: REQ-SHADOW-039-CORE
title: "report_findings 上报工具与载荷校验面"
liveness: auto
status: accepted
tags: [functional, tools]
---

## Problem

REQ-SHADOW-039 按 capability 归属拆分的 core 面：`report_findings` 作为内建工具进入固定
注册序尾（追加序，既有前缀字节稳定），main-agent-only（子代理无宿主 UI 可渲染）、并发
安全、非外部输出；载荷强校验（必填非空、1-indexed 行锚、紧凑标签与类别长度界、未知字段
与非枚举值拒绝）；结果正文只承载计数行——结构化载荷经 tool_call arguments 到达消费者，
不回灌模型上下文；findings 数量无默认上限（宿主不设默认帽，上限由技能层旗标决定）。
父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-039-CORE] 内建注册表 MUST 在追加序尾注册 `report_findings`，其定义 MUST 为
main-agent-only 且并发安全且非外部输出；每个内建工具（含 `report_findings`）MUST 有单行
search hint 且名字集与注册序被穷举钉死。载荷校验 MUST 拒绝未知字段、非枚举的
level/verdict/outcome、空 file/summary/failure_scenario、0 值 line、超 60 字符的
short_summary 与超 40 字符的 category；MUST 接受全部合法载荷。结果正文 MUST 为且仅为
计数行（"N findings reported." / "No findings reported."）；findings 数量 MUST NOT 有
宿主侧默认上限（输出：计数行如实反映载荷条数）。

## Scenarios

Scenario: 计数行两态
  测试:
    过滤: test_count_line_faces
    层级: 单元
  假设 一次空 findings 报告与一次两条 findings 的报告
  当 工具执行
  Then 结果正文分别为 `No findings reported.` 与 `2 findings reported.`（输出计数行如实反映载荷条数）

Scenario: 未知字段与坏枚举拒绝
  测试:
    过滤: test_schema_rejects_unknown_fields_and_bad_enums
    层级: 单元
  假设 载荷携带未声明字段或 verdict 为 REFUTED 的 finding
  当 工具执行
  Then 返回 InvalidArguments 且不产出结果（输出：拒绝面带工具名）

Scenario: 有界字段运行时强校验
  测试:
    过滤: test_bounded_fields_enforced_at_runtime
    层级: 单元
  假设 某 finding 的 short_summary 超 60 字符
  当 工具执行
  Then 返回 InvalidArguments 且错误信息点名该字段（输出：字段名可定位）

Scenario: 头行标签两态
  测试:
    过滤: test_head_label_faces
    层级: 单元
  假设 带 level 与不带 level 的两个载荷
  当 取头行标签
  Then 分别为 `{level} · N findings` 与 `review · N findings`（输出：level 回显或退化词）

Scenario: 编排属性声明
  测试:
    过滤: test_definition_orchestration_attributes
    层级: 单元
  假设 report_findings 的工具定义
  当 检查编排属性
  Then 并发安全与 main-agent-only 为真，外部输出/操作员驻停/自 bounded 为假

Scenario: 注册序尾穷举钉死
  测试:
    过滤: test_builtin_tools_registered_in_order
    层级: 单元
  假设 内建注册表
  当 取名字序
  Then 十六名精确匹配且 `report_findings` 居追加序尾（输出：名字集与序完全一致）

Scenario: search hint 穷举守卫
  测试:
    过滤: test_all_builtin_tools_have_single_line_search_hint
    层级: 单元
  假设 内建注册表与手写 hint 表
  当 对账
  Then 名字集与序一致且每条 hint 非空单行

## Dependencies

- REQ-SHADOW-039

## Source Trace

- 父需求 REQ-SHADOW-039 分层拆分（2026-10-11，036/038 先例）
- crates/shadow-core/src/tooling/report_findings.rs（工具与载荷单源）
- crates/shadow-core/src/tooling/mod.rs:56-62（追加注册）、:5928（注册序钉）
- crates/shadow-core/src/tooling/search_hint.rs:213（hint 穷举守卫）
- specs/capabilities/shadow-core.spec.md: report-findings-tool
