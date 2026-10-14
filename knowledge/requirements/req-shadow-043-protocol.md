---
kind: requirement
id: REQ-SHADOW-043-PROTOCOL
title: "${SHADOW_ARGUMENTS} 模板变量渲染面（template_render 第五变量）"
liveness: auto
status: accepted
tags: [functional, protocol, template]
---

## Problem

REQ-SHADOW-043 按 capability 归属拆分的协议面：自定义命令的参数注入需要第五个模板
变量。现 template_render 单源渲染四个 `SHADOW_` 变量（REQ-SHADOW-042 面），候选
表定长。变量拼写沿用本仓 `${SHADOW_*}` 家族形态（CC 的 `$ARGUMENTS` 记档为同位映
射）；位置形（`$1`…）v1 不做，留后续 REQ。skills / agents 消费面传 `None` 零行为
变化；未提供参数时正文保留原文（「未定义形参保留原文」既有先例）。

## Requirements

[REQ-SHADOW-043-PROTOCOL] 渲染单源 MUST 支持 `${SHADOW_ARGUMENTS}` 变量：变量槽有
值时 MUST 以提交行参数原文整串替换；变量槽无值时 MUST 保留原文不替换；渲染 MUST
保持单趟语义（替换值内含其它变量形态 MUST NOT 被二次扫描）；变量结构体新增槽位
MUST NOT 改变既有四变量消费面的任何输出字节。

## Scenarios

Scenario: 有值整串替换
  测试:
    过滤: test_template_renders_shadow_arguments
    层级: 单元
  假设 正文含 `${SHADOW_ARGUMENTS}` 且变量槽带参数串
  当 渲染
  Then 该占位被参数串整串替换（输出：渲染后文本）

Scenario: 无值保留原文
  测试:
    过滤: test_template_arguments_absent_preserves_literal
    层级: 单元
  假设 正文含 `${SHADOW_ARGUMENTS}` 且变量槽为空
  当 渲染
  Then 占位保留原文（输出：渲染后文本）

Scenario: 单趟不复合
  测试:
    过滤: test_template_arguments_single_pass
    层级: 单元
  假设 参数串自身含另一变量形态
  当 渲染
  Then 替换值不再被二次扫描（输出：渲染后文本）

Scenario: 既有四变量消费面零扰动
  测试:
    过滤: test_template_four_variables_unchanged_by_arguments_slot
    层级: 单元
  假设 既有四变量渲染调用不传参数槽
  当 渲染
  Then 输出与既有行为逐字节一致（输出：四变量渲染回归面）

## Dependencies

- REQ-SHADOW-043

## Source Trace

- REQ-SHADOW-042 四变量先例（template_render 单源，候选表单趟渲染）
- 2026-10-14 用户定夺：增 `${SHADOW_ARGUMENTS}` 注入（CC `$ARGUMENTS` 同位映射）

## Open Questions

None.
