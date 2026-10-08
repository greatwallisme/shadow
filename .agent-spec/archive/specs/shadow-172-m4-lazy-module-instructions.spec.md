spec: task
name: "shadow-172-m4-lazy-module-instructions"
inherits: project
tags: [m4, feature, instructions, core, cache, done]
depends:
  - shadow-159-m4-agents-md-auto-load-wiring
estimate: 2d
---

## 意图

处置感知空洞（doc/reference/prompt-mechanisms-comparison.md §3 取证）：
159 的 eager 发现范围是 git root→cwd 链，cwd 之下的模块级指令文件（如
shadow 仓库 26 个 crate 各自的 CLAUDE.md）对模型不可见——agent read 某个
crate 的源码时，该 crate 的工程纪律进不了上下文。claude-code 有完整 lazy
机制实证（FileReadTool 触发 → 下一回合目录链收集 → 尾部 `<system-reminder>`
注入 → 非逐出去重 → 压缩清空），本合约移植该形态：read 工具命中 cwd 子
目录文件时，下一回合把该目录链上的指令文件以尾部追加消息注入，前缀零
破坏。这是三层上下文结构的第三层（尾部追加通道）的第一个生产消费者，
173 的压缩 verbatim 保留与 174 的 todo 提醒共用同一通道形态。

## 已定决策

- 触发点：read 工具成功读取路径位于 cwd 严格子目录的文件时，将该绝对
  路径加入会话级 trigger 集合（CC FileReadTool.ts:833/855/1028 同构）；
  read 之外的工具（grep/glob/edit）不触发（v1 收窄，CC 亦以 read 为
  主通道）
<!-- lint-ack: observable-decision-coverage — 由 read 触发与同回合尾部注入场景覆盖 -->
- 目录链收集：下一回合开始时对 trigger 集合逐路径执行——自被读文件所在
  目录逐级向上至 cwd（不含 cwd 本身，cwd 及以上属 159 eager 范围）收集
  AGENTS.md/CLAUDE.md（同目录并存仅取 AGENTS.md，159 同规则）；链上目录
  顺序为近 cwd 者先（由外向内注入，与 eager 层序一致性无关——本通道各
  条目独立成消息）
<!-- lint-ack: decision-coverage — 由目录链逐级收集场景覆盖 -->
- 注入形态（CC messages.ts:3782-3788 原文形态移植）：每个命中文件产生
  一条独立 user 位系统提醒消息，追加在当回合对话流尾部：
  `<system-reminder>\nContents of {绝对路径}:\n\n{文件全文}\n</system-reminder>`
  ；文件体积帽 256KiB（159 单文档帽同值），超帽文件跳过注入并诊断警告。
  （[2026-09-25 评审修订 AG-10/D6] `{文件全文}` 注入前过受信内容清洗单源
  `sanitize_trusted_content`（strip_invisible + 尖括号中和，不打数据边界包；
  原正文 verbatim 注入可伪造 `</system-reminder>` 提前闭合——头部路径
  `display_safe_path` 本就有同款清洗，正文补齐同面；分类见 033 2026-09-25 修订；
  信任门不变：未受信项目零读零注入照旧）
<!-- lint-ack: observable-decision-coverage — 由尾部注入消息形态场景与下方正文清洗场景覆盖 -->
- 去重纪律：会话级非逐出已注入集合（绝对路径键）；已在集合中的文件后续
  trigger 不再注入（CC attachments.ts:1821-1834 亲证曾因 LRU 逐出导致
  重复注入的回归，本合约以结构守卫钉死非逐出语义）；trigger 集合消费
  即清（每回合收集后清空，CC :2292 同构）
<!-- lint-ack: decision-coverage — 由重复读取零重复注入场景覆盖 -->
- 缓存语义：尾部追加消息不触碰已发送前缀（system 层与既有对话流字节
  不变）；注入消息作为正常 user 消息参与后续请求与计费；wire_prefix
  指纹不因尾部注入变化（conversation_tail_hash 覆盖消息尾属既有语义）
