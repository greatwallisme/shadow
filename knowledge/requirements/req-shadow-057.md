---
kind: requirement
id: REQ-SHADOW-057
title: "测试夹具资源回收（分组节点）"
liveness: auto
status: accepted
tags: [testing, harness]
---

## Problem

测试夹具在 `/tmp` 下创建目录、并可能启动真实子进程（Chromium、`shadow serve`）。
清理责任目前散落在 35 份手写 `Drop` 守卫里，其中只有 3 份会在下一次运行回收上一次
被 SIGKILL 留下的残骸。后果有三类，且全部已被实测：

- **假守卫**：`shadow-cli/src/completion.rs` 的 `temp_root` 返回 `(PathBuf, ())`，
  12 处调用把 `()` 当事后守卫，清理只写在测试体末尾。断言一旦失败，目录永久残留。
- **固定名互踩**：28 处目录名不含 pid 或序号，不同 crate 的测试二进制并行跑时共用同一
  路径，退出时的 `remove_dir_all` 会删掉兄弟进程正在用的夹具。
- **孤儿进程**：浏览器夹具与 `shadow serve` 夹具没有父死信号。测试二进制被 SIGKILL
  （OOM、harness 超时、SIGPIPE）时 `Drop` 不执行，Chromium 与其 zygote/helpers 成为
  PPID-1 孤儿继续占用 CPU 与内存，而按年龄门清扫只删目录、不杀进程。

同一个仓库里已经存在正确的实现（`shadow-core` 的 `TempDirGuard` + `reap_stale_temp_dirs`，
以及 `pty_e2e` 的 `die_with_parent`），但它们没有被推广，且各自为政的副本已经开始分叉。

## Requirements

[REQ-SHADOW-057] 本需求为分组节点：夹具目录的守卫与残骸回收面 MUST 经
REQ-SHADOW-057-TEMPDIR 的验收场景裁定；子进程的父死信号与陈旧进程清理面 MUST 经
REQ-SHADOW-057-PROCESS 的验收场景裁定。二者的共享实现 MUST 收敛到单一 crate，
MUST NOT 由各消费 crate 继续自写副本。

[REQ-SHADOW-057] 回收 MUST 覆盖三条退出路径：正常返回、断言 panic（unwind）、以及测试
二进制被 SIGKILL。前两条由 `Drop` 承担，第三条没有任何用户态代码能执行，MUST 放在
「下一次运行创建同名族目录」这个必经点。

[REQ-SHADOW-057] 回收 MUST NOT 触碰不属于本夹具族的条目。判据 MUST 是目录名编码的
属主进程身份与族名前缀，MUST NOT 用年龄、mtime 或「找不到所有者就删」的兜底。

[REQ-SHADOW-057] 平台差异 MUST 显式门控：父死信号是 Linux 概念，其他平台 MUST 退化为
无操作而不是编译失败或静默不门控。

[REQ-SHADOW-057] 测试等待异步事实 MUST 用有界轮询条件，MUST NOT 用固定时长后读一次状态。
判据：条件的成立与否决定结果，时长只决定放弃的时刻。否定面（「不该发生」）MUST 持满一个
窗口，窗口长度取该事件若存在时能落地的时间；MUST NOT 用 `sleep` 后一次 `assert!(!x)`。
同一等待语义 MUST 单源在本 crate，MUST NOT 由各测试文件继续自造 `wait_for` 副本。

## Child Requirements

- REQ-SHADOW-057-TEMPDIR
- REQ-SHADOW-057-PROCESS
- REQ-SHADOW-057-WAIT

## Dependencies

None.

## Source Trace

- 2026-11-12 用户提问：「测试完或 panic 后应该能自动删除生成的相关测试文件」+「调用 chromium
  的测试要检查进程是否自动关闭」
- 实测基线：35 份手写 guard / 3 份带残骸回收 / 28 处固定名目录 / 4 个测试二进制起浏览器
- 既有正确实现：`crates/shadow-core/src/agent/mod.rs` 的 `testutil`、
  `crates/shadow-cli/tests/pty_e2e.rs` 的 `die_with_parent`
- 2026-11-12 追加：全量跑红两条 `pty_e2e`（UP 回显等 500ms、子代理边界按固定请求数 20），
  用户追问「你的测试代码为什么没有针对这个情况进行设计」——`pty_e2e.rs` 68 处 sleep 中
  31 处不在有界循环内，6 个 crate 各自重造等待助手

## Open Questions

None.
