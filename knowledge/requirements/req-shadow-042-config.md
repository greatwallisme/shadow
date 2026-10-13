---
kind: requirement
id: REQ-SHADOW-042-CONFIG
title: "session_env 配置键面"
liveness: auto
status: accepted
tags: [functional, config]
---

## Problem

REQ-SHADOW-042 拆分的 config 面：收割链属注入面（hook 可影响全部后续 Bash），评估档
定夺显式 opt-in + 默认关。父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-042-CONFIG] `shadow.toml` `[hooks]` 表 MUST 新增 `session_env` 键（布尔，
默认 false）；该键 MUST 进入既有安全键白名单登记；键关闭（或缺省）时 hooks 面与 core
面 MUST 呈现零行为（REQ-SHADOW-042-HOOKS/CORE 的关闭臂场景裁定）；键开启时两面的
SHADOW_ENV_FILE 导出与 source 收割 MUST 生效。

## Scenarios

Scenario: 默认关闭
  测试:
    过滤: test_config_hooks_session_env_absent_default_off
    层级: 单元
  假设 shadow.toml 无 session_env 键
  当 配置解析
  Then 解析值为 false 且 hooks/core 零行为

Scenario: 开启生效
  测试:
    过滤: test_config_hooks_session_env_optin
    层级: 单元
  假设 shadow.toml `[hooks] session_env = true`
  当 配置解析并接线
  Then 值为 true 且两面开启

Scenario: 白名单登记
  测试:
    过滤: test_config_hooks_session_env_whitelisted
    层级: 单元
  假设 安全键白名单守卫跑扫描
  当 扫描含 session_env 键
  Then 无告警（键已登记）

## Dependencies

- REQ-SHADOW-042

## Source Trace

- 2026-10-13 评估档 M1：缩面+显式 opt-in（CC 恒开，shadow 收紧）
- 既有先例：shadow.toml 安全键白名单机制

## Open Questions

None.
