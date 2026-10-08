spec: task
name: "shadow-159-m4-agents-md-auto-load-wiring"
inherits: project
tags: [m4, feature, instructions, cli, done]
depends:
  - shadow-158-m4-default-system-prompt-baseline
  - shadow-023-project-instruction-files
estimate: 1d
---

## 意图

处置用户 finding（findings.md「记忆和system_prompt」节）：用户级/项目级/模块级
AGENTS.md 能否自动加载。源码实证（2026-08-24）：`InstructionLoader` 库完整——
全局 `~/.shadow/AGENTS.md|CLAUDE.md`、cwd→git root 逐级
`AGENTS.md|CLAUDE.md|.shadow/AGENTS.md`、Global<Project<Workspace 三层、信任
门控、@import 展开越界拒绝、topic/paths 作用域、`prefix_inject` 标记块与
fingerprint 均已实现且有测试——但生产零调用者，CLI 只注入 `[project]
instructions` 配置字符串。本合约把该库接入 158 的组合函数 AGENTS.md 层，
使三层指令文件在生产会话中自动加载。

2026-08-26 原地修订（7086932 评审 7 findings 处置，零新建合约）：符号链接
顶层文档遏制、全局目录解析去 cwd 相对回退、选择器跨平台一致化、非 git
walk 回退明文化、fingerprint 联动的生产边界精确化、预读体积守卫与链聚合
预算。

## 已定决策

- 装配期单点发现（落地形态）：三入口共用 run.rs 的共享装配助手执行发现，
  生产 discover 调用仅此一处（结构守卫钉死）；助手拆两层——
  `discover_project_context`（发现+渲染层文本，返回分类错误）与
  `compose_session_prompt`（纯组合，注册表/日期取自 loop）；global_dir 经
  `apply_project_instructions_with_globals` 参数注入供测试隔离。全局目录
  解析定案（评审修订 + 用户定夺 2026-09-01）：`platform_global_dir()` 返回
  `Option<PathBuf>`——全局层是用户根目录下的 `.shadow`（unix `<HOME>/.shadow` /
  windows `<USERPROFILE>/.shadow`，XDG/APPDATA 不再参与）；家目录变量不可判定时
  **无全局目录**（loader 经
  `without_global` 构造、仅发现链上文档），绝不回退 cwd 相对路径（否则
  项目内 `./shadow/AGENTS.md` 会冒充操作者全局文件、以 Global 层标签绕过
  信任门控注入）；空串环境变量视同未设。发现范围为 git root→cwd 链上的
  三层文档（Global/Project/Workspace），**不向下扫描 cwd 子目录**——模块级
  （子目录）指令文件由 lazy 尾部通道合约（172）承载；非 git 目录 walk 回退
  至文件系统根（祖先链仍注入）为明文保留行为并钉测试，信任门控前置不变。
  trusted 取自配置信任门控既有语义（008/042 `project_trusted`），不新增
  信任判定。发现失败（Io/@import 类/Oversized/DocEscape/ChainOversized）
  降级为**空层 + stderr 可辨警告（点名文件与错误类）**，会话仍以完整基线
  运行——单份坏 markdown 文件不得夺走整个系统提示词
- 注入通道选型（三家对照定案，doc/reference/prompt-mechanisms-comparison.md
  §2/§7 证据）：本层进 system 组合层（pi 形——/root/project/reference/pi/
  packages/coding-agent/src/core/system-prompt.ts `<project_context>` 同型）。
  claude-code 与 codex 均放 user 消息位（CC `prependUserContext` 的
  `<system-reminder>` 元消息 + 免责句；codex `# AGENTS.md instructions` +
  `<INSTRUCTIONS>` fragment），三者都在稳定前缀内、缓存 profile 相同——
  选 pi 形的理由是**可维护性**（单源组合函数+fingerprint 归因），不是缓存。
  codex 的 REPLACEMENT_NOTICE 增量更新通道（AGENTS.md 变化时尾部追加替换
  通知、前缀零破坏，world_state/agents_md.rs:60-77）v1 不做：为低频事件
  多一条前缀位通道不值，shadow 以 fingerprint→rebuild 一次可归因全破
  +下会话快照生效覆盖同一需求
