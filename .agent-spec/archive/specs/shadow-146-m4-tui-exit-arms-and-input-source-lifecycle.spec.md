spec: task
name: "shadow-146-m4-tui-exit-arms-and-input-source-lifecycle"
inherits: project
tags: [m4, review-fix, tui, lifecycle, done]
depends: [shadow-131-m4-tui-visual-overhaul, shadow-145-m4-terminal-hangup-lifecycle]
estimate: 2d
---
## 意图

处置 debda5f（143–145）max 评审 findings：145 的生命周期治理只覆盖信号与挂断两个出口臂——
正常退出路径（q/Esc/Ctrl-C 触发的 `UiAction::Exit` 返回）从不翻转 shutdown watch，
spawn_blocking 输入读取器随之永久自旋，tokio Runtime drop 死等该 blocking 任务，
每次干净退出都遗留僵尸进程（131 注释「exits as soon as the channel closes」被实证证伪）；
同时读取器以裸 `libc::poll(STDIN_FILENO)` 作为按键就绪唯一门控，旁路了 crossterm 自有
事件源的三个语义——SIGWINCH resize 管道就绪（空闲时永不重绘）、一次 fd 读入多事件的
内部队列排空（批量按键延迟甚至无限搁置）、tty_fd 的 /dev/tty 回退（stdin 重定向场景
检测 fd 与消费 fd 分裂，管道 EOF 误判挂断退出）。harness 侧 boot 探测做全 /proc cmdline
包含匹配，被 script 自身 argv 击穿且受并发测试假阳污染；新 unix-only API 无平台门控。
本合约类级修复「TUI 出口完备 × 输入源单一真源 × harness 探测精度」三个缺陷家族。

## 已定决策

- 出口完备族：TUI 进程全部出口臂——OS 信号（SIGHUP/SIGINT/SIGTERM）、终端挂断
  （POLLHUP/tty 死亡）、用户正常退出（`UiAction::Exit` 的全部返回点）、输入通道关闭——
  收敛到同一 shutdown watch 单源；event_loop 任一出口路径返回前该 watch 必然翻转，
  不留任何未终止的 blocking 读取任务
<!-- lint-ack: decision-coverage — 由 exit-arm-completeness 规则行为场景与结构守卫覆盖 -->
- 正常退出翻转单点化：watch 翻转收敛于一个具名收尾点（event_loop 返回后的统一收尾或
  等价封装），各 Exit 返回点汇入它；禁止在每个 return 点散落复制翻转语句的同形改写
<!-- lint-ack: decision-coverage — 由结构守卫场景覆盖 -->
- 输入源单一真源族：按键/文本就绪判定以 crossterm 事件源（`crossterm::event::poll`，
  自带内部队列优先、SIGWINCH 管道、/dev/tty 回退三语义）为唯一入口；生产段删除以裸 fd
  poll 结果作为 `read()` 前置门的形态；挂断观察者职责保留但与按键就绪解耦——对 tty
  生死的直查仅服务挂断判定，不再充当文本事件入口
<!-- lint-ack: decision-coverage — 由 input-source-single-source 规则三场景覆盖 -->
- fd 解析同源：挂断探测的目标 fd 与 crossterm `tty_fd()` 同规则解析
  （isatty(0) 成立用 0，否则打开 /dev/tty），不得硬编码 STDIN_FILENO
<!-- lint-ack: decision-coverage — 由 fd 同规则场景覆盖 -->
- harness 探测精度族：boot/退出存活探测只认 spawn 子树（按记录的进程组/pid 判定），
  不做全 /proc cmdline 包含匹配；pty_e2e 的 unix-only API 整体 cfg(unix) 门控，
  Windows 编译面恢复与 HEAD~1 等价
<!-- lint-ack: decision-coverage — 由 harness-probe-precision 规则两场景覆盖 -->

## 边界

