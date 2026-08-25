spec: task
name: "shadow-166-m4-orphan-hangup-hardening"
inherits: project
tags: [m4, review-fix, cli, tui, lifecycle]
depends:
  - shadow-145-m4-terminal-hangup-lifecycle
estimate: 1d
---

## 意图

排除暗坑台账 P-15：宿主累积 186 个孤儿 shadow 进程（2026-08-25 清剿）。取证链：
pty_e2e 执行器被 SIGKILL 时 harness 的 Drop 组杀不运行，script+shadow 孤儿化；
master 关闭后已打开的 pts 从属端读返回 **EOF(0 字节) 而非 EIO**（strace 实证
`read(0,"",1024)=0` 每秒两万次），crossterm 内部把「永远就绪+零字节」当作继续
轮询——**读取任务卡死在 crossterm::event::poll 内部循环，我们的探测代码再无
机会执行**；同时既有 e2e 存在虚绿竞态（首扫早于 shadow fork 即判通过，实测
0.01s 完成）。本合约双层加固：产品侧以内核真值（fstat st_nlink==0 设备已拆除）
做读取器快路径 + 独立看门狗兜底强制退出；测试侧消除虚绿竞态使挂断回归真实咬合。

## 已定决策

- 快路径：读取器每轮顶部、crossterm poll 之前，对探针 fd 执行 fstat——
  st_nlink==0 即 pts 已从 devtmpfs 拆除（master 死亡的唯一内核后果），直接
  hangup 翻 watch 退出；活 tty 的设备节点 nlink 恒为 1，零误报面
<!-- lint-ack: decision-coverage — 由孤儿自愈与无残留两场景覆盖 -->
- 看门狗兜底：独立 std 线程每 300ms 对 fd0 做 fstat；发现 nlink==0 先翻
  watch 给优雅退出 200ms 窗口，仍存活则 std::process::exit——撕裂终端下无
  可保全的状态（raw-mode 复位对象已消失），终止优于永久停车或半核空转；
  看门狗不依赖读取器是否卡死，覆盖「卡在 crossterm 内部」形态
<!-- lint-ack: observable-decision-coverage — 由孤儿自愈端到端场景覆盖 -->
- 测试防虚化：挂断 e2e 必须先确认 shadow 已 fork 进组（deadline 内未见即断言
  失败）才允许杀 script——首扫为空的既存竞态封死；杀后存活上限收紧至 5s
- 范围克制：不动 149 事件总线/146 出口臂结构；watchdog 仅存在于 TUI 路径，
  headless/run/rpc 零改动零开销

## 边界

### 允许修改
- crates/shadow-cli/src/interactive.rs
- crates/shadow-cli/tests/pty_e2e.rs

### 禁止做
- 不改 emit_event 与事件流形状（149 面）
- 不引入对 crossterm 内部线程的依赖假设（修复只用内核可观测真值）
- 非unix 平台零新增编译单元行为（全部 cfg(unix) 门控）
- 看门狗不得在 nlink 正常的活会话中触发任何写操作

## 排除范围

- runner 强杀的测试基建层防护（prctl 祖孙传递不可行——script 中间层隔断）
- Windows 挂断语义（v1 unix only，沿 145 边界）
- 压缩/回合内 footer 刷新等借用重构面

## 完成条件

### Rule: orphan-selfheal — 孤儿自愈

场景: owner 被强杀后 shadow 自愈退出（critical）
  标签: critical
  测试:
    过滤: test_pty_hangup_exits_idle_tui
    层级: 集成
  当 以既有夹具拉起 script+shadow 并确认 shadow 已入组后才 SIGKILL script
  那么 shadow 在 5s 内退出且组内无残留（防虚化后的真实咬合）

场景: 卡死形态不烧核
  测试:
    过滤: test_orphan_owner_kill_no_cpu_burn_structural
    层级: 守卫
  假设 crates/shadow-cli/src/interactive.rs 生产段源码
  当 扫描读取器循环体
  那么 存在 st_nlink==0 判死分支于 crossterm poll 调用之前、存在独立
  看门狗线程含超时强退（P-15 两形态机械化）

### Rule: no-regression — 既有语义保持

场景: 活会话长跑无误伤
  测试:
    过滤: test_pty_live_session_survives_watchdog_window
    层级: 集成
  当 正常会话空闲超过看门狗三个扫描周期
  那么 进程存活且未产生任何退出路径（nlink==1 零误报）

场景: 优雅挂断旧路径保持
  测试:
    过滤: test_pty_quit_exits_without_stray_input
    层级: 集成
  当 q 正常退出会话
  那么 无进程残留且 stderr 无 panic（145/146 语义不回退）

场景: headless 零开销守卫
  测试:
    过滤: test_no_watchdog_outside_tui_structural
    层级: 守卫
  当 扫描 rpc/run headless 装配源码
  那么 无看门狗符号出现（仅 TUI 路径携带）