<!-- lint-ack: decision-coverage — 由尾部注入前缀零破坏场景覆盖 -->
- 压缩交互：压缩回合清空已注入集合（CC compact.ts:526 同构）——压缩后
  re-read 同目录文件会重新注入一次（摘要不含尾部注入内容，重复一次
  换状态正确，CC 接受同一代价）；173 的 verbatim 保留区不包含本通道消息
- 信任门控：lazy 发现复用 159 既有 trusted 判定——untrusted 项目 read
  子目录文件不触发任何注入（零读取零注入，绝对规则）
<!-- lint-ack: observable-decision-coverage — 由不可信项目零触发场景覆盖 -->
- 三入口同点：run/interactive/rpc 的回合驱动路径统一接入（shadow-core
  回合边界单点实现，三入口零各自接线）
- 路径规范化（评审修复定案）：触发判定前 cwd 与 read 目标均经
  canonicalize（159 同形 unwrap_or 回退，解析失败不触发）——`..`/symlink
  词法形态不得欺骗 starts_with 门；dedup 集键随 canonical 形态统一，
  `mod/a.rs` 与 `./mod/a.rs` 不产生双键；collect 侧每链级再锚定 canonical
  cwd，cwd 之上层级零贡献（防御纵深）
<!-- lint-ack: decision-coverage — 由 dotslash 规范化单键与逃逸路径端到端两场景覆盖 -->
- 信任结构承载（2026-09-23 修订，023 审计 IN-8 清偿）：信任位由 `LazyTracker`
  自身携带——`Default` 构造即未武装、`collect` 结构性恒空（绝对规则下沉进
  crate，装配门不再是唯一防线），生产装配经 `LazyTracker::trusted()`；
  cli 侧另有文本结构守卫测试钉「`enable_lazy_instructions` 只出现在
  `if trusted` 块内、生产段无 `LazyTracker::default()`」
<!-- lint-ack: observable-decision-coverage — 由默认构造惰性与 cli 装配守卫场景覆盖 -->
- 写入断链（2026-09-23 修订，023 审计 IN-7 清偿）：`write`/`edit` 成功落盘的
  文件，其所在目录会话级记入 written 集——指令文件按其**所在目录**判定永不注入
  （外部内容不得借模型落盘后以高信任 system-reminder 框架回流，与 160 的
  MEM-2 同族防御）。2026-09-23 评审修订：判定逐文件所在目录而非链级目录——
  `dir/.shadow/AGENTS.md` 的判定目录是 `dir/.shadow`，模型写入该指令文件自身即被
  抑制，而模型写 `dir` 不吞操作者的 `.shadow` 旁文件；跳过 denial 会话级一次
  （抑制随目录内后续读取反复再触发，同一条 skip 逐回合重发是噪声非可观测）。
  跳过上浮为 `LazyInstructionSkipped` 事件（denial 注明规则）；操作者手写文件
  不受影响（本面只见工具调用）；压缩清 injected 不清 written 与 denied
  （摘要不含尾部内容不等于文件被「反写」）；跨会话不持久
  （新会话可重新注入既有文件，待需求实证再收紧）
<!-- lint-ack: decision-coverage — 由写入断链集成与单元场景覆盖 -->
- 头部显示面清洗（2026-09-23 修订）：reminder 头部的绝对路径为显示面——
  控制字符剥除、不可见/bidi 剥除、尖括号中性化（160 渲染面同形，
  单源 `shadow_sanitize`），怪目录名不得伪造头部行或标签形态；
  dedup 集键与事件 payload 保持原路径不变
<!-- lint-ack: observable-decision-coverage — 由头部路径清洗场景覆盖 -->
- wire 交替合规（评审修复定案）：尾部注入合法产生相邻 plain user 消息，
  anthropic 适配器 map_messages 将连续 plain user 消息合并为单 user 多
  text 块（消息序与内容逐字保留）——Messages API `roles must alternate`
  400 在 adapter 层根除，且零前缀字节变动（store 层不动已发送历史）
