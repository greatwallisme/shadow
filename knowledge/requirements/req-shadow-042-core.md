---
kind: requirement
id: REQ-SHADOW-042-CORE
title: "Bash 工具身份 env 与会话收割 source 面"
liveness: auto
status: accepted
tags: [functional, core]
---

## Problem

REQ-SHADOW-042 拆分的 core 面：Bash 工具子进程（tooling/mod.rs:3273）不注入任何身份
标识，收割链无消费侧。父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-042-CORE] Bash 工具子进程 MUST 导出 `SHADOW_SESSION_ID`、`SHADOW_EFFORT`
（有值时）、`SHADOW_SUBAGENT`（子代理面 Bash 置 1），键语义与 hook 面逐字一致；
`[hooks] session_env` 开启时每次 Bash 执行 MUST 先按文件名排序 source
`~/.shadow/session-env/<session_id>/` 下全部 `.sh` 文件（目录或文件缺失 MUST 静默跳过
不报错），关闭时 MUST 零 source；身份 env 导出 MUST 不改变既有命令执行语义（退出码/
输出管道零扰动）。

## Scenarios

Scenario: Bash 面身份三键
  测试:
    过滤: test_bash_env_session_identity_exported
    层级: 单元
  假设 会话上下文有 id 与 effort
  当 Bash 工具执行 `env` 探针命令
  Then stdout 含 SHADOW_SESSION_ID 与 SHADOW_EFFORT 值

Scenario: 收割链 source 生效
  测试:
    过滤: test_bash_sources_session_env_files
    层级: 单元
  假设 session_env 开启且会话 env 目录放有一个导出 `PROBE_VAR=ok` 的 .sh
  当 Bash 执行 `echo $PROBE_VAR`
  Then stdout 为 ok

Scenario: 收割目录缺失静默
  测试:
    过滤: test_bash_sources_missing_session_env_dir_silently
    层级: 单元
  假设 session_env 开启但会话 env 目录不存在
  当 Bash 执行普通命令
  Then 命令正常执行且无告警

Scenario: 关闭零 source
  测试:
    过滤: test_bash_zero_source_when_session_env_off
    层级: 单元
  假设 session_env 关闭且目录放有 `PROBE_VAR=off` 的 .sh
  当 Bash 执行 `echo ${PROBE_VAR:-unset}`
  Then stdout 为 unset（文件未被 source）

Scenario: 退出码语义零扰动
  测试:
    过滤: test_bash_identity_env_keeps_exit_semantics
    层级: 单元
  假设 Bash 执行 `exit 3`
  当 收割链开启
  Then 工具返回退出码 3 语义与未开启一致

## Dependencies

- REQ-SHADOW-042
- REQ-SHADOW-042-CONFIG

## Source Trace

- CC 锚点：settings/3144.js:24-112 createShellEnvironment + core/2350.js:83 收割
- 2026-10-13 用户定夺：hook+Bash 双面

## Open Questions

None.
