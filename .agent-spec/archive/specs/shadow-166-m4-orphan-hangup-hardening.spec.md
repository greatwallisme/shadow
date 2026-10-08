spec: task
name: "shadow-166-m4-orphan-hangup-hardening"
inherits: project
tags: [m4, review-fix, cli, tui, lifecycle, done]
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

2026-08-25 复审（/code-review max）证实首版测试侧修复未达目的并由本合约原地
吸收：util-linux `script` 在子进程中 setpgrp，shadow 孙进程脱离被扫描进程组，
组扫描实际只能看见 script 自身（其 `-qec` 参数内嵌二进制路径被子串匹配误命中），
挂断 e2e 的 seen-flag 与 live 冒烟均因此失效（hangup 实测仍 0.01s 虚绿）；
ChildGuard 注释声称「组杀连孙一起杀」同样达不到 setpgrp 后的孙进程（每个 pty
e2e 泄漏孙进程至自愈）；看门狗 fstat 字面 fd0 与快路径 probe fd 存在描述符分裂。

## 已定决策

- 探针 fd 单源：ProbeFd 在 event_loop 作用域解析一次，读取器任务与看门狗
  共享同一决议——DevTty 形态以 `try_clone` 副本传递同一打开文件描述，
  Stdin 形态双方同用 STDIN_FILENO；nlink 判死谓词收敛为单一
  `fd_link_broken(fd)` helper，两处调用零重复 unsafe 块
<!-- lint-ack: decision-coverage — 由孤儿自愈与卡死不烧核两场景覆盖 -->
- 快路径：读取器每轮顶部、crossterm poll 之前，对共享探针 fd 执行
  fd_link_broken——st_nlink==0 即 pts 已从 devtmpfs 拆除（master 死亡的唯一
  内核后果），直接 hangup 翻 watch 退出；活 tty 的设备节点 nlink 恒为 1，
  零误报面
<!-- lint-ack: decision-coverage — 由孤儿自愈与无残留两场景覆盖 -->
- 看门狗兜底：独立 std 线程每 300ms 对同一共享探针 fd 做 fstat；发现
  nlink==0 先翻 watch 给优雅退出 200ms 窗口，仍存活则 std::process::exit——
  撕裂终端下无可保全的状态（raw-mode 复位对象已消失），终止优于永久停车或
  半核空转；看门狗不依赖读取器是否卡死，覆盖「卡在 crossterm 内部」形态
<!-- lint-ack: observable-decision-coverage — 由孤儿自愈端到端场景覆盖 -->
- 组扫描真值化：shadow 进程定位改为「script 的 ppid 后代子树 BFS ∩ 进程
  comm 精确等于 shadow 且非僵尸态」——comm 由内核取自可执行文件名，argv[0]
  伪装（exec -a）与 `-qec` 参数内嵌路径一律失明，setpgrp 出组的孙进程经子树
  可达，无关 shadow 实例被子树限定排除；匹配逻辑纯函数化并单元测试
- 组杀完备：ChildGuard/KillOnDrop 在 killpg 之前快照 script 的后代 pid 集，
  组杀后对幸存后代逐 pid SIGKILL 补杀——script 中间层 setpgrp 隔断组杀信号
  的形态封死，Drop 后零泄漏，注释与实际行为一致
- 测试防虚化：挂断 e2e 必须先确认 shadow 二进制本体已被观测（新扫描器下
  script 不再构成假阳性；deadline 内未见即断言失败）才允许杀 script；
  live 冒烟断言的是 shadow 本体存活而非任意组成员；杀后存活上限收紧至 5s
- headless 守卫全目录化：守卫改为 read_dir 枚举 src/*.rs 全集并排除
  interactive.rs 逐一扫描，禁符号出现即失败、文件不可读即失败——文件清单
  漂移与静默缺省两条空洞封死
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
  当 以既有夹具拉起 script+shadow 并确认 shadow 二进制本体已被观测（子树
  精确匹配，script 自身不算数）后才 SIGKILL script
  那么 shadow 在 5s 内退出且后代子树无残留（真实咬合，测试耗时不再为毫秒级）

场景: 扫描器只认真实可执行名
  测试:
    过滤: test_group_scanner_rejects_argv_spoof
    层级: 单元
  当 对 argv[0] 伪装成二进制路径的诱饵样本与真 shadow 样本分别匹配
  那么 仅 comm 为 shadow 的样本命中（argv 伪装与 -qec 内嵌路径一并失明）

场景: 扫描器按后代子树限定
  测试:
    过滤: test_group_scanner_subtree_scope
    层级: 单元
  当 对 ppid 树构造根外实例与 setpgrp 孙进程两类样本
  那么 仅子树内的孙进程命中、根外同名实例不命中（setpgrp 可达+无关实例排除）

场景: 卡死形态不烧核
  测试:
    过滤: test_orphan_owner_kill_no_cpu_burn_structural
    层级: 守卫
  假设 crates/shadow-cli/src/interactive.rs 生产段源码
  当 扫描读取器循环体与看门狗线程体
  那么 存在唯一 fd_link_broken 谓词定义且快路径与看门狗两处调用均在其体内、
  独立看门狗线程含 300ms 扫描与超时强退（P-15 两形态机械化）

### Rule: teardown-completeness — 组杀完备

场景: ChildGuard 收割 setpgrp 孙进程
  测试:
    过滤: test_childguard_reaps_setpgrp_grandchild
    层级: 集成
  当 拉起 script+shadow 并观测到 shadow 本体后不经手工杀直接 Drop 夹具
  那么 后代子树在 5s 内清空（组杀+逐 pid 补杀，零泄漏）

### Rule: no-regression — 既有语义保持

场景: 活会话长跑无误伤
  测试:
    过滤: test_pty_live_session_survives_watchdog_window
    层级: 集成
  当 正常会话空闲超过看门狗三个扫描周期
  那么 shadow 本体存活且未产生任何退出路径（nlink==1 零误报；断言对象为
  shadow 进程而非夹具壳）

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
  当 read_dir 枚举 src/*.rs 全集并排除 interactive.rs 逐一扫描
  那么 无看门狗符号残留且任何文件不可读即断言失败（清单漂移与静默缺省封死）
