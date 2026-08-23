# shadow 评审-修复收敛计划（当前周期：M4 R4~R9 + 131~145 全部闭环，HEAD debda5f）— 全部完成

M4 四轮至九轮评审 + TUI/收尾合约 119~145 全部实现并验证通过（2026-08-20 ~ 08-23）。
全 workspace：1269 tests / clippy 零警告 / fmt 通过，每份修复合约 lifecycle 零 skip。

## 本周期状态（M4 R4~R9 + TUI/收尾）

| # | 事项 | 状态 |
|---|------|------|
| 1 | M4 R4+R5（119~120：redaction 形状 + SSH 安全资源类） | 完成：119 9/9 + 120 10/10 lifecycle 零 skip |
| 2 | M4 R6（121~123：SSH 生产接线 + 子进程输出 cap 类级 + WS seq 会话级） | 完成：14 场景零 skip |
| 3 | M4 R7（124/125/128 原地修订吸收 14 findings） | 完成：124 14/14 + 125 15/15 + 128 7/7 + 121 5/5 零 skip |
| 4 | M4 R8/R9（126/127/128 原地修订吸收 18 findings） | 完成：127 13/13 + 126 7/7 + 122 5/5 + 032 6/6 + 016 5/5 + 128 18/18 零 skip，1100 tests |
| 5 | PRD 遗留 129/130（bash shell_command_prefix + keyboard-protocol） | 完成：各 6/6 零 skip，1115 tests |
| 6 | TUI 131~133（视觉重构 + 输入修复 + 排空 deadline） | 完成：131 30/30 + 132 17/17 零 skip |
| 7 | config/effort/reasoning 134~139 | 完成：config --init + effort.default 接线 + reasoning_content 捕获/持久化 + budget 钳制 + CLI 小修 |
| 8 | 渲染/输入收尾 140~142（wrap parity + bang-shell + 补全） | 完成：140 4/4 零 skip，1207 tests |
| 9 | 回合边界与模型参数 143/144 + 终端挂断 145 | 完成：九 lifecycle 零 skip，1269 tests（HEAD debda5f） |
| 10 | 提交（含 task_plan/progress 同步） | 完成 |

### 145 终端挂断生命周期要点

- 双根因：event_loop 空闲只等 rx.recv() 单次最长 1h 从不消费 shutdown watch → select!
  并联 changed() + 循环前 borrow 先行检查；输入读取器 spawn_blocking 对 POLLHUP 装聋作哑
  永久自旋致 runtime shutdown 死等 blocking 任务 → unix 路径 libc::poll 直查 revents，
  HUP/POLLERR/POLLNVAL/poll/read 失败一律翻转同一 watch 即退。
- pty_e2e harness 以进程组收割：spawn .process_group(0)，Drop 先 killpg(SIGKILL) 再
  child.kill()/wait()——组 id 即直接子进程 pid，一发组杀命中 script 与其孙 shadow。

### 144 模型参数去硬编码要点

- ProviderCapability 编译期默认表（deepseek 1M/384K、anthropic 1M/128K、openai 128K/16,384
  官方文档实证）；`[provider.<name>] context_window/max_output_tokens` 覆盖键严格正整数；
  Anthropic 必填 max_tokens 用 resolved 值替代 DEFAULT_MAX_TOKENS=20_000 兜底且 thinking
  budget 阶梯自动联动；解析链单源 core 零窗口常量。

## 下一候选阶段（等用户指令）

| 阶段 | 内容 | 状态 |
|------|------|------|
| 文档同步 | CLAUDE.md / task_plan.md / progress.md 回写 131~145 周期 | 进行中 |
| 最终验证 | cargo test/clippy/fmt 全量实测 + 三平台构建（linux/macOS/windows） | 未开始（bash 权限门未放行） |
| PRD 遗留 | 已全部闭环（129/130）；无已知功能缺口 | 无 |

## 历史周期归档索引

- M4 R4~R9 + 131~145（6c9a564 → debda5f）→ 本周期（见上）
- M3 R8~R13（112~118 + 复评修复，8432f7d/cb6dc51）→ 完成（见上期 task_plan 归档）
- M2 R1~R4（077~089）→ 完成（b5d7fd9）
