# 权限模型重设计调研（ask 判定链重构）

日期：2026-09-13。状态：调研定稿，待定夺后立约。前置：本轮对话第一轮审计（现行判定链与过严清单，见 `.planning/2026-09-13-ask-mode-approval-audit/findings.md`）。

## 1. 问题定义

现行 ask 模式的判定核心是 `SAFE_PATTERNS` 白名单 + Unknown 兜底 Ask（`shadow-execpolicy/src/model.rs:132`）。该路线存在结构性缺陷：

- **安全的集合无穷，不可穷举**：`ls | head`、`git branch -a`、`wc` 等正常只读操作全部落入 Unknown → Ask，误伤随用户操作空间线性增长；白名单越补越长的同时永远补不完。
- **危险的判定反而弱**：真正的危险（越界写、数据外传）不取决于命令动词，而取决于**作用对象与边界的关系**——`rm -rf build`（工作区内，安全）与 `rm -rf ~`（边界外，灾难）是同一个动词；动词分类原理上看不到这个差别。
- **审批疲劳**（CaMeL 论文命名的 "user fatigue"）：高频误弹窗训练用户见框就点 Yes，审批面退化为橡皮图章——比没有审批更危险。

## 2. 设计约束（定案）

1. 禁止穷举操作白名单（SAFE_PATTERNS 路线判死；"用户手写 rules"同样排除——与穷举同罪）。
2. 参考 Claude Code 与 codex 的现行做法。
3. 吸收最新 agent 安全研究结论。
4. 行为判断零 CPU/内存/延时开销：禁 LLM 分类器、禁重量级静态分析；允许的开销形态只有「预编译小正则/前缀匹配（µs 级）」与「OS 内核强制（判断成本为零，仅 exec 一次性开销）」。

## 3. 业界取证

### 3.1 codex：预判式白名单已被工业界证伪并退役

- **`untrusted` 策略退役**（v0.149，PR #39630 "Retire the untrusted approval policy"）：`untrusted` 正是 "known-safe 命令自动放行、其余必问" 的白名单路线；退役时 **known-safe 命令表被整体删除**，残留配置直接拒绝启动。（来源：blakecrosley.com 对 PR #39630 的取证；本地克隆 `codex-rs/protocol/src/protocol.rs:913` 的 `UnlessTrusted` 即退役前形态，注释原文 "only known safe commands … are auto-approved. Everything else will ask"。）
- **现行枚举**（`protocol.rs:913-954`）：`OnRequest`（默认，吸收了原 `on-failure` 语义）、`Granular(GranularApprovalConfig)`、`Never`。`GranularApprovalConfig` 五个字段全部是**事件驱动**触发器：sandbox 升级请求、execpolicy 规则命中、skill 脚本、`request_permissions` 工具、MCP elicitation——**没有任何一项是"预先给命令字符串分类"**。
- **审批的真实触发器 = 沙箱边界事件**：命令在沙箱内执行；被内核拒绝（要越界/要联网）才产生审批请求，用户批准后以 `dangerouslyDisableSandbox` 等价形态逃逸重试（`core/src/exec.rs:1030` 升级路径）。
- **Linux 隔离实现 = landlock + seccomp**（专用 crate `codex-rs/linux-sandbox/src/landlock.rs`）：内核 LSM syscall，非特权、无外部二进制依赖——与"单静态二进制"红线兼容。
- 用户自写规则仍存在（`prefix_rule(pattern=["git","push"], decision="prompt")`），但定位是**显式出口**而非主判据；且审批对话框的 "don't ask again for commands that start with `X`"（`approve_for_prefix` 键）会**自动沉淀**该规则——用户不需要手写。

### 3.2 Claude Code：沙箱内自动放行，边界外才问

（来源：code.claude.com/docs 官方文档 sand­boxing / permission-modes 页，2026-09 现行版；UI 细节另有 2026-08-25/30 源码取证存档。）

- **核心命题原文**："The Bash sandbox lets Claude run most shell commands without stopping to ask permission. Instead of approving each command, you define which files and network domains commands can touch, and the operating system enforces that boundary for every Bash command and its child processes."
- **双模式**：auto-allow（`autoAllowBashIfSandboxed` 默认 true）下，能进沙箱的命令**一律不问**；不能进沙箱的（需要未授权网络域、沙箱不兼容）才回落常规审批流，且提示标题改为 "Bash command (unsandboxed)" 明示区别。
- **失败可见**：沙箱拒绝不以命令失败收场——violation 信息（被挡的路径/主机）回传给模型，模型可决定以 `dangerouslyDisableSandbox` 重试 → 重试走常规审批。即 **on-failure escalation**。
- **Linux 依赖 bubblewrap + socat**（外部二进制路线）；macOS 用内置 Seatbelt。
- **静态只读判定 = 元数据 + 每命令族 flag 级表**（源码修正，非"小闭集"）：工具默认 `isReadOnly → false`（fail-closed，注释原文 "assume writes"），只读须各工具显式声明；bash 只读判定靠 `readOnlyCommandValidation.ts`（1400+ 行）给 `git/gh/rg/pyright/docker/fd` 各建 `safeFlags` 逐 flag 白名单 + 危险回调（`fd -x` 刻意排除，注释 "they execute arbitrary commands for each search result"）。形态是**有界的结构化验证**，与 shadow 现行"全局 SAFE 正则 + Unknown 兜底"不同族。
- **永不自动放行的硬底**：protected paths 写入、critical path 上的 `rm/rmdir`（连 bypassPermissions 都不豁免）、显式 ask 规则。
- **auto mode（分类器）**：CC 用第二个模型审查动作替代人审以消除弹窗。shadow **明确拒绝**此路线——每动作一次模型调用违反约束 4（延时/成本），且概率性判断无安全保证（CaMeL："99% is a failing grade"）。

