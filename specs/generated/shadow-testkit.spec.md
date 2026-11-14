spec: capability
name: "shadow-testkit"
tags: [capability]
satisfies: [REQ-SHADOW-057, REQ-SHADOW-057-TEMPDIR, REQ-SHADOW-057-PROCESS, REQ-SHADOW-057-WAIT]
---

## 意图

测试夹具的资源回收只有一份实现。夹具会在 `/tmp` 下建目录、并可能起真实子进程
（Chromium 及其 zygote/helpers、`shadow serve`），而这些资源必须在三条退出路径上都被
回收：正常返回、断言 panic（unwind）、以及测试二进制被 SIGKILL。

三条路径的承担者不同，这一点是本 crate 存在的全部理由：

1. **正常返回与 panic** 由 `Drop` 承担。panic 默认是 `unwind`（本仓 `[profile.release]`
   的注释明确说明 `panic = "abort"` 会跳过终端状态恢复，因此不得改成 abort），所以
   `Drop` 会在 unwind 时执行——目录删除与子进程终止都靠它。
2. **SIGKILL 没有任何用户态代码能执行**。`Drop` 不会跑，所以残骸必须由**下一次运行**在
   创建同族资源时清掉。这是唯一必经的释放点，也是为什么回收放在创建时而不是退出时。
3. **子进程还要第二条保险**：进程组隔离只解决「怎么杀」，不解决「父进程被 SIGKILL 后
   没人来杀」。父死信号让内核在父进程消失时直接杀掉子进程，覆盖 `Drop` 无法触达的时刻。

回收的**归属判据**是目录名编码的属主身份，不是年龄也不是「找不到所有者就删」。族名前缀
与 `-p<pid>` 段必须同时匹配；属主仍存活的目录一律不动（并发的同 crate 测试二进制按自己的
pid 持有自己的目录）。`EPERM` 一律判定为存活——探测的是存在性，不是可信号性。

平台差异显式门控：父死信号是 Linux 的 `prctl(PR_SET_PDEATHSIG)` 语义，其他平台没有等价
原语，退化为无操作而不是编译失败。组杀复用 `shadow-protocol` 的单一实现点，本 crate 不
自写第二份。

## 边界

### Allowed Changes

- 本能力契约的变更面：它自己的 crate 与其既有跨层接触点（见下方细化范围）、以及本契约文件本身