### 允许修改
- crates/shadow-cli/src/interactive.rs
- crates/shadow-cli/tests/pty_e2e.rs
- crates/shadow-tui/src/**

### 禁止做
- 不改变 quit/Ctrl-C/Esc 的键位语义（合约 131/132 面不动）
- 不改变 turn 进行中的取消语义（event_loop 内 turn 分支的既有 select 形态不动）
- 不新增依赖（crossterm/libc 已在依赖面内）
- 不改变 shadow-tui 信号注册面（install_signal_loop 四信号语义不动）
- 不改变会话 JSONL 事件 schema 字段

## 完成条件

### Rule: exit-arm-completeness — 全出口臂收敛单一 shutdown watch

<!-- lint-ack: error-path — 本规则的挂断复现场景本身即失败路径（终端死亡、强杀） -->

场景: 正常退出后无后续输入进程仍自行退出（critical）
  标签: critical
  测试:
    过滤: test_pty_quit_exits_without_stray_input
    层级: 集成
  假设 经 script 在伪终端启动真实 shadow 并确认其进入空闲态
  当 发送一次退出输入并从此不再发送任何字节
<!-- lint-ack: bdd-implementation-detail-step — 「此后零输入」正是正常退出臂漏翻转 watch 缺陷的触发形态，属被测机制本身 -->
  那么 shadow 进程在 10 秒内自行消失且系统无该二进制的残留进程

场景: 既有挂断行为零回归
  测试:
    过滤: test_pty_hangup_exits_idle_tui
    层级: 集成
  假设 145 固有的仅杀 script 复现路径
  当 全量执行
  那么 原样通过（出口改造不破坏挂断即退）

场景: 出口翻转单点形态守卫
  测试:
    过滤: test_exit_arm_flip_single_site_guard
    层级: 单元
  当 对 interactive 生产代码段做结构检查
  那么 正常退出翻转收敛于单一收尾点且各 Exit 返回点汇入它（不存在多点散落翻转的同形改写）

### Rule: input-source-single-source — 按键就绪以 crossterm 事件源为唯一真源

场景: 空闲时终端 resize 即时重绘（critical）
  标签: critical
  测试:
    过滤: test_pty_resize_redraws_idle_tui
    层级: 集成
  假设 经 script 启动 shadow 并进入空闲渲染态
  当 以 TIOCSWINSZ 改变窗口尺寸且不发送任何按键
  那么 2 秒内出现基于新尺寸的重绘输出字节

场景: 单次写入的批量按键全部送达
  测试:
    过滤: test_pty_burst_keys_all_delivered
    层级: 集成
  假设 shadow 处于空闲输入态
  当 向 pty 一次性写入包含多个按键的字节串
<!-- lint-ack: bdd-implementation-detail-step — 单次写入多事件正是 crossterm 内部队列搁置缺陷的触发形态，属被测机制本身 -->
  那么 全部字符按序出现在命令行（无事件被搁置或丢失）

场景: 生产段无裸 fd 就绪门控（结构守卫）
  测试:
    过滤: test_reader_no_raw_fd_readiness_gate
    层级: 单元
  当 对 interactive 生产代码段做结构检查
  那么 按键读取路径的就绪判定引用 crossterm::event::poll 且不存在 libc::poll 结果前置门 read() 的形态

场景: 挂断探测 fd 与 crossterm tty_fd 同规则
  测试:
    过滤: test_tty_fd_resolution_matches_crossterm_rule
    层级: 单元
  假设 stdin 分别为 tty 与非 tty 两种环境
  当 解析挂断探测目标 fd
  那么 取值规则与 crossterm tty_fd() 一致（isatty(0) 用 0，否则 /dev/tty）

### Rule: harness-probe-precision — harness 探测限定 spawn 子树且平台门控

场景: 存活探测不命中无关同名路径进程
  测试:
    过滤: test_pty_harness_probe_scoped_to_spawned_tree
    层级: 集成
  假设 系统中存在另一 cmdline 含二进制路径的非目标进程
  当 执行 harness 的存活探测
  那么 判定结果仅由 spawn 子树内进程决定（无关进程不影响 true/false）

场景: unix-only API 平台门控守卫
  测试:
    过滤: test_pty_e2e_platform_gated
    层级: 单元
  当 对 pty_e2e 源做结构检查
  那么 unix-only import 与使用整体处于 cfg(unix) 门控之下（Windows 编译面不受影响）

## 排除范围

- 非 PTY 入口（rpc / serve / run）的信号与退出语义
- crossterm 库自身事件源的实现细节
- 渲染管线与补全菜单行为（合约 140/142 面）
