# shadow 评审-修复收敛计划（当前周期：M2 七轮 + 089）— 全部完成

M2 四轮评审（七轮总）+ shadow-089 修复合约实现并验证通过（2026-08-18，
commit `b5d7fd9`）。全 workspace：863 tests / clippy 零警告 / fmt 通过，
089 lifecycle 15/15 PASS，姊妹合约 9 份全 PASS 零回归。

## 本周期状态（M2 R4 = 七轮总评审 + 089 修复）

| # | 事项 | 状态 |
|---|------|------|
| 1 | M2 七轮评审（靶标 f3c5464 修复 diff + M2 全量，agent≤1） | 完成：6 CONFIRMED（帧分类四缺陷 + 效率两项排除） |
| 2 | shadow-089 合约起草（类级绑定，lint 100%） | 完成 |
| 3 | 089 实现（6 文件，+13 tests） | 完成：15/15 lifecycle PASS |
| 4 | dev-plan.md R4/R4-fix 评审记录 | 完成 |
| 5 | 提交 b5d7fd9 | 完成 |
| 6 | 记忆沉淀（shadow-m2-review-round7-fixes.md） | 完成 |

### 089 四缺陷修复要点

- **体检测去首行嗅探**：`response_frames()` 按任意位置 SSE 域行判定
  （`event:`/注释/`id:` 行前导的合规 SSE 体不再误报 malformed response）。
- **不可解析帧 skip**：HTTP frames 循环 + stdio 行协议对齐 read_sse_loop
  家族范本（`data: ping` 心跳先到不再杀死请求）。
- **method-skip 三传输统一**：`RpcResponse.method` 字段捕获；
  stdio/HttpTransport/read_sse_loop 撞号 server 请求帧跳过。
- **SSE 错误管道保真**：`fill_server()` 只回填 server 名，
  `Protocol{code}` 变体与 code 原样到达调用者。
- 守卫封死 `starts_with("data:")` 与 `error.to_string()` 重包两模式；
  mock argv 开关无开关时逐字节等同旧行为。

## 下一候选阶段（未开始，等用户指令）

| 阶段 | 内容 | 状态 |
|------|------|------|
| M2 R5 评审 | 对 b5d7fd9 修复 diff 的八轮评审（修复 commit 是新评审面定式） | 未开始 |
| 效率项合约 | 089 排除范围两项：post_json 全量收集先到帧延迟 + sse_events 物化放大 | 未开始 |
| pending 遗留 | PRD §6.7 bash shell_command_prefix、§6.8 keyboard-protocol | 未开始 |

## 历史周期归档索引

- M1 R4（042-051，2026-08-16）：见 git log c364697 + memory
- M1 R5-R8（052-076）：git log 6a8ea36..4adb1c4
- M2 R1-R3（077-088）：git log ad9952c..f3c5464