细化范围（说明性，不参与边界匹配）：crates/shadow-testkit/**：src/lib.rs 为唯一源文件，含其内联测试模块

能力契约不列路径 glob：guard 把同一份变更集套给目录内全部契约，per-crate 的 glob 会让任一单 crate
提交把其余契约判 not covered；对显式 change set 的机械执法属 task 层契约（agent-spec 项目规则）。

### Forbidden
- 禁在消费 crate 自写第二份守卫或残骸回收——本 crate 是唯一实现点，副本已在本仓分叉出三个版本
- 禁把回收放在退出时作为唯一路径——SIGKILL 下没有代码会执行，这正是要解决的问题
- 禁按年龄或 mtime 判定陈旧——年龄无法区分「被 kill 的死运行」与「正在慢跑但仍存活的运行」
- 禁把「找不到所有者」当作可删——判据是族名前缀与合法 pid 段同时匹配，形状不符的条目一律不动
- 禁删除属主仍存活的目录——并发的同 crate 测试二进制按自己的 pid 持有自己的目录
- 禁把 `EPERM` 判为死亡——探测的是进程存在性，无权信号恰恰证明它存在
- 禁让父死信号在缺少原语的平台上无法编译——非 Linux 必须是显式退化的无操作
- 禁省掉 `prctl` 之后的父进程身份复核——fork 与 prctl 之间的窗口正是孤儿诞生的地方
- 禁在本 crate 重写组杀——`shadow-protocol` 的 `kill_process_group_tree` 已单源
- 禁让夹具目录名在同一族内不唯一——同族冲突会让并行夹具互相删毁

## 完成条件

### Rule: tempdir-guard — 夹具目录的所有权与清理

场景: panic unwind 时守卫仍清理
  标签: critical
  测试:
    过滤: test_tempdir_cleans_on_drop
    过滤: test_tempdir_cleans_on_panic_unwind
    层级: 单元
  假设 panic unwind 时守卫仍清理：一个经本 crate 创建的夹具目录，其中写入了一个文件；正常作用域结束时清理：同一个夹具目录在普通作用域中离开
  当 panic unwind 时守卫仍清理：持有守卫的作用域 panic 并被 `catch_unwind` 捕获；正常作用域结束时清理：作用域正常结束
  那么 以下各条同时成立：
    - panic unwind 时守卫仍清理：panic 被捕获后目录与其文件都已不存在——清理走 `Drop`，不依赖测试体末尾的手工删除
    - 正常作用域结束时清理：目录与文件都已不存在

场景: 同族夹具路径唯一
  标签: critical
  测试:
    过滤: test_tempdir_paths_are_unique_within_a_family
    过滤: test_tempdir_name_encodes_owner_and_family
    层级: 单元
  假设 同族夹具路径唯一：同一进程内连续创建两个同族夹具目录；名字编码属主与族名：任意一个夹具目录及其族名
  当 同族夹具路径唯一：比较两次返回的路径；名字编码属主与族名：检查路径的末段
  那么 以下各条同时成立：
    - 同族夹具路径唯一：两者路径不同，且第二个的创建不影响第一个的内容——同族冲突会让并行夹具互相删毁
    - 名字编码属主与族名：末段以族名开头，紧随 `-p` 与本次运行的进程 id 以及一个分隔后的序号——回收端靠这段编码判定归属，缺任何一半都会误删或漏删

### Rule: tempdir-reap — SIGKILL 残骸在创建时回收

场景: 只回收死属主的目录
  标签: critical
  测试:
    过滤: test_reap_removes_only_dead_owner_dirs
    层级: 单元
  假设 同一族下三个目录：属主已被回收的、属主是本进程（存活）的、族名前缀相同但 pid 段不是合法数字形状的
  当 以该族名触发回收
  那么 以下各条同时成立：
    - 恰好移除一个：属主已死的那个被删除
    - 存活属主的目录原样保留：并发的同 crate 测试二进制按自己的 pid 持有自己的目录，抢走它会让该运行中途丢失夹具
    - 形状不符的目录原样保留：只有族名前缀加合法 `-p<pid>` 段才构成删除授权，前缀相似不是授权

场景: 回收发生在创建时而不是退出时
  标签: critical
  测试:
    过滤: test_reap_runs_at_creation_not_at_exit
    层级: 单元
  假设 一个属主已死的同族残留目录
  当 只创建一个新的同族夹具，不做任何显式回收调用
  那么 该残留目录已被删除——回收挂在创建路径上，因为 SIGKILL 之后没有代码能执行退出路径

### Rule: parent-death — 子进程随父进程消失

场景: 父进程被 SIGKILL 时子进程随之退出
  标签: critical
  测试:
    过滤: test_parent_death_signal_kills_child
    过滤: test_parent_death_race_check_exits_when_reparented
    层级: 集成
  假设 父进程被 SIGKILL 时子进程随之退出：一个由夹具启动并武装父死信号的子进程，其父为当前测试二进制；fork 与武装之间的竞态：一个在武装之前父进程已消失的子进程
  当 父进程被 SIGKILL 时子进程随之退出：测试二进制被 SIGKILL；fork 与武装之间的竞态：武装序列执行
  那么 以下各条同时成立：
    - 子进程不再存活：不会成为 PPID-1 孤儿继续占用 CPU 与内存——进程组隔离解决「怎么杀」，这条解决「父进程死后谁来杀」
    - 竞态窗口闭合：武装后复核父进程身份，已不是原父进程则立即以非零状态退出，而不是留在新父进程名下

场景: 缺少原语的平台退化为无操作
  标签: critical
  测试:
    过滤: test_parent_death_noop_without_the_primitive
    层级: 单元
  假设 一个不提供父死信号原语的平台
  当 在 spawn 前调用武装
  那么 调用返回成功且不改动子进程行为——缺少原语不得让测试套件无法编译，也不得静默声称已武装

### Rule: process-reclaim — 陈旧资源的进程侧清理

场景: 清扫先杀进程再删资源
  标签: critical
  测试:
    过滤: test_reclaim_kills_processes_before_removing
    层级: 集成
  假设 一个陈旧的夹具资源，仍有进程的命令行指向它
  当 触发清扫
  那么 以下各条同时成立：
    - 指向它的进程先被终止：只删资源会留下孤儿继续写入，删除还会因为文件被占用而失败
    - 资源随后被删除：只杀进程不删资源会留下目录

### Rule: bounded-wait — 等待是条件而不是时长

测试里等待一个异步事实（终端重绘、provider 请求落地、子进程退出）有两条写法，而它们的
差别不是风格：

- `sleep(n); assert!(x)` 先**猜**事件用多久，再读一次状态。猜测被超过时（负载、慢机器、
  冷启动）读到的是尚未发生的事实，断言就红——即使被测代码完全正确。这是本仓
  `crates/shadow-cli/tests/pty_e2e.rs` 2026-11-12 全量跑红两条的成因：一条等 500ms 的
  UP 回显，另一条用固定请求数（20）界定子代理完成边界。
- 有界轮询把断言钉在**条件**上：慢机器只会让等待更长，不会变红；预算耗尽时带上最后一次
  观测失败。

同一件事的否定面（"这不该发生"）也不能写成 `sleep(n); assert!(!x)`——那只证明它还没发生。
必须持满一个窗口，窗口长度等于该事件若存在时能落地的时间。

`shadow-cli` / `shadow-server` / `shadow-mcp` / `shadow-lsp` / `shadow-sdk` / `shadow-webui`
各自重造过一份等待助手（`wait_for` / `wait_until` / `eventually` / `wait_idle_arrival`），
形状一致而语义各异。

场景: 慢事件仍然成功且失败时自带观测
  标签: critical
  测试:
    过滤: test_wait_until_survives_a_huge_delay
    过滤: test_wait_until_reports_the_missed_observation
    过滤: test_wait_until_returns_the_observed_value
    层级: 单元
  假设 一个远慢于任何手写 sleep 的条件（600ms，而同类站点的猜测是 300–500ms）；一个永不成立的条件
  当 等待它成立
  那么 以下各条同时成立：
    - 慢事件仍然成功：等待返回成功，而不是在猜测耗尽时变红——这正是固定 sleep 写法的失败形状
    - 返回值就是观测：返回的值与谓词判定的那次观测是同一个，调用方不必重读一个可能已变化的状 态
    - 失败时自带观测：预算耗尽时的失败信息点名该等待并给出最后一次观测，而不是只说「deadline passed」

场景: 否定断言必须持满窗口
  标签: critical
  测试:
    过滤: test_assert_stays_absent_holds_a_full_window
    过滤: test_assert_stays_absent_fails_the_moment_its_effect_lands
    层级: 单元
  假设 一个在窗口结束后才翻转的旗标；一个立刻成立的「不该发生」条件
  当 持窗断言其不成立
  那么 以下各条同时成立：
    - 窗口真的被持满：窗口内不成立即通过，窗口之后才翻转的部分不被误读为「已违反」
    - 效果落地即失败：条件一旦成立立刻失败，不等整个窗口耗尽——已违反的断言没有继续等待的理由，而失败信息点名被观测到的事实

场景: async 等待必须让出运行时
  标签: critical
  测试:
    过滤: test_wait_until_async_lets_a_same_runtime_task_make_progress
    过滤: test_assert_stays_absent_async_observes_a_same_runtime_violation
    层级: 单元
  假设 一个 `#[tokio::test]`；被等待的效果由**同一运行时**上的另一个任务产出（服务端的落盘步骤、网关处理器）；被观测的「不该发生」同样由这样一个任务产出
  当 用 `wait_until_async` 等待它成立；用 `assert_stays_absent_async` 持窗断言它不成立
  那么 以下各条同时成立：
    - 正向等待必须能观测到产出：async 形式在两次观测之间让出运行时，产出任务得以推进，条件得以成立并返回其观测值；阻塞式轮询在单线程运行时上会饿死产出任务，于是只能耗尽预算——这是构造性失败，不是负载运气
    - 否定断言必须真的看得到违反：违反由一个同运行时任务产出时，async 形式必须观测到它并失败；阻塞形式永远调度不到产出任务，于是报出一个假绿——恰好把这条断言本该抓的缺陷放过去
    - 同步形式保留给同步调用方：`#[test]` 里的等待仍用阻塞形式，两个形状各自钉在自己能正确工作的地方

### Rule: single-source-handoff — 组杀归属 shadow-protocol

组杀（含 `libc::killpg` 这一拼写）的单源守卫归 `shadow-protocol`，本 crate 不自建第二份
守卫——同一属性两份守卫正是本 crate 要消灭的重复。交接点由
`specs/generated/shadow-protocol.spec.md` 的 Rule `process-group-kill` 裁定。