### 3.2.1 源码级补充（CC 仓全量取证：packages/permission 约 11.5k 行 + BashTool 约 14.3k 行）

- **CC-643 事故 = 约束 4 的最重工业实证**：v2.1.91 移除 tree-sitter WASM——复杂复合命令使子命令数组指数级膨胀，每条再过 AST + 约 20 个验证器，微任务链饿死事件循环，REPL 100% CPU 冻结。CC 官方演化结论（书 ch16.7）：**"Bash 安全的终极方案不是更好的解析器，而是更强的沙箱。应用层做快速筛查，系统层做兜底防御。"**——与本调研主命题完全一致。
- **CC 仍保留三个 LLM 边界（shadow 全拒，但记录其护栏形态）**：前缀提取静态失败回退小模型（带 LRU 缓存）；prompt 型 deny/ask 规则走 Haiku 分类器（deny 优先）；auto 模式两阶段 XML 分类器。性能阶梯：acceptEdits 快路径 → 安全工具白名单（过滤 70%+ 调用）→ 才进分类器；连续拒绝超限自动降级回人审；分类器 API 故障可配 fail-closed。
- **沙箱自身加固（对 shadow 的直接落点）**：默认 `allowWrite = [workspace, 会话 tmp]` 之外**硬编码 denyWrite** 全层级 settings.json 与 `.claude/skills`；bare git repo 攻击防御（存在的 `HEAD/objects/refs/hooks/config` 只读挂载，不存在的每命令后清扫）；网络域名自动从 `WebFetch(domain:*)` 权限规则提取。`excludedCommands` 被明确定性为"便利特性非安全边界"——真正的安全控制是沙箱权限系统本身。
- **TOCTOU 保守策略**：解析不了的构造（`$HOME` 展开、`~root`、zsh `=cmd`、`<(...)`）不试图正确求值，直接 Ask 交人——与灾难闭集同层，是"不可判定即升级"原则的范例。
- **规则沉淀落盘实证**："don't ask again" 生成 `Bash(git status:*)` 形状规则写入 `.claude/settings.local.json`（gitignored）——交互沉淀规则的工业先例，且通配符模式与 `:*` 前缀语义已对齐（`git *` 同时匹配 `git add` 与裸 `git`）。

### 3.3 学术线

- **CaMeL**（DeepMind，arXiv 2503.18813）：安全来自**确定性执行器 + 数据 provenance 追踪 + 工具调用边界的策略即代码**，明确反对概率检测器；教训两条——策略全靠用户编写是失败模式（"ship sensible defaults"），审批疲劳会被社工利用。
- **Progent**（arXiv 2504.11703）：权限 = 工具名+参数上的符号规则，运行时确定性裁决；LLM 起草策略、SMT 求值器保证"单调收窄"（扩大权限必须人批）。方向参考价值：**策略可由系统自动生成，人只裁决"扩权"**；SMT 全套机制对 shadow 过重，不落地。
- **Design Patterns for Securing LLM Agents**（IBM 等 11 人，2025-06）：危险三角（私有数据 + 不可信内容 + 外传通道）同框即险；缓解模式首推"缩小代理可达面"而非"预判每个动作"。

### 3.4 共同范式

1. **判断权从"预猜命令语义"转移到"执行边界"**：ask 的触发器只剩内核报告的边界事件（越界写/连网/逃逸执行），O(1)、零猜测。
2. **白名单只有两种合法形态**：极小闭集（文件命令/只读集/灾难集）× 作用域限定；或者由审批交互**自动沉淀**，用户零手写。
3. **开放集合语义判定被两家工业实践同时淘汰**（codex 删表退役，CC 收缩到工作区限域小闭集）。

## 4. shadow 重设计方案

### 4.1 目标判定链（bash/ssh 通道，替换现行五级）

