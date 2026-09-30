spec: task
name: "写前必读：文件新鲜度台账 + 执法门 + 变更提醒（CC 对齐）"
inherits: project
tags: [tools, freshness, cc-parity, safety]
depends: [shadow-204-lsp-diagnostics-wiring, shadow-224-tui-queued-steering-injection]
estimate: 2d
---

## 意图

shadow 的 `edit` / `write` / `apply_patch` 目前权限门过后直接改盘：已存在文件覆盖无需先读，
用户或 linter 的并发修改被静默覆盖（crates/shadow-core/src/tooling/mod.rs EditTool:1868 /
WriteTool:1976 / ApplyPatchTool:2045，零台账零 mtime 检查）。CC 的对齐机制已取证
（参考仓 tool-registry/src/fileStateCache.ts、FileEditTool.ts:275-311、
agent/attachments.ts:2164）：会话级文件读取台账 + 写前双道门 + 回合头变更提醒 +
工具描述必读指令。本合约把这套纪律落地为 shadow 的 225 号合约：模型必须先读才能改，
文件被外部改动后模型被主动告知且改动不被回滚。

## 已定决策

- 台账单源：`ReadStateTracker`，条目含 `hash` 与按帽全文（每文件 256KB、总量 4MB LRU，
  超帽退化为 hash-only 条目——执法门完整，提醒无片段）；条目 timestamp 记读取时刻观察的
  文件 mtime（毫秒），非墙钟；台账为会话内存态，不持久化到会话 JSONL（resume 后空台账
  = 全部要求重读，CC 同形）
- 执法面（edit / write / apply_patch 三工具）：文件存在时——台账无条目 → 工具返回错误
  "File has not been read yet"；盘面 mtime 晚于条目 → 盘面 `hash` 与条目相等则放行
  （mtime 假阳性消解，CC FileEditTool.ts:290-310 同形），否则返回错误 "File has been
  modified since read"；目标不存在（ENOENT）→ write 放行（新建无需先读），edit /
  apply_patch 保持既有文件不存在错误面；执法检查与写盘之间无外部写方可插入的中介窗口
  （同闭包内完成，TOCTOU 零缝）；拒绝表现为工具错误结果，不阻断回合、不静默改写盘面
- 写后自更新：三工具写盘成功后台账条目更新为新内容 + 写后 mtime + `source=Write` +
  读取窗清空 → 同文件连续编辑不需要重读（CC FileEditTool.ts:520 同形）
- Read 去重短桩：同 offset/limit 重读且 mtime 相等且条目 source 为 Read → 返回
  "File unchanged since last read" 短桩不重发全文（CC FileReadTool.ts:525-570 同形；
  写后条目不参与去重，防指回编辑前内容）
- 变更提醒：外部改动在回合请求组装时注入 `FileChangeNotice`——扫台账全量观察条目
  （读取窗为空的条目；编辑后条目同样参与，CC 的 Edit 留 offset=undefined 且不退出
  changed-files 扫描。2026-09-30 实机修订：初版只扫 Read 条目令「模型编辑过的文件被
  外部改动」失明，实机取证抓出后归真），盘面 mtime 晚于条目 → 读盘比对 `hash`，
  相等仅刷新条目（touched-not-modified 不注入），不等则注入 CC 对齐文本 "was
  modified, either by the user or by a linter" + 行号片段（similar 行级 hunk、上下文
  8 行、字节帽截断尾注；hash-only 条目只通知无片段）；注入后台账条目刷新且 source
  保持（drain-once）；文件已删除（ENOENT）→ 从台账驱逐且不注入（CC 仅 ENOENT 驱逐
  纪律，PR #18525）
- 注入事件词汇：新增专属 `FileChangeNotice` EventKind（携 path 与 notice 文本），走
  emit_tail_injection 家族仪式（消息入史 + 快照重发布 + 无 hook 发射面），不复用
  UserPrompt 词汇（避免 224 评审 F-1 的隐藏面孔类缺陷）；wire 协议版本 bump，渲染面补齐
- 提示词面：edit 描述追加必读句（含 "conversation before editing"），write 描述追加
  必读句（含 "you MUST use the `read` tool first"），CC FileEditTool/prompt.ts:4-6 /
  FileWriteTool/prompt.ts:7-9 同形，工具名小写化
- 子代理：`child_context_for` 快照克隆台账（clone-on-fork，CC runAgent.ts:358 同形）——
  子代理编辑更新自己的副本，父代理不感知；父下次写同一文件被 mtime 门拒绝并重读
  （fork 隔离的方向性：宁可多读，不可盲写）
