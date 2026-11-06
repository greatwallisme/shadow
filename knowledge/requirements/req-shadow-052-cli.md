---
kind: requirement
id: REQ-SHADOW-052-CLI
title: "项目锁 CLI 面：四个可写入口的声明与释放"
liveness: auto
status: accepted
tags: [cli, concurrency, safety]
---

## Problem

REQ-SHADOW-052 的 CLI 面：锁目录的写入、存活探测、stale 回收，以及 interactive / run / rpc / serve
四个入口的接线。父需求保留条款与溯源，本需求承载 CLI 面验收场景。

## Requirements

[REQ-SHADOW-052-CLI] 可写模式的会话进程（`permissions.mode` 不是 `never`）MUST 在启动时向
`<project>/.shadow/project.lock/` 写入自己的条目（JSON：pid、进程起点、surface、mode、started_at、cwd）；
只读模式（`never`）MUST NOT 写锁。

[REQ-SHADOW-052-CLI] 启动时 MUST 扫描锁目录里其他**存活**条目；存在时 MUST 在操作者界面提醒
（TUI 时间线、run/rpc/serve 的 stderr），且 MUST NOT 阻断启动。冲突提醒 MUST NOT 进入协议面：
`run --json` 的 stdout 与 `rpc` 的 stdout 只承载协议数据。

[REQ-SHADOW-052-CLI] 正常退出与 panic unwind MUST 删除自己的条目（Drop 守卫）；SIGKILL 等无法执行
用户态代码的终止 MUST 由下一次启动的 stale 清理兜底：pid 已不存在、或 pid 存活但进程起点不匹配
（PID 复用）的条目 MUST 被删除。

[REQ-SHADOW-052-CLI] 锁写不进去时（`.shadow` 是文件、权限不足）MUST 降级为一条原因明确的提醒并
继续会话，MUST NOT 因此拒绝启动——锁是提醒机制，不是准入机制。

[REQ-SHADOW-052-CLI] 条目的读写 MUST 幂等：同一进程重复 acquire 不产生第二条；一个进程退出 MUST
只删除自己的条目，不影响其他进程的条目。

## Scenarios

Scenario: 第二个进程看到提醒但仍能启动
  Given 一个 TUI 进程已在项目里持有锁
  When 同一项目再启动一个 serve
  Then 两个条目都在目录里；serve 的启动面出现提醒；serve 照常服务

Scenario: 崩溃留下的 stale 条目被下一次启动回收
  Given 锁目录里有一个 pid 已不存在的条目
  When 新进程启动
  Then 旧条目被删除，新条目写入，界面无提醒

Scenario: 退出释放自己的条目
  Given 两个进程都持有条目
  When 其中一个退出
  Then 只剩另一个的条目，第二个进程不受影响

Scenario: 只读模式与锁不可写都不阻断
  Given 一个 `permissions.mode = never` 的项目；一个 `.shadow` 是文件的项目
  When 分别启动会话进程
  Then 前者不写任何条目；后者照常运行并收到一条锁不可用的提醒

## Dependencies

- REQ-SHADOW-052

## Source Trace

- specs/generated/shadow-cli.spec.md：Rule `cli-project-lock` / `cli-project-lock-headless` / `cli-project-lock-wiring`
- crates/shadow-cli/src/project_lock.rs

## Open Questions

None.
