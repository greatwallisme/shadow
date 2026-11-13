---
kind: requirement
id: REQ-SHADOW-057-TEMPDIR
title: "测试临时目录的守卫与残骸回收"
liveness: auto
status: accepted
tags: [testing, harness]
---

## Problem

`/tmp` 是整机共享的。测试夹具在里面建的目录如果只剩 `Drop` 一条清理路径，那么在断言
panic 时靠 unwind 还能救回，但在测试二进制被 SIGKILL 时就没有任何代码会执行，残骸跨运行
累积到把 tmpfs 填满，进而让无关的测试开始失败（本仓已实测过这一后果：13,528 个 profile
目录、474 MB）。

## Requirements

[REQ-SHADOW-057-TEMPDIR] 夹具目录 MUST 由类型携带所有权，而不是由调用方记得在测试体末尾
删除。构造函数 MUST 返回一个在 `Drop` 中删除目录的守卫，且该删除 MUST 在 panic unwind
时同样执行。

[REQ-SHADOW-057-TEMPDIR] 目录名 MUST 编码创建者身份与族名，形状为
`{family}-p{pid}-{seq}`。回收 MUST 只考虑同时满足「族名前缀匹配」与「`-p` 后是完整
pid 段」的条目。

[REQ-SHADOW-057-TEMPDIR] 回收 MUST 在创建时发生，MUST NOT 只在退出时发生——退出时没有
代码会跑正是要解决的问题。

[REQ-SHADOW-057-TEMPDIR] 属主进程仍存活时 MUST NOT 删除该目录：并发的同 crate 测试二进制
按自己的 pid 持有自己的目录。判断存活的探测 MUST 把 `EPERM` 当作存活。

[REQ-SHADOW-057-TEMPDIR] 目录名 MUST 唯一。同一族的两个夹具 MUST NOT 竞争同一路径，
不同 crate 的测试二进制同样 MUST NOT 竞争。

## Scenarios

Scenario: panic 时守卫仍然清理
  Given 一个经守卫创建的夹具目录，其中写入了一个文件
  When 持有它的作用域 panic 并被 catch_unwind 捕获
  Then 目录与其文件都已不存在

Scenario: 回收只删死属主的目录
  Given 同一族下三个目录：属主已死的、属主是本进程（存活）的、族名前缀相同但属主段不是合法 pid 形状的
  When 以该族名触发回收
  Then 恰好移除一个，属主已死的那个；存活属主的目录与形状不符的目录都原样保留

Scenario: 同族夹具路径不冲突
  Given 同一进程内连续创建两个同族夹具目录
  When 比较两者路径
  Then 路径不同，且第二个的创建不影响第一个的内容

## Dependencies

- REQ-SHADOW-057

## Source Trace

- specs/generated/shadow-testkit.spec.md：Rule `tempdir-guard`、`tempdir-reap`
- 既有实现：`crates/shadow-core/src/agent/mod.rs` 的 `testutil::TempDirGuard` /
  `reap_stale_temp_dirs`；`crates/shadow-cli/tests/pty_e2e.rs` 的第二份副本

## Open Questions

None.