- 注入形态沿用库 `prefix_inject` 的 `<{tier}.md from {路径}>` 标记块并按
  Global → Project → Workspace 保序拼接
<!-- lint-ack: decision-coverage — 由多层并存按层序全量在场场景覆盖 -->
- 同目录互斥去重（评审修订）：loader `directory_docs` 单源选择器——目录内
  AGENTS.md 与 CLAUDE.md 同时存在时仅收集前者（claude-code 兼容语义、避免
  双份注入），`.shadow/AGENTS.md` 位于独立子目录不受互斥约束、与前两者
  并行收集；Global 与 Project 收集走同一选择器。实现走 `read_dir` **精确
  字节名匹配**而非字面名 `exists()` 探测：大小写不敏感文件系统（macOS
  APFS / Windows NTFS 默认）上小写 `agents.md` 不再冒名命中 `AGENTS.md`
  探测、也不压制 CLAUDE.md——三平台同 checkout 同判；悬空符号链接经
  metadata 过滤=缺席（保持 exists 时代缺席语义）
- 文档自身遏制（评审新增）：Project/Workspace 层指令文档本身在读取前
  canonicalize 并要求位于发现边界根内（git 根；非 git 回退文件系统根，
  与 walk 边界及 @import 遏制同一根、单源同形）——与 @import 目标同一
  不变量（提交的符号链接不得把树外文件带进系统提示词），违规返回新分类
  错误 `DocEscape { path }` 点名解析后路径；Global 层豁免——全局目录属
  操作者自有域，dotfiles 式链接合法，且攻击者可写全局目录即等同本机代码
  执行
- 同层多文档注入序（落地形态）：build_set 以 `(tier, source_path 组件深度
  升序)` 排序——浅路径（远者）在前、深路径（近者）在后，越靠近 cwd 的文件
  在系统提示词中位置越靠后、显著性越高，与基线中「深层文件优先」声明一致；
  同深度（同目录自身两文件）经稳定排序保持发现序；topic 并列胜者仍按发现
  近先序解析（023 语义不变）。排序键用路径深度而非路径字典序——后者会把
  `mid/.shadow/AGENTS.md` 排到 `CLAUDE.md` 前（`.` < 字母），专设反字典序
  夹具钉死该回归
- fingerprint 联动缓存（落地形态）：fingerprint 与 changed_vs 承担缓存前缀
  归因——两次 discover 之间文件变化 ⇒ fingerprint 变化且 changed_vs 点名
  变更文件；重组走 `AgentLoop::toolset_changed_rebuild`（062 唯一合法替换
  路径）经 compose_session_prompt 重装，诊断可见性=逐回合 PrefixFingerprint
  的 system_prompt 段随层文本变化（PRD §5.4/§9.3 缓存联动）。v1 生产边界
  明确（评审修订）：**无自动重发现触发器**——discover 仅启动装配期一次，
  该机制就绪供显式重组与后续接线复用；会话内编辑不热重载、下会话快照生效
  （与 REPLACEMENT_NOTICE v1 排除同款理由）；core prompt 模块文档措辞同步
  此边界
- untrusted 项目零读取零注入（loader 既有门控，集成场景钉死且断言与裸装配
  逐字节相等）；@import 越界拒绝维持库语义
- 模块级作用域执行 v1 策略：全部文档带来源路径标记注入，作用域遵守交由基线
  中移植的 codex AGENTS.md spec 规则由模型判断（与 codex 生产形态一致）
<!-- lint-ack: decision-coverage — 由 cwd 子目录模块级文件加载场景覆盖 -->
- 与配置指令层的相对序：由 158 层序钉死——`[project] instructions` 配置层在
  前、AGENTS.md 文件层在后，两层各自独立包裹不合并