<!-- lint-ack: observable-decision-coverage — 由相邻 user 合并 wire 场景覆盖 -->
- 事件持久化（评审修复定案）：每次注入产 `LazyInstructionInjected{path,
  content}` 事件、每次跳过产 `LazyInstructionSkipped{path,reason}` 事件
  （shadow-protocol 词汇表扩展，TUI 渲染/audit 投影/rollout scrub 三消费
  面同步接线）；resume 重建：reconstruct_messages 以事件 content 逐字节
  重放 reminder 消息 + seed_lazy_injected_from_events 以最后一次 Compaction
  之后的注入路径重建 dedup 集——恢复后前缀字节与退出时全等、已注入文件
  不重复注入
<!-- lint-ack: decision-coverage — 由注入事件与 resume 去重两场景覆盖 -->
- TUI 注入提示形态（2026-09-01 用户定夺原地修订 + 同日评审修复，CC 对齐）：
  注入提示挂时间线上**读取目标位于被加载模块目录之内**的最近 read 卡
  （缩进 `⎿ Loaded <path>` 结果行）而非独立 notice 行——「哪次读取触发了
  哪份模块文档」在同一卡片上可见；评审修复定案：裸「最近 read 卡」会把
  `Loaded` 行钉到其他模块的后读卡（同回合多 read 即触发），归因改按目录
  匹配（`starts_with` 目录语义，前缀近似名不命中）；无匹配卡时降级独立
  notice（事实不丢）。skip 警告形态不变（151 决策段同步）
<!-- lint-ack: decision-coverage — 由 test_lazy_load_attaches_to_read_card 与 test_lazy_load_never_attaches_to_unrelated_module_card 覆盖（挂在 151 场景清单） -->
- 跳过诊断上浮（评审修复定案）：denials 经 take_denials 消费即清，注入
  点单回合截帽 10 条以事件上浮——「超帽/不可读/非常规文件跳过并诊断」
  在操作者可见面兑现（160 同形纪律）
- 收集有界与阻塞纪律（评审修复定案）：单回合收集聚合帽 = MAX_CHAIN_BYTES
  （1MiB，159 链帽同值，先查后读形）——链深×文件数的尾部增长结构性有界
  （与 dedup 集非逐出语义正交：集无帽，回合注入量有帽）；collect/read
  全程 spawn_blocking（052 纪律）；非常规文件（FIFO/目录）拒绝读取记
  denial（052 特殊文件教训在收集面的钉死）
- 路径解析单源（评审修复定案）：触发门判定所用 resolve 与工具层
  resolve_path 单源（tooling pub(crate) 化）——「判定 read 实际读的路径」
  不由复制体承载

- 跳过诊断去重全臂统一（2026-10-05 批3c修订，第三方复审 NI-4）：lazy 收集的跳过诊断
  （model-written 臂/链聚合超帽臂/读取失败臂）统一走同一次-每会话去重集——同一文档同一
  原因不再每回合重复上浮（原只 model-written 臂去重）

- [172 修订 2026-10-07 批4c2]（第三方复审 instructions NI-6）
  `LazyInstructionSkipped` 的 `path`/`reason` 语义归真：`path` 载裸路径、
  `reason` 载跳过成因短词（model-written directory / chain aggregate over
  cap / not a regular file / unreadable 等），不再把整句人类可读 denial 串
  塞进 path 字段；TUI 渲染 `skipped ({reason}): {path}` 单次携带路径。

## 边界

