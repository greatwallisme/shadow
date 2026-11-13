# shadow-testkit — 测试夹具资源回收单源（REQ-SHADOW-057）

夹具会在 `/tmp` 下建目录、并可能起真实子进程（Chromium 及其 zygote/helpers、`shadow serve`）。
这些资源必须在**三条退出路径**上都被回收，而三条路径的承担者不同——这是本 crate 存在的全部理由：

- **正常返回与断言 panic（unwind）** 由 `TempDir` 的 `Drop` 承担。本仓 panic 保持 unwind
  （`[profile.release]` 注释说明 `panic = "abort"` 会跳过终端状态恢复），所以清理写在
  `Drop` 里而不是测试体末尾。
- **测试二进制被 SIGKILL** 没有任何用户态代码能执行。残骸由**下一次运行创建同族资源时**
  清掉（`reap_stale`）——创建是每次运行唯一必经的点，退出时清扫正是被 kill 的进程做不到的事。
- **子进程比父进程活得久** 由 `die_with_parent` 武装内核的父死信号覆盖；进程组隔离只回答
  「怎么杀」，不回答「父进程被 SIGKILL 后谁来杀」。

## 模块

- `src/lib.rs` — 唯一源文件：`TempDir`（守卫）、`reap_stale` / `is_owned_name`（归属判据）、
  `pid_alive`（存活探测）、`die_with_parent`（父死信号 + fork/prctl 竞态复核）、
  `processes_naming` / `terminate_processes_naming` / `reclaim_with_processes`（陈旧资源清扫）
- `src/tests.rs` — 内联测试模块（`#[cfg(test)] mod tests;`）

## 关键不变量

- **归属判据是目录名编码的属主身份，不是年龄**：形状必须同时满足族名前缀 `{family}-p`
  与紧随其后的完整数字 pid 段（后接 `-` 或结束）。`-p12abc` 不得读作 pid 12；前缀相似
  不构成删除授权。年龄无法区分「被 kill 的死运行」与「正在慢跑但仍存活的运行」。
- **属主存活即不动**：并发的同 crate 测试二进制按自己的 pid 持有自己的目录，抢走它会让
  对方中途丢失夹具。`EPERM` 一律判存活——探测的是存在性，不是可信号性。
- **回收挂在创建路径上**，不得只在退出时发生。
- **平台门控显式**：父死信号是 Linux 的 `prctl(PR_SET_PDEATHSIG)` 语义，libc 只为
  Linux/Android 声明 `prctl`，因此门控是 `target_os = "linux"` 而非 `unix`；其他平台
  `die_with_parent` 是无操作——缺原语不得让测试套件无法编译，也不得静默声称已武装。
- **组杀不在此重写**：`shadow-protocol` 的 `kill_process_group_tree` 是单源，含
  `libc::killpg` 拼写的源码扫描守卫也归 `shadow-protocol`（`process-group-kill` Rule）。
  本 crate 建第二份守卫正是要消灭的重复。
- 本 crate 只被 `[dev-dependencies]` 消费，不得进入生产依赖图。

## 边界

- 不持有任何测试的领域夹具语义（族名、目录布局、进程参数由消费 crate 决定）
- 不做「找不到所有者就删」的兜底；不按 mtime 或年龄判定陈旧
- 不新增第二份组杀、存活探测或残骸回收实现

## 验证

```bash
cargo test -p shadow-testkit
cargo clippy -p shadow-testkit --all-targets
# 改本 crate 任何行为前：先在 specs/generated/shadow-testkit.spec.md 补场景，再改代码。
agent-spec lifecycle --code . specs/generated/shadow-testkit.spec.md   # 跨 crate 一律 --code .
```
