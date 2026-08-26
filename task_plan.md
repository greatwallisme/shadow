# shadow 评审-修复收敛计划（当前周期：154/155 用户实测 findings 修复合约）

## 实现顺序（2026-08-26 修订：154/157/156 已完成出队，171~174 按 D1-D12 定夺插入）

**158 → 159 → 160 → 171 → 172 → 173 → 174 → 161 → 162 → 163 → 164 → 165**

分组依据（doc/reference/prompt-mechanisms-comparison.md §8）：
- 前缀四层：158 组合器与基线 → 159 AGENTS.md 链上 eager → 160 记忆层 → 171
  skills 层（四份共用 compose_system_prompt，顺序实现逐层可验）
- 尾部通道三件：172 lazy 模块级注入 → 173 压缩重组 → 174 todo 提醒
  （共用「尾部追加 `<system-reminder>` 不破前缀」通道形态，172 先行立通道，
  173/174 复用；173 依赖 158 前缀存活不变量、174 独立可并行）
- 生产接线五件：161 MCP → 162 serve → 163 hooks → 164 lua 扩展 → 165 audit
  （与前两组无依赖，纯排队顺延）

每份完成标准=四条排除标准（findings.md 台账）：lint 清+实现 lifecycle 零 skip、
孤儿扫描复扫归零、workspace 全绿、真机验证留痕。

## 当前周期：findings.md 两节问题排查 + 合约起草（2026-08-24，HEAD f3011ff）

用户选中 findings.md 两节：状态栏 ctx 恒 0%、session 记录（delta 行数爆炸 +
颗粒度/可读性）。排查结论与证据已写入 findings.md「实现中的发现」节。

| # | 事项 | 状态 |
|---|------|------|
| 1 | ctx 0% 根因：footer 整数除法截断 × deepseek 967K 有效窗（<9,670 token 恒 0%）；实测会话 9,536 token 复现 | 完成 |
| 2 | session 行数根因：持久化边界逐 delta 落盘；15,074 行中 delta 占 99.1%；token 明细已被 150 turn_usage 覆盖（样例为 v3 旧文件故未见） | 完成 |
| 3 | 起草 specs/shadow-154-m4-footer-ctx-percent-precision.spec.md（11 场景：精度带/除零/封顶/色阶千分比/结构守卫） | 完成：lint 100% 零 finding |
| 4 | 起草 specs/shadow-155-m4-session-log-delta-consolidation.spec.md（18 场景：合并投影/落盘单点/双形态兼容/v5 版本登记） | 完成：lint 100% 零 finding |
| 5 | 相关工具节排查：grep「依赖系统 grep」证伪（纯 Rust 单文件）；web 两家 API 对官方文档核实；密钥键位经 SENSITIVE_KEYS 叶名自动安全分类 | 完成 |
| 6 | 起草 specs/shadow-156-m4-web-search-fetch-tools.spec.md（Tavily/博查适配器+shadow.toml 密钥门控+反污染边界，17 场景） | 完成：lint 100% 零 finding |
| 7 | 起草 specs/shadow-157-m4-grep-ripgrep-kernel.spec.md（ignore/grep-searcher 内核递归重写，10 场景三守卫） | 完成：lint 100% 零 finding |
| 8 | 实现 154（shadow-tui format_ctx_percent） | 完成（2026-08-25 提交 6c865d1） |
| 9 | 实现 155（protocol 合并事件+rollout 单点+消费家族七装配点双形态+v5 迁移） | 完成（随 6c865d1） |
| 10 | 实现 156（web 工具+config 解析器+装配接线） | 完成（提交 29dc9a4+评审修复 2bdc038） |
| 11 | 实现 157（GrepTool ripgrep 内核重写） | 完成（提交 a1b57be+评审修复 27640d7） |
| 12 | 2026-08-26 prompt 体系定夺轮：三家机制对照取证（CC lazy 链/codex 压缩重组/断点交互亲读）→设计方案 D1-D12→158/159 原地修订+171~174 起草（六 spec lint 100%） | 完成（未提交，工作树待 commit） |
| 13 | 实现 158~160+171（前缀四层：组合器/AGENTS.md eager/记忆/skills）——158 完成（60b0904+224a55f）；159 完成：loader 三改动（directory_docs 同目录互斥/build_set 深度序 root→cwd/256KiB Oversized 帽）+run.rs 装配单点接线（discover_project_context 单源+compose_session_prompt 拆分+失败降级空层警告），lifecycle 10/10 零 skip、023 8/8、158 29/29、009 6/6、workspace 1473 tests 全绿；160/171 未开始 | 进行中（159 已实现待提交） |
| 14 | 实现 172~174（尾部通道：lazy 注入/压缩重组/todo 状态机+提醒） | 未开始 |
| 15 | 实现 161~165（生产接线五件：mcp/serve/hooks/lua/audit） | 未开始 |

## 上一周期归档：M4 R4~R9 + 131~153 全部闭环（HEAD f3011ff）

M4 四轮至九轮评审 + TUI/收尾合约 119~153 全部实现并验证通过（2026-08-20 ~ 08-24）。
全 workspace：1357 tests / clippy 零警告 / fmt 通过，每份修复合约 lifecycle 零 skip。
149~153 五合约见 commit f3011ff（TUI 实时总线/token 真值/时间线重构/编辑位/审批门）。

## 上周期状态（M4 R4~R9 + TUI/收尾）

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