### 允许修改
- crates/shadow-core/src/tooling/**
- crates/shadow-core/src/agent/**
- crates/shadow-core/src/context/**
- crates/shadow-instructions/src/**
- crates/shadow-cli/src/run.rs
- crates/shadow-cli/src/rpc.rs
- crates/shadow-cli/src/interactive.rs
- crates/shadow-protocol/src/event.rs（新增两 lazy 事件变体 + type_name +
  is_audit_event 单源扩展）
- crates/shadow-provider/src/anthropic/**（map_messages 相邻 plain user
  合并——wire 交替合规）
- crates/shadow-tui/src/render/**（两 lazy 事件渲染臂）
- crates/shadow-audit/src/lib.rs（LazyInstructionInjected 投影臂）
- crates/shadow-rollout/src/store.rs（两 lazy 事件 redact 臂）

### 禁止做
- 不把 lazy 注入内容拼进 system 前缀（那是全破前缀的通道，本合约价值
  恰在于零破坏）
- 不引入 LRU/容量上限到已注入集合（非逐出是硬语义，CC 回归教训；单回合
  收集聚合帽是回合注入量的界，不是集合的界——两者不得混同）
- 不可信项目不得读取任何指令文件（绝对规则）
- 不做 grep/glob/edit 触发（v1 只 read）
- 不做 CC 形条件规则（globs/ifCond frontmatter）与 IDE 打开文件触发
- 不在 store 层改写/插入已发送历史来修交替（合并只发生在 anthropic
  adapter 的 wire 映射层；112 gap-filler 语义不动）

场景: 超帽与读取失败诊断去重
  测试:
    过滤: test_lazy_skip_diagnostics_deduped_across_arms
    层级: 单元
  假设 一文档因链超帽被跳过
  当 后续回合再次触发收集
  那么 该文档诊断仅首次上浮（三臂同去重纪律）

## 排除范围

- @import 展开在 lazy 通道的适用性（v1 注入原文，展开语义待需求实证）
- 多文件批量 read 的单回合合并注入（每文件独立消息，合并形态待评估）
- topic/paths 作用域元数据消费
- 子代理会话内的 lazy 注入（子代理边界 148 不动）

## 完成条件

### Rule: lazy-inject — 触发与注入

场景: read 子目录文件触发下一回合注入（critical）
  标签: critical
  测试:
    过滤: test_read_subdir_triggers_next_turn_injection
    层级: 集成
  假设 cwd 下 crates/demo/ 含 AGENTS.md 且项目受信
  当 模型 read crates/demo/src/lib.rs 后驱动下一回合
  那么 该回合请求的消息尾部含 `<system-reminder>` 包裹的
  Contents of {crates/demo/AGENTS.md 绝对路径} 全文消息

场景: 目录链逐级收集
  测试:
    过滤: test_directory_chain_collected_per_level
    层级: 单元
  假设 crates/demo/ 与 crates/demo/src/ 各含指令文件且被读文件在
  crates/demo/src/
  当 收集执行
  那么 两个文件各产生一条注入消息且 crates/demo/ 的消息在
  crates/demo/src/ 之前（近 cwd 者先）

场景: 同目录 AGENTS.md 优先
  测试:
    过滤: test_lazy_same_dir_agents_md_preferred
    层级: 单元
  假设 某子目录同时含 AGENTS.md 与 CLAUDE.md
  当 收集执行
  那么 仅 AGENTS.md 被注入

场景: cwd 与链上已 eager 文件零重复
  测试:
    过滤: test_lazy_never_duplicates_eager_layers
    层级: 集成
  假设 159 已将 git root→cwd 链文件注入 system 层
  当 read 链上目录内文件（如 git root 直属文件）
  那么 无任何 lazy 注入发生（链上内容已在 eager 层，cwd 本身不触发）

### Rule: dedup-and-cache — 去重与缓存零破坏

场景: 重复读取零重复注入（critical）
  标签: critical
  测试:
    过滤: test_repeated_read_no_duplicate_injection
    层级: 集成
  假设 crates/demo/AGENTS.md 已被 lazy 注入过一次
  当 再次 read crates/demo/ 另一文件并驱动下一回合
  那么 无第二条该文件注入消息（非逐出去重集命中）

场景: 尾部注入前缀零破坏
  测试:
    过滤: test_tail_injection_prefix_unchanged
    层级: 集成
  当 lazy 注入发生的回合与未发生的相邻回合对比 wire_prefix
  那么 system 指纹与既有对话前缀字节完全一致（仅消息尾追加）

场景: 指令正文注入前受信清洗（2026-09-25 修订）
  测试:
    过滤: test_lazy_doc_body_sanitized_before_injection
    层级: 单元
  假设 指令文件全文含伪造 `</system-reminder>` 与不可见字符（受信项目门内）
  当 reminder 消息构造
  那么 正文不可见字符被剥离、伪造闭合标签被中和，包裹结构完整且不打数据边界
    标记（清洗不包裹，分类见 033 2026-09-25 修订；头部路径清洗照旧）

场景: 去重集非逐出结构守卫
  测试:
    过滤: test_dedup_set_non_evicting_structural
    层级: 守卫
  假设 shadow-core 生产段源码
  当 扫描已注入集合定义
  那么 无 LRU/容量上限/逐出逻辑存在于该集合（纯增长集）

场景: 压缩清空去重集
  测试:
    过滤: test_compaction_clears_dedup_set
    层级: 集成
  假设 crates/demo/AGENTS.md 已注入且随后压缩发生
  当 压缩后 re-read crates/demo/ 文件并驱动下一回合
  那么 该文件重新注入一次（集合已清空）且压缩摘要不含此前注入内容

### Rule: gates — 信任门控与错误路径

场景: 不可信项目零触发（critical）
  标签: critical
  测试:
    过滤: test_untrusted_project_zero_lazy_injection
    层级: 集成
  假设 项目不受信且子目录含指令文件
  当 read 子目录文件并驱动多回合
  那么 全程无任何 lazy 注入消息（零读取零注入）

场景: 超帽文件跳过带诊断
  测试:
    过滤: test_oversized_file_skipped_with_warning
    层级: 单元
  假设 fixture 临时目录写入超 256KiB 的指令文件（真实大文件落盘）
  当 收集执行
  那么 该文件不注入、无失败上抛、诊断记录含该文件路径

场景: 指令文件读取失败跳过
  测试:
    过滤: test_unreadable_file_skipped_not_fatal
    层级: 单元
  假设 fixture 临时目录树中某链上指令文件在触发后、收集前被删除
  当 收集执行
  那么 已消失文件跳过、其余文件照常注入、回合不失败
  （真实文件系统边界：tempdir unlink 制造消失，非 mock 拦截）

### Rule: revision-2026-09-23 — 断链、信任结构承载与头部显示面

场景: 模型落盘目录断链（集成）
  测试:
    过滤: test_model_written_directory_never_injects
    层级: 集成
  假设 `write` 落盘 mod/other.rs 后 `read` 同目录另一文件
  当 驱动多回合
  那么 mod/AGENTS.md 永不注入且 `LazyInstructionSkipped` 事件上浮（denial 注明规则）

场景: 写入目录跳过带诊断（单元）
  测试:
    过滤: test_model_written_directory_skips_injection
    层级: 单元
  假设 written 集含 mod 目录而触发链含其与未落盘的上级
  当 收集执行
  那么 仅未落盘层级注入且 denial 记录被跳文件

场景: shadow 子目录断链
  测试:
    过滤: test_model_written_shadow_subdir_instruction_suppressed
    层级: 单元
  假设 模型写入 mod/.shadow/AGENTS.md 后读取 mod 内文件
  当 收集执行
  那么 该指令文件不注入且 denial 注明规则（判定目录是 mod/.shadow 而非链级 mod）

场景: 断链 denial 会话一次
  测试:
    过滤: test_model_written_denial_surfaces_once_per_session
    层级: 单元
  假设 written 目录内两次读取分属两回合
  当 各回合收集执行
  那么 仅首次上发 denial，次回合不再重发同一条 skip

场景: 默认构造结构性惰性
  测试:
    过滤: test_default_tracker_is_structurally_inert
    层级: 单元
  假设 `LazyTracker` 以 `Default` 构造且存在活跃 trigger
  当 收集执行
  那么 恒空（信任位未武装即零读取）

场景: 头部路径显示面清洗
  测试:
    过滤: test_reminder_header_path_flattened
    层级: 单元
  假设 指令文件路径含控制字符与尖括号
  当 渲染 reminder 头部
  那么 显示面被扁平化中性化而 dedup 键保持原路径

场景: cli 装配结构守卫
  测试:
    过滤: test_lazy_channel_armed_only_inside_trust_gate
    层级: 集成
  假设 审查 run.rs 生产段文本
  当 结构守卫执行
  那么 `enable_lazy_instructions` 只在 `if trusted` 块内且无 `Default` 装配

### Rule: review-fixes — 评审修复定案（2026-08-27 七 findings 处置）

场景: dotslash 与多形态路径单 dedup 键
  测试:
    过滤: test_dotslash_and_dots_trigger_paths_normalize_to_one_dedup_key
    层级: 单元
  假设 mod/ 目录含 AGENTS.md 且触发路径以 canonical 形态进入 trigger 集
  当 同目录两个不同文件的触发被收集
  那么 仅一条注入消息且 dedup 集恰一键（canonical 入 canonical 去重）

场景: 逃逸路径端到端不触发（hermetic 形态）
  <!-- lint-ack: external-io-error-strength — 该场景即 fixture 临时目录真实文件系统边界（tempdir 子目录 cwd + 真实 read 工具执行），非 mock 拦截；lint 对步骤文字的 IO 形态推断在此误判 -->
  测试:
    过滤: test_dotdot_read_path_never_arms_above_cwd
    层级: 集成
  假设 会话 cwd 为 tempdir 子目录、escape 目标与 AGENTS.md 位于 tempdir
  根（cwd 之上）且 read 参数含 a/.././../outside.rs
  当 read 成功执行并驱动下一回合
  那么 零触发零注入（canonicalize 后 starts_with 门拒绝），cwd 之上文件
  从未被读取

场景: 链上级再锚定零贡献
  测试:
    过滤: test_chain_levels_above_cwd_contribute_nothing
    层级: 单元
  假设 非规范 trigger（词法链越出 cwd）进入收集
  当 收集执行
  那么 零注入（每链级 starts_with canonical cwd 再锚定，防御纵深）

场景: 相邻 plain user 合法上 wire（critical）
  标签: critical
  测试:
    包: shadow-provider
    过滤: test_consecutive_plain_user_messages_merge_into_single_user_message
    层级: 单元
  假设 消息流为 [user prompt, user reminder]（尾部注入产生的相邻 plain
  user）且 provider 为 anthropic
  当 build_body 映射执行
  那么 连续 user 合并为单 user 消息多 text 块（顺序与内容逐字保留），
  wire 上无任何相邻 user 对（Messages API 400 根除）

场景: user run 与 tool result 保序
  测试:
    包: shadow-provider
    过滤: test_user_run_order_preserved_around_tool_result
    层级: 单元
  假设 消息流含 [user, assistant(tool_use), tool result]
  当 build_body 映射执行
  那么 合并 user 消息位于 tool_result 消息之前（顺序不因合并漂移）

场景: 注入产事件且跳过上浮（critical）
  标签: critical
  测试:
    过滤: test_lazy_injection_emits_events_and_survives_resume_shape
    层级: 集成
  假设 read 回合命中正常目录与超帽目录各一
  当 下一回合注入执行
  那么 恰一条 LazyInstructionInjected 事件（content 与 store 内 reminder
  逐字节相同）+ 恰一条 LazyInstructionSkipped 事件（超帽文件），
  read 回合自身零注入事件

场景: resume 重建 dedup 集
  测试:
    过滤: test_seed_lazy_injected_from_events_resumes_dedup
    层级: 集成
  假设 会话曾注入 mod/AGENTS.md 且以其事件流 seed 新 loop
  当 恢复会话再次 read mod/ 并驱动下一回合
  那么 零新注入（seed 集命中，无重复 reminder）

场景: 单回合收集聚合帽
  测试:
    过滤: test_chain_aggregate_cap_bounds_one_turn
    层级: 单元
  假设 八个目录各含 200KiB 指令文件（总计 1.6MiB > 1MiB 帽）
  当 单回合收集执行
  那么 恰六条注入（先查后读边界语义）且余下目录各记 aggregate denial

场景: 非常规文件拒绝读取
  测试:
    过滤: test_non_regular_file_skipped
    层级: 单元
  假设 某目录的 CLAUDE.md 是目录非常规文件
  当 收集执行
  那么 仅常规文件注入，目录形态记 not a regular file denial（FIFO 挂死
  在收集面根除）

场景: denials 消费即清
  测试:
    过滤: test_take_denials_consumes_log
    层级: 单元
  假设 收集产生一条超帽 denial
  当 take_denials 调用两次
  那么 第一次返回该条、第二次为空（跳过恰上浮一次）

场景: seed 集跨 tracker 恢复
  测试:
    过滤: test_seed_injected_restores_dedup_set
    层级: 单元
  假设 新 tracker 以已注入路径 seed
  当 同目录另一文件触发收集
  那么 零注入（seed 集即 dedup 集）
