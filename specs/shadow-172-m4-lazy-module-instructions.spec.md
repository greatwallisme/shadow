spec: task
name: "shadow-172-m4-lazy-module-instructions"
inherits: project
tags: [m4, feature, instructions, core, cache]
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
  ；文件体积帽 256KiB（159 单文档帽同值），超帽文件跳过注入并诊断警告
<!-- lint-ack: observable-decision-coverage — 由尾部注入消息形态场景覆盖 -->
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

## 边界

### 允许修改
- crates/shadow-core/src/tooling/**
- crates/shadow-core/src/agent/**
- crates/shadow-core/src/context/**
- crates/shadow-instructions/src/**
- crates/shadow-cli/src/run.rs
- crates/shadow-cli/src/rpc.rs
- crates/shadow-cli/src/interactive.rs

### 禁止做
- 不把 lazy 注入内容拼进 system 前缀（那是全破前缀的通道，本合约价值
  恰在于零破坏）
- 不引入 LRU/容量上限到已注入集合（非逐出是硬语义，CC 回归教训）
- 不可信项目不得读取任何指令文件（绝对规则）
- 不做 grep/glob/edit 触发（v1 只 read）
- 不做 CC 形条件规则（globs/ifCond frontmatter）与 IDE 打开文件触发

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
