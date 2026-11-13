---
kind: requirement
id: REQ-SHADOW-057-PROCESS
title: "测试子进程的父死信号与陈旧进程清理"
liveness: auto
status: accepted
tags: [testing, harness]
---

## Problem

浏览器夹具与 `shadow serve` 夹具起的是真实进程，其中 Chromium 还会派生 zygote 与 helper。
现有实现用进程组整体 kill 覆盖了「怎么杀」，但没覆盖「父进程被 SIGKILL 后没人来杀」：
`Drop` 不执行，整棵树成为 PPID-1 孤儿继续占 CPU 与内存。按年龄门清扫只删 profile 目录、
不杀指向它的进程，所以孤儿跨运行永不消失，而目录删除还会因为 helper 仍在写入而失败。

## Requirements

[REQ-SHADOW-057-PROCESS] 每个会存活到测试结束的 spawn 点 MUST 同时具备两项：进程组隔离
（`process_group(0)` + 组杀）与父死信号。二者不可互相替代——组杀解决「怎么杀」，
父死信号解决「父进程死后谁来杀」。

[REQ-SHADOW-057-PROCESS] 父死信号 MUST 关闭 fork 与 `prctl` 之间的竞态：武装之后 MUST
复核父进程身份，已不是原父进程则立即 `_exit`，否则该子进程正是这道兜底要防的重挂孤儿。

[REQ-SHADOW-057-PROCESS] 父死信号 MUST 只在提供该原语的平台启用。不提供的平台 MUST
退化为无操作，MUST NOT 因为缺少原语而无法编译。

[REQ-SHADOW-057-PROCESS] 陈旧夹具资源的清扫 MUST 先终止仍指向该资源的进程，再删除资源。
只删资源会留下孤儿，只杀进程会留下目录。

[REQ-SHADOW-057-PROCESS] 组杀 MUST 走单一实现点。源码扫描守卫的针脚 MUST 覆盖该操作在
本仓出现过的全部拼写形式，MUST NOT 只匹配其中一种而让另一种绕过。

[REQ-SHADOW-057-PROCESS] 夹具启动的每个子进程 MUST 在夹具拥有的目录内创建它自己的临时
文件，MUST NOT 让它们在整机共享的临时根（`$TMPDIR`）里自行命名。手段是给该子进程的
环境设一个属于本夹具的临时根，MUST NOT 依赖「事后按名字清扫」——那些条目由子进程自己
命名，形状不在本仓的 `{family}-p{pid}-{seq}` 约定内，事后清扫无法据名判定归属。
属主被 SIGKILL 时子进程自己不会清掉这些条目（实测 Chromium 每次启动在 `$TMPDIR` 建一个
`org.chromium.Chromium.XXXXXX` 单例目录，正常退出才清，被 SIGKILL 则永久残留），因此
把临时根收进夹具目录是本条唯一的覆盖手段。

## Scenarios

Scenario: 父进程死亡时子进程随之退出
  Given 一个由夹具启动、已武装父死信号的子进程
  When 夹具所属的测试二进制被 SIGKILL
  Then 该子进程不再存活，不会成为 PPID-1 孤儿

Scenario: 清扫先杀进程再删资源
  Given 一个陈旧的夹具资源，仍有进程的命令行指向它
  When 触发清扫
  Then 该进程被终止，随后该资源被删除

Scenario: 组杀拼写不可绕过守卫
  Given 仓库里任意一处源码写了组杀的任一种拼写
  When 运行单源守卫
  Then 只有当该处就是单一实现点时才通过

Scenario: 子进程的临时文件落在夹具目录内
  Given 一个由夹具启动、会自行创建临时目录的子进程
  When 该子进程启动并在私有临时根内创建条目
  Then 这些条目位于夹具拥有的目录之下，而不是整机共享的临时根里
  And 夹具释放后它们随夹具目录一并消失

## Dependencies

- REQ-SHADOW-057

## Source Trace

- specs/generated/shadow-testkit.spec.md：Rule `parent-death`
- specs/generated/shadow-server.spec.md：Rule `webui-browser-lifecycle`
- specs/generated/shadow-cli.spec.md：场景「父进程死亡即退出」
- 既有实现：`crates/shadow-cli/tests/pty_e2e.rs` 的 `DieWithParent`；
  `crates/shadow-protocol/src/process.rs` 的 `kill_process_group_tree`

## Open Questions

None.
