---
kind: requirement
id: REQ-SHADOW-042-HOOKS
title: "hook 子进程身份 env 与收割链导出面"
liveness: auto
status: accepted
tags: [functional, hooks]
---

## Problem

REQ-SHADOW-042 拆分的 hooks 面：hook 子进程 env 只有 9 个事件载荷镜像（SHADOW_EVENT 等，
runner.rs:1253-1289），无会话身份；无「设置后续 Bash 环境」通道。父需求保留条款与溯源；
满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-042-HOOKS] hook 子进程 MUST 导出 `SHADOW_SESSION_ID`（会话 id，恒定）、
`SHADOW_EFFORT`（effort 有值时）、`SHADOW_SUBAGENT`（子代理面 spawn 的 hook 置 1，主
会话不导出该键）；`[hooks] session_env` 开启时，SessionStart/Setup/CwdChanged/
FileChanged 事件的 hook 子进程 MUST 额外导出 `SHADOW_ENV_FILE`，指向
`~/.shadow/session-env/<session_id>/<event>-hook-<n>.sh`（目录不存在则创建）；该键关闭
时 MUST 零导出；既有 9 个事件载荷镜像 MUST 零扰动。

## Scenarios

Scenario: 会话 id 恒导出
  测试:
    过滤: test_hook_env_session_id_exported
    层级: 单元
  假设 runner 会话上下文有 session id
  当 任一 hook 子进程 spawn
  Then env 含 SHADOW_SESSION_ID 且值即会话 id

Scenario: effort 有值导出无值缺键
  测试:
    过滤: test_hook_env_effort_conditional
    层级: 单元
  假设 两个会话上下文分别有/无 effort
  当 各 spawn 一个 hook
  Then 有值面 env 含 SHADOW_EFFORT，无值面 env 无该键

Scenario: 子代理标记面
  测试:
    过滤: test_hook_env_subagent_marker
    层级: 单元
  假设 子代理面 spawn 的 hook 与主会话 spawn 的 hook 各一
  当 比对 env
  Then 前者 SHADOW_SUBAGENT=1，后者无该键

Scenario: 收割链文件 opt-in 导出
  测试:
    过滤: test_hook_env_file_exported_when_session_env_enabled
    层级: 单元
  假设 session_env 开启且 SessionStart 事件
  当 hook spawn
  Then env 含 SHADOW_ENV_FILE 且指向会话 env 目录下事件命名文件

Scenario: 收割链默认关零导出
  测试:
    过滤: test_hook_env_file_absent_by_default
    层级: 单元
  假设 session_env 未配置（默认 false）
  当 hook spawn
  Then env 无 SHADOW_ENV_FILE 键

Scenario: 既有载荷镜像零扰动
  测试:
    过滤: test_hook_env_payload_mirrors_untouched
    层级: 单元
  假设 CwdChanged 事件携带 old/new cwd
  当 hook spawn
  Then SHADOW_EVENT/SHADOW_OLD_CWD/SHADOW_NEW_CWD 镜像值与既有契约逐字一致

## Dependencies

- REQ-SHADOW-042
- REQ-SHADOW-042-CONFIG

## Source Trace

- CC 锚点：tools/2362.js:22-31 generateContextHeaders + tools/4508.js:636-652
- 2026-10-13 用户定夺：hook+Bash 双面；SHADOW_ 前缀
- 2026-10-13 实现期修订：事件集删 Setup（23 事件表无该变体，实锚 event.rs）

## Open Questions

None.