- 装配纪律：`with_read_state` 装配五生产面必装（shadow-cli interactive / run / serve /
  rpc 与 shadow-sdk harness）；ToolContext 字段 Option 形状，未装配（None）为显式构造
  旁路（同 file_history / lsp_edit 先例，193 形状），结构守卫钉五面
- fork 处置：`/clear` `/compact` `/resume` 清空台账（新会话语境旧读取记录失效，CC
  compact clear 同形）；`/rewind` 不清（回滚写盘改变 mtime，门自然强制重读）
- bash 不拦（CC 同形：shell 自由写，靠变更提醒 + 下次写门兜底）；ssh 工具（远端文件）
  不入台账

## 边界

### Allowed Changes
- crates/shadow-core/src/tools/**
- crates/shadow-core/src/tooling/mod.rs
- crates/shadow-core/src/agent/turn.rs
- crates/shadow-core/src/subagent/mod.rs
- crates/shadow-protocol/src/**
- crates/shadow-tui/src/**
- crates/shadow-cli/src/**
- crates/shadow-sdk/src/**
- Cargo.toml（新增 similar 依赖，cargo cache 已有 3.1.1）
- CLAUDE.md（测试计数同步）
- crates/shadow-contract/src/**（wire 快照面若版本冻结牵连）

### Forbidden
- 不拦 bash / ssh 写文件
- 不修改 FileHistory（193 备份引擎语义与存储不动；两者并存不混用）
- 不引入 SQLite / 向量检索 / Responses API（项目红线）
- 台账不持久化到会话 JSONL（会话内存态）
- 不改 gate_permission 权限门的前置位置（执法门在权限门之后）

## 排除范围

- isPartialView 半读标记（shadow 无 instructions 内容改写注入面，无对应宿主）
- 图片文件的新鲜度跟踪与图片变更提醒（read 图片分支不入台账）
- NotebookEdit 对应物（shadow 无该工具）
- Read 去重的 killswitch 配置面（CC tengu_read_dedup_killswitch 为平台开关，shadow
  无此配置层）

## 完成条件

场景: 未读已存在文件的 edit 被拒（critical）
  标签: critical
  测试: test_edit_requires_prior_read
  假设 装配了台账的 ToolContext 且目标文件已存在但从未被 read
  当 edit 工具对该文件执行替换
  那么 工具返回错误且错误文本含 File has not been read yet
  并且 文件内容未被修改

场景: 读后编辑放行
  测试: test_edit_after_read_succeeds
  假设 装配了台账的 ToolContext 且 read 已记录目标文件
  当 edit 工具对该文件执行唯一匹配替换
  那么 工具成功且盘面内容变为替换后文本

场景: 外部修改后编辑被拒
  测试: test_edit_rejects_externally_modified
  假设 read 已记录目标文件
  当 外部写方改写该文件内容后 edit 执行替换
  那么 工具返回错误且错误文本含 File has been modified since read
  并且 文件内容保持外部写方的内容（未被覆盖）

场景: mtime 推进但内容未变时放行
  测试: test_unchanged_content_passes_stale_mtime
  假设 read 已记录目标文件
  当 盘面 mtime 被推进到晚于条目且内容与条目 hash 相等时 edit 执行替换
  那么 工具成功

场景: 连续编辑不需重读
  测试: test_consecutive_edits_without_reread
  假设 read 已记录目标文件
  当 edit 成功后立即再次 edit 同一文件
  那么 第二次编辑成功（写后自更新使台账与盘面一致）

场景: 覆盖已存在文件的 write 被拒（critical）
  标签: critical
  测试:
    过滤: test_write_requires_prior_read
    层级: 单元
    替身: 真实临时目录
  假设 装配了台账的 ToolContext 且目标文件已存在但从未被 read
  当 write 工具对该路径写入新内容
  那么 工具返回错误且错误文本含 File has not been read yet
  并且 原文件内容未被修改

场景: 新建文件的 write 无需先读
  测试:
    过滤: test_write_create_file_without_read
    层级: 单元
    替身: 真实临时目录
  假设 装配了台账的 ToolContext 且目标路径不存在
  当 write 工具对该路径写入内容
  那么 工具成功且文件落地

场景: 已存在文件的 apply_patch 被拒
  测试: test_apply_patch_requires_prior_read
  假设 装配了台账的 ToolContext 且目标文件已存在但从未被 read
  当 apply_patch 工具对该文件应用补丁
  那么 工具返回错误且错误文本含 File has not been read yet

场景: read 记录台账且超帽文件退化为 hash 条目
  测试: test_read_records_state_and_caps_content
  假设 装配了台账的 ToolContext
  当 read 分别读取常规文件与超过 256KB 的文件
  那么 常规条目含全文与读取窗，超帽条目无全文而 hash 非空
  并且 对超帽条目执行 write 被拒（执法门对退化条目同样生效）

场景: 同窗口重读返回未变短桩
  测试: test_read_dedup_returns_unchanged_stub
  假设 read 已记录目标文件（读取窗确定）
  当 以相同 offset/limit 再次 read 且盘面 mtime 未变
  那么 工具返回含 File unchanged since last read 的短桩且不重发全文

场景: 不同窗口重读完整重发
  测试: test_read_different_window_full_reread
  假设 read 已以 offset 1 读取目标文件
  当 以 offset 3 再次 read
  那么 工具返回完整窗口内容（去重不命中）

场景: 写后条目不参与去重
  测试: test_write_source_entry_skips_dedup
  假设 write 已更新目标文件台账条目
  当 以相同读取窗 read
  那么 工具返回完整内容（写后条目不去重，防指回编辑前内容）

场景: 外部修改触发回合头变更提醒
  测试: test_changed_file_injects_reminder
  假设 read 已记录目标文件且 FileChangeNotice 注入面装配于主循环
  当 外部写方改写该文件后发起下一回合
  那么 事件流出现 FileChangeNotice 注入且文本含 was modified, either by the user or by a linter
  并且 注入文本含变更片段（行号标注）
  并且 注入事件经无 hook 发射面（user_prompt_submit 钩子对该注入零执行）

场景: touched-not-modified 不注入
  测试: test_touched_not_modified_no_reminder
  假设 read 已记录目标文件
  当 盘面 mtime 推进但内容与条目 hash 相等后发起回合
  那么 事件流零 FileChangeNotice 注入
  并且 条目 mtime 被刷新（下回合不再扫描）

场景: 变更提醒 drain-once
  测试: test_changed_file_reminder_drains_once
  假设 外部修改已触发一次 FileChangeNotice 注入
  当 下一回合再次进入循环头
  那么 零二次注入（条目已刷新为新盘面）

场景: 编辑后条目的外部改动同样提醒
  测试: test_edited_file_change_also_notices
  假设 edit 已刷新目标文件台账条目（source=Write）
  当 外部写方改写该文件后发起下一回合
  那么 事件流出现 FileChangeNotice 注入（编辑后条目不退出变更扫描，CC 同形）
  并且 注入后条目 source 仍为 Write

场景: 被删除文件从台账驱逐
  测试: test_deleted_file_evicted_from_ledger
  假设 read 已记录目标文件
  当 外部删除该文件后发起回合
  那么 零注入且台账条目被移除
  并且 重建同名文件后 write 被拒（驱逐后无条目，回到未读门）

场景: 子代理快照隔离
  测试: test_subagent_snapshot_isolation
  假设 父上下文已 read 目标文件且子上下文由 child_context_for 构造
  当 子代理编辑该文件成功后父代理编辑同一文件
  那么 父的编辑被 mtime 门拒绝（父台账未感知子编辑，强制重读）

场景: 未装配台账的上下文保持旁路
  测试: test_unwired_context_bypasses_enforcement
  假设 ToolContext 未装配台账（None，显式构造面）
  当 对从未 read 的已存在文件执行 write
  那么 工具成功（旁路面字节级保持 225 前行为，零成本）

场景: 生产装配面结构守卫
  测试: test_read_state_wired_at_production_assembly
  假设 仓库生产装配源码
  当 结构守卫扫描 interactive / run / serve / rpc / sdk harness 五面
  那么 五面均含 with_read_state 装配调用

场景: 工具描述必读指令守卫
  测试: test_tool_descriptions_carry_preread_instruction
  假设 工具注册表的 edit 与 write 定义
  当 断言描述文本
  那么 edit 描述含 conversation before editing
  并且 write 描述含 you MUST use the read tool first

场景: bash 改动文件后编辑被拒重读后放行
  测试: test_bash_modified_file_requires_reread
  假设 read 已记录目标文件
  当 bash 工具改写该文件（bash 不入台账）后 edit 执行替换
  那么 编辑被拒（mtime 门兜底 bash 面）
  并且 read 重读后编辑放行

场景: fork 清空台账
  测试: test_fork_clears_ledger
  假设 台账已记录条目
  当 /clear /compact /resume 任一 fork 处置点执行
  那么 台账为空（新语境全部要求重读）

场景: wire 回放与渲染面
  测试: test_file_change_notice_roundtrip
  假设 会话 JSONL 含 FileChangeNotice 事件
  当 resume 重建与 TUI 渲染消费该事件
  那么 回放字节一致且渲染为 dim 元信息行（专属词汇，不显示为用户发言）