```
1. deny 规则（保留，管理面）                                   → Deny
2. 灾难闭集（现 DANGEROUS 14 条，冻结不扩）                     → Ask（工作区内 rm -rf 也在此，沙箱不豁免）
3. 会话 allowlist + 沉淀式持久规则（审批框自动写入）             → Allow
4. 沙箱执行（landlock+seccomp：仅 workspace+tmp 可写、网络禁）：
   a. 内核放行 → 执行完成，全程无 ask                           ← 零穷举的来源
   b. 内核拒绝（EPERM 越界写/连网）→ 边界事件 Ask
      （弹窗说明被挡的具体路径/主机 → 批准 → 逃逸重试）
5. 沙箱不可用降级链（非 Linux / 内核 <5.13 / 用户关闭）：
   越界写 Ask（check_path 静态判定）+ 网络命令 Ask（NETWORK 3 条闭集正则）
   + 其余 Allow —— 诚实降级，不再用白名单制造假绿灯/假红灯
```

`SAFE_PATTERNS` **整体退役**（对齐 codex 删表决定）。写工具面（edit/write/apply_patch）已天然对齐（仅 Deny 拦截），补一条：无沙箱时按 `sandbox.writable` 语义做 `check_path`，越界写 Ask——对齐 CC acceptEdits 的工作区限域语义。

### 4.2 规则的合法来源（回应"不要手写 rules"）

- 审批对话框三选扩展为 **当次 / 本会话 / 总是（写用户级规则）**（codex y/a/p 键位实证，shadow 169 已有会话粒度，补持久粒度）。
- "总是"的沉淀格式 = token 序列前缀（`["git","push"]` 形态）；**首参含破坏性 flag 的命令不提供"总是"选项**（堵 `git push` 沉淀后 `--force` 顺带放行的宽松口子——第一轮审计反向发现的修复顺势落地）。
- deny 规则保留给企业/管理场景，但无人需要写 allow 规则才能正常工作。

### 4.3 零开销论证（约束 4 逐项对账）

| 判定层 | 成本形态 | 量级 |
| --- | --- | --- |
| deny/沉淀规则匹配 | token 序列比较，Vec 线性 | µs |
| 灾难闭集 + 网络识别 | 预编译 regex（14+3 条）+ 一次命令分段 byte scan | µs |
| 沙箱边界判定 | **内核强制，判断成本为零**；landlock ruleset 安装为 exec 一次性开销 | ~0.1–1ms/命令 |
| 被拒绝的方案 | CC auto mode 分类器（每动作一次模型调用）；Progent SMT 全套；任何逐 token 深度解析 | 弃 |

用 ms 级内核开销换掉数秒-无限的人肉审批等待，开销花在了正确的地方。

### 4.4 平台现实与分阶段路线

沙箱 v1 仍 Linux-only（032 边界不变）。多平台红线约束下的诚实形态：

- **P0**：Linux landlock+seccomp 内嵌实现（`sys_landlock_*` syscall，kernel≥5.13 运行时探测）；`SAFE_PATTERNS` 退役 + 新判定链 + 审批三粒度沉淀 + 降级链。landlock 不可用时自动落降级链，绝不假装安全。
- **P1**：macOS Seatbelt（系统内置，CC 同款）；网络域级 allowlist（代理中继，socat 形态）评估后定。
- **P2**：Windows（restricted token / AppContainer）调研立项。

### 4.5 合约影响面

- 007（三层权限模型）需大改：启发式 SAFE 层退役、决策层语义重定义——建议新合约立新模型、007 原地修订保留历史（按三轨判定规程定夺）。
- 波及：035/052/069/074（SAFE/DANGEROUS 语义修复链，测试群需随语义迁移）、042（网络规则保留）、153/169（审批面，加持久粒度）、032（沙箱接 landlock 实现）、034（contract 快照 bump）。
- 现行 Ask 面行为变化需用户定夺的决策点：D1 灾难集保持 Ask 还是升 Deny；D2 沙箱默认开还是 `sandbox.enabled` 继续默认关（CC 默认关+面板引导 / codex 默认 workspace-write 两派）；D3 默认模式词汇（ask/allow/never）是否重映射为 manual/auto-allow 语义。

## 5. 风险与开放问题

- landlock 对命令的透明性：部分工具（如挂载 /dev 操作）在沙箱内必失败，降级链与逃逸重试的覆盖率决定体验；需实测清单（对齐 codex linux-sandbox 测试面）。
- 网络默认禁对包管理类工作流（`cargo`/`npm` 拉依赖）的高频冲击：边界事件弹窗 + 沉淀规则（"本会话允许 crates.io"）是第一版答案；域级 allowlist 在 P1。
- `fork_at`/checkpoint 与逃逸重试的交互（重试在沙箱外写，仍走 tracked_write 备份）需在立约时验证。
- 审批弹窗文案需展示**边界事件的具体对象**（路径/主机），否则用户在盲批——CC "unsandboxed" 标题 + violation 回传是对照基线。