- 单文档体积帽（落地形态）：`InstructionError::Oversized { path, size,
  limit }` 分类错误，帽=`MAX_DOC_BYTES`（256KiB）作用于展开后文本（含
  @import 内联与尾换行归一化）、闭边界可过，错误信息点名该文件路径。
  预读守卫（评审新增）：原始文件与 `@import` 目标先经 metadata 字节数
  比对，超帽在**读取前**拒绝并点名被拒目标——拒绝不得先付出全额内存
  分配；展开后闭边界检查维持权威语义，重 frontmatter 型原始超帽文件按
  原始字节数拒收
- 链聚合预算（评审新增）：`MAX_CHAIN_BYTES = 4 × MAX_DOC_BYTES`（1MiB）
  约束合并集全部文档展开文本总量，超限返回新分类错误
  `ChainOversized { total, limit }`、闭边界可过、降级路径与单文件失败
  一致——单文档帽不防深层 monorepo 数十份近帽文档叠出数 MiB 系统提示词
- 测试隔离手段：全局目录经 loader 参数注入而非进程 HOME 直读，集成夹具以
  临时目录作 global_dir（既有 new(cwd, global_dir, trusted) 签名即为此设）

## 边界

### 允许修改
- crates/shadow-instructions/src/**
- crates/shadow-instructions/tests/**
- crates/shadow-cli/src/run.rs
- crates/shadow-cli/Cargo.toml（shadow-instructions 路径依赖接线）
- crates/shadow-core/src/**

### 禁止做
- tier 序与 @import 错误分类不动（additive 收敛）；loader 公开面的其余变更
  仅限本合约明示的评审修复项：`platform_global_dir` 改返回 Option、新增
  `without_global` 构造器与 `DocEscape`/`ChainOversized` 错误变体、选择器
  改精确名匹配
- 不在不可信项目读取任何指令文件（绝对规则）
- 不绕过 compose 的 AGENTS.md 层参数旁路拼串进系统提示词
- 不做 topic/paths 的运行时工具调用拦截（v1 冻结为提示级作用域）

- [2026-10-05 批3c修订 NI-7] `<project-context>` 层渲染随发现面按文档降级（023 修订注为
  权威）：单文档失败只跳过该文档，层保留其余文档——原整层降级为空退役

## 排除范围

- paths frontmatter 的工具调用级强制隔离
- 指令文件热重载（§9.3 全局热加载面另行处理）
- marketplace/远程指令源
- 模块级（cwd 子目录）指令文件的 lazy 尾部注入（172 承载）
- codex 形 REPLACEMENT_NOTICE 增量替换通知通道（前缀零破坏的增量更新，
  v1 以 fingerprint→rebuild 全破一次+快照纪律覆盖）

## 完成条件

### Rule: auto-load — 三层自动加载

场景: 项目根 AGENTS.md 自动进入系统提示词（critical）
  标签: critical
  测试:
    过滤: test_project_agents_md_loaded_into_system_prompt
    层级: 集成
  假设 临时项目树根含含特征句的 AGENTS.md 且项目受信
  当 run 入口装配会话
  那么 系统提示词含该特征句且带 Project 层来源路径标记块

场景: 多层并存按层序全量在场
  测试:
    过滤: test_three_tiers_all_present_in_order
    层级: 集成
  假设 全局、项目根、cwd 工作区三处各有内容可辨的指令文件
  当 装配会话
  那么 三段标记块按 Global → Project → Workspace 序全部出现在系统提示词

场景: cwd 子目录模块级文件加载
  测试:
    过滤: test_workspace_subdir_agents_md_loaded
    层级: 集成
  当 在仓库子目录启动会话且该子目录含 .shadow/AGENTS.md
  那么 该文档以 Workspace 层标记块在场（cwd 到 git root 逐级发现生效）

场景: 不可信项目零读取
  测试:
    过滤: test_untrusted_project_zero_instruction_read
    层级: 集成
  假设 项目树含指令文件但信任门未放行
  当 装配会话
  那么 系统提示词无任何项目指令段落（零读取零注入）

场景: 同目录 AGENTS.md 优先于 CLAUDE.md
  测试:
    过滤: test_agents_md_supersedes_sibling_claude_md
    层级: 单元
  当 同目录同时存在两文件且内容各异
  那么 仅 AGENTS.md 内容被收集、CLAUDE.md 不产生第二份段落

场景: @import 展开与越界拒绝随接线生效
  测试:
    过滤: test_import_expansion_and_escape_rejection_wired
    层级: 单元
  当 指令文件分别引用合法相对文档与越出根的文档
  那么 前者展开内联、后者返回分类错误且装配失败信息可辨

场景: 符号链接越界文档被拒且根内链接存活
  测试:
    过滤: test_symlinked_doc_escape_rejected
    层级: 单元
  当 落盘项目链上的指令文档是指向树外文件的符号链接而另一链接指向根内文件
  那么 前者返回 DocEscape 点名解析路径、后者内容正常进入注入前缀

场景: 家目录不可判定时链照常加载零全局读取
  测试:
    过滤: test_without_global_discovery_skips_only_global
    层级: 单元
  当 loader 以 without_global 构造且落盘存在形似全局目录的文件
  那么 链上文档正常收集且全局段缺席

场景: 小写同名文件不冒名不压制
  测试:
    过滤: test_lowercase_sibling_never_matches_selector
    层级: 单元
  当 落盘目录内存在小写 agents.md 与 CLAUDE.md
  那么 小写文件不入集且 CLAUDE.md 正常收集（大小写不敏感文件系统同判）

场景: 非 git 目录祖先链注入
  测试:
    过滤: test_non_git_ancestors_injected
    层级: 集成
  当 无 git 标记的祖先目录 AGENTS.md 落盘且 cwd 在其更深子目录
  那么 祖先文档以 Project 层标记块在场（fs 根回退为明文行为）

场景: 无全局目录装配保持基线加链
  测试:
    过滤: test_no_global_dir_assembly_keeps_chain
    层级: 集成
  当 共享装配助手收到 None 全局目录参数
  那么 系统提示词含链上文档且无任何 global 标记块、基线完整在场

### Rule: cache-linkage — fingerprint 与守卫

场景: fingerprint 变化触发系统提示词重建
  测试:
    过滤: test_fingerprint_change_triggers_rebuild
    层级: 单元
  当 两次 discover 之间修改指令文件
  那么 fingerprint 变化且重建路径以新内容重组系统提示词（诊断记录可见变更）

场景: 超帽单文档拒绝
  测试:
    过滤: test_oversized_instruction_doc_rejected
    层级: 单元
  当 单个指令文件展开后超过 256KiB 帽
  那么 discover 返回分类错误且错误信息点名该文件路径

场景: 巨型原始文件读取前拒绝
  测试:
    过滤: test_raw_oversize_rejected_before_read
    层级: 单元
  当 落盘原始文件字节超帽但展开后远小于帽（重 frontmatter 形态）
  那么 仍按 Oversized 拒绝且 size 为原始字节数（读取未发生语义）

场景: 链聚合超预算拒绝
  测试:
    过滤: test_chain_aggregate_cap_rejected
    层级: 单元
  当 多份各自低于单文档帽的落盘文档合计超过 1MiB 链帽
  那么 discover 返回 ChainOversized 点名总量与限额、闭边界合计可过

场景: 同层两级文件注入序
  测试:
    过滤: test_same_tier_docs_ordered_root_to_cwd
    层级: 集成
  假设 项目根与其子目录各含一份 Project 层指令文件且内容可辨
  当 装配会话
  那么 根文件标记块出现在子目录文件之前（近者靠后显著）

场景: 装配单点结构守卫
  测试:
    过滤: test_single_discovery_assembly_structural
    层级: 守卫
  假设 shadow-cli 与 shadow-core 生产段源码
  当 扫描 InstructionLoader 使用形态
  那么 生产 discover 调用仅存在于共享装配助手一处（三入口不得各自私接）
