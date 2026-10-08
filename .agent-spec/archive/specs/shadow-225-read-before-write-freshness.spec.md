spec: task
name: "写前必读：文件新鲜度台账 + 执法门 + 变更提醒（CC 对齐）"
inherits: project
tags: [tools, freshness, cc-parity, safety, done]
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
  文件 mtime（毫秒），非墙钟（2026-09-30b 修订：read 工具面在读取内容**之前**捕获 mtime
  并随记账传递——读后 stat 会把新 mtime 绑到旧内容，令写门按 mtime 相等永久放行盲写；
  读前捕获方向保守：外部写落在捕获与内容之间时条目 mtime 早于盘面，门拒绝并强制重读）；
  台账键为词法归一路径（components 归一 `.`/`..`，同文件不同拼写同条目；symlink 别名
  仍为不同键，记录为已知限界）；台账为会话内存态，不持久化到会话 JSONL（resume 后空台账
  = 全部要求重读，CC 同形）
- 执法面（edit / write / apply_patch 三工具）：文件存在时——台账无条目 → 工具返回错误
  "File has not been read yet"；盘面 mtime 晚于条目 → 盘面 `hash` 与条目相等则放行
  （mtime 假阳性消解，CC FileEditTool.ts:290-310 同形），否则返回错误 "File has been
  modified since read"；2026-09-30b 修订：盘面 mtime **严格早于**条目（时间回退，`cp -p`
  /`rsync -a` 保时间戳恢复面）同样进入 hash 对比臂，不再走 mtime 快路径放行——内容异
  则拒绝、同则放行并前滚条目 mtime；目标不存在（ENOENT）→ write 放行（新建无需先读），
  edit / apply_patch 保持既有文件不存在错误面；执法检查与写盘同闭包完成（2026-09-30b
  修订归真：同闭包把窗口收窄到系统调用间隙，非「零缝」——mtime 快路径上落在 stat 之后的
  外部写仍可能被覆盖，属 mtime 基新鲜度检测的固有限界，CC 同形）；hash 对比需整读盘面，
  目标字节数超验证上限（64MB，read 工具文本帽同值）时不整读、保守拒绝（fail-closed）；
  拒绝表现为工具错误结果，不阻断回合、不静默改写盘面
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
  8 行、字节帽截断尾注；hash-only 条目只通知无片段）。2026-09-30b 修订（评审 F-3/F-4
  归真）：注入**不再刷新** observation——条目 hash/mtime/content 保持陈旧，故 (a)
  写门继续拒绝直至模型真重读（fork 隔离「宁可多读」承诺由活环路兑现，父对子代理编辑
  的下一次写被拒），(b) dedup 因 mtime 不等自然不命中，通知后的全量重读返回新内容，
  "read it again" 指示不再落空；(c) drain-once 改由条目上的 `noticed` 抑制标记承载
  （记录已通知过的盘面 hash：同 hash 不重复注入，新一轮外部变更再注入）；文件已删除
  （ENOENT）→ 从台账驱逐且不注入（CC 仅 ENOENT 驱逐纪律，PR #18525）。2026-09-30b
  修订：全文条目的 diff 渲染为空（如 lossy 归一吞掉不可见差异）时通知文案如实说明
  变更不可见为文本差异，不误称文件过大；空台账跳过阻塞池派发（零成本面）
- 注入事件词汇：新增专属 `FileChangeNotice` EventKind（携 path 与 notice 文本），走
  emit_tail_injection 家族仪式（消息入史 + 快照重发布 + 无 hook 发射面），不复用
  UserPrompt 词汇（避免 224 评审 F-1 的隐藏面孔类缺陷）；wire 协议版本 bump，渲染面补齐
- 提示词面：edit 描述追加必读句（含 "conversation before editing"），write 描述追加
  必读句（含 "you MUST use the `read` tool first"），CC FileEditTool/prompt.ts:4-6 /
  FileWriteTool/prompt.ts:7-9 同形，工具名小写化
- 子代理：`child_context_for` 快照克隆台账（clone-on-fork，CC runAgent.ts:358 同形）——
  子代理编辑更新自己的副本，父代理不感知；父下次写同一文件被 mtime 门拒绝并重读
  （fork 隔离的方向性：宁可多读，不可盲写；2026-09-30b 修订：该承诺由变更提醒的
  陈旧条目语义在活环路兑现——回合头扫描注入通知但不刷新 observation，父的写门保持
  拒绝直至重读）
- 装配纪律：`with_read_state` 装配五生产面必装（shadow-cli interactive / run / serve /
  rpc 与 shadow-sdk harness）；ToolContext 字段 Option 形状，未装配（None）为显式构造
  旁路（同 file_history / lsp_edit 先例，193 形状），结构守卫钉五面；SDK harness doc
  与装配指引同点说明两张必装面（权限门 + 台账），嵌入方自装路线被 doc 指回 gated_context
- fork 处置：`/clear` `/compact` `/partial-compact` `/resume` 清空台账（2026-09-30b
  修订：`/resume` 的 **Confirm 臂**与 Fork 臂同清——切到既有会话同样换语境；`/rewind`
  改为**无条件清**——原「回滚写盘改 mtime 自然强制重读」例外只对 Code 臂且 checkpoint
  有文件时成立，conversation-only 臂与空 checkpoint 不写盘，前提落空即盲写；统一清空
  消灭分支面）；core 压缩同样清（2026-09-30b 修订：自动阈值压缩 compact_for_turn 与
  rpc/SDK 共用的 manual_compaction_round、compact_partial_session 三点——压缩把 read
  结果逐出模型上下文，台账不清则压缩后按残存记忆盲写，CC compact clear 同形承诺由
  core 兑现而非仅 CLI 面）
- bash 不拦（CC 同形：shell 自由写，靠变更提醒 + 下次写门兜底）；ssh 工具（远端文件）
  不入台账
- 非文本读记账（2026-09-30b 修订，评审 F-9/F-11）：read 的图片分支与非 UTF-8 文件面
  同样入账——图片读成功记 hash-only 条目（字节 hash，无全文）；非 UTF-8 文件读返回
  事实 stub（字节数与 not valid UTF-8 说明，不重发字节）并记 hash-only 条目。两面前
  此前早退不入账，令已存在图片/二进制文件对写工具永久 NOT_READ（模型照提示重读也
  不入账的死循环）；入账后写门放行，二进制文件的 read→write 覆盖路径重新可达
- 子代理面孔通知持久化（2026-09-30b 修订，评审 F-7）：`FileChangeNotice` 入
  `persists_mid_turn` 子代理家族（190 F4 CacheBreakAlert 先例同形）——子代理回合的
  变更通知落会话 JSONL 与审计导出，resume 可重建；不入族即 live-only，与注入族
  byte-for-byte 重建承诺矛盾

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
- 图片文件的**变更提醒**（图片入账只为解锁写门，2026-09-30b 修订；图片无行级文本窗，
  diff 片段无对应物，变更扫描对无全文条目只通知无片段已覆盖最小面）
- NotebookEdit 对应物（shadow 无该工具）
- Read 去重的 killswitch 配置面（CC tengu_read_dedup_killswitch 为平台开关，shadow
  无此配置层）

## 完成条件

场景: 未读已存在文件的 edit 被拒（critical）
  标签: critical
  测试:
    过滤: test_edit_requires_prior_read
    层级: 单元
  假设 装配了台账的 ToolContext 且目标文件已存在但从未被 read
  当 edit 工具对该文件执行替换
  那么 工具返回错误且错误文本含 File has not been read yet
  并且 文件内容未被修改

场景: 读后编辑放行
  测试:
    过滤: test_edit_after_read_succeeds
    层级: 单元
  假设 装配了台账的 ToolContext 且 read 已记录目标文件
  当 edit 工具对该文件执行唯一匹配替换
  那么 工具成功且盘面内容变为替换后文本

场景: 外部修改后编辑被拒
  测试:
    过滤: test_edit_rejects_externally_modified
    层级: 单元
  假设 read 已记录目标文件
  当 外部写方改写该文件内容后 edit 执行替换
  那么 工具返回错误且错误文本含 File has been modified since read
  并且 文件内容保持外部写方的内容（未被覆盖）

场景: mtime 推进但内容未变时放行
  测试:
    过滤: test_unchanged_content_passes_stale_mtime
    层级: 单元
  假设 read 已记录目标文件
  当 盘面 mtime 被推进到晚于条目且内容与条目 hash 相等时 edit 执行替换
  那么 工具成功

场景: 连续编辑不需重读
  测试:
    过滤: test_consecutive_edits_without_reread
    层级: 单元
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
  测试:
    过滤: test_apply_patch_requires_prior_read
    层级: 单元
  假设 装配了台账的 ToolContext 且目标文件已存在但从未被 read
  当 apply_patch 工具对该文件应用补丁
  那么 工具返回错误且错误文本含 File has not been read yet

场景: read 记录台账且超帽文件退化为 hash 条目
  测试:
    过滤: test_read_records_state_and_caps_content
    层级: 单元
  假设 装配了台账的 ToolContext
  当 read 分别读取常规文件与超过 256KB 的文件
  那么 常规条目含全文与读取窗，超帽条目无全文而 hash 非空
  并且 对超帽条目执行 write 被拒（执法门对退化条目同样生效）

场景: 同窗口重读返回未变短桩
  测试:
    过滤: test_read_dedup_returns_unchanged_stub
    层级: 单元
  假设 read 已记录目标文件（读取窗确定）
  当 以相同 offset/limit 再次 read 且盘面 mtime 未变
  那么 工具返回含 File unchanged since last read 的短桩且不重发全文

场景: 不同窗口重读完整重发
  测试:
    过滤: test_read_different_window_full_reread
    层级: 单元
  假设 read 已以 offset 1 读取目标文件
  当 以 offset 3 再次 read
  那么 工具返回完整窗口内容（去重不命中）

场景: 写后条目不参与去重
  测试:
    过滤: test_write_source_entry_skips_dedup
    层级: 单元
  假设 write 已更新目标文件台账条目
  当 以相同读取窗 read
  那么 工具返回完整内容（写后条目不去重，防指回编辑前内容）

场景: 外部修改触发回合头变更提醒
  测试:
    过滤: test_changed_file_injects_reminder
    层级: 单元
  假设 read 已记录目标文件且 FileChangeNotice 注入面装配于主循环
  当 外部写方改写该文件后发起下一回合
  那么 事件流出现 FileChangeNotice 注入且文本含 was modified, either by the user or by a linter
  并且 注入文本含变更片段（行号标注）
  并且 注入事件经无 hook 发射面（user_prompt_submit 钩子对该注入零执行）

场景: touched-not-modified 不注入
  测试:
    过滤: test_touched_not_modified_no_reminder
    层级: 单元
  假设 read 已记录目标文件
  当 盘面 mtime 推进但内容与条目 hash 相等后发起回合
  那么 事件流零 FileChangeNotice 注入
  并且 条目 mtime 被刷新（下回合不再扫描）

场景: 变更提醒 drain-once
  测试:
    过滤: test_changed_file_reminder_drains_once
    层级: 单元
  假设 外部修改已触发一次 FileChangeNotice 注入
  当 下一回合再次进入循环头
  那么 零二次注入（noticed 抑制标记记录已通知的盘面 hash）

场景: 通知后重读返回新内容
  测试:
    过滤: test_reread_after_notice_returns_new_content
    层级: 单元
  假设 外部修改已触发一次 FileChangeNotice 注入（条目保持陈旧）
  当 模型全量 read 该文件
  那么 工具返回新内容（dedup 因 mtime 不等不命中，read it again 指示不落空）

场景: 通知后写门拒绝直至重读
  测试:
    过滤: test_notice_keeps_write_gate_refusing_until_reread
    层级: 单元
  假设 外部修改已触发一次 FileChangeNotice 注入（条目保持陈旧）
  当 模型未重读直接 write 该文件
  那么 工具被拒（fork 隔离承诺在活环路兑现：宁可多读不可盲写）
  并且 模型重读后 write 放行

场景: 编辑后条目的外部改动同样提醒
  测试:
    过滤: test_edited_file_change_also_notices
    层级: 单元
  假设 edit 已刷新目标文件台账条目（source=Write）
  当 外部写方改写该文件后发起下一回合
  那么 事件流出现 FileChangeNotice 注入（编辑后条目不退出变更扫描，CC 同形）
  并且 注入后条目 source 仍为 Write 且保持陈旧（写门拒绝直至重读）

场景: 被删除文件从台账驱逐
  测试:
    过滤: test_deleted_file_evicted_from_ledger
    层级: 单元
  假设 read 已记录目标文件
  当 外部删除该文件后发起回合
  那么 零注入且台账条目被移除
  并且 重建同名文件后 write 被拒（驱逐后无条目，回到未读门）

场景: 子代理快照隔离
  测试:
    过滤: test_subagent_snapshot_isolation
    层级: 单元
  假设 父上下文已 read 目标文件且子上下文由 child_context_for 构造
  当 子代理编辑该文件成功后父代理编辑同一文件
  那么 父的编辑被 mtime 门拒绝（父台账未感知子编辑，强制重读）

场景: 未装配台账的上下文保持旁路
  测试:
    过滤: test_unwired_context_bypasses_enforcement
    层级: 单元
  假设 ToolContext 未装配台账（None，显式构造面）
  当 对从未 read 的已存在文件执行 write
  那么 工具成功（旁路面字节级保持 225 前行为，零成本）

场景: 生产装配面结构守卫
  测试:
    过滤: test_read_state_wired_at_production_assembly
    层级: 单元
  假设 仓库生产装配源码
  当 结构守卫扫描 interactive / run / serve / rpc / sdk harness 五面
  那么 五面均含 with_read_state 装配调用

场景: 工具描述必读指令守卫
  测试:
    过滤: test_tool_descriptions_carry_preread_instruction
    层级: 单元
  假设 工具注册表的 edit 与 write 定义
  当 断言描述文本
  那么 edit 描述含 conversation before editing
  并且 write 描述含 you MUST use the read tool first

场景: bash 改动文件后编辑被拒重读后放行
  测试:
    过滤: test_bash_modified_file_requires_reread
    层级: 单元
  假设 read 已记录目标文件
  当 bash 工具改写该文件（bash 不入台账）后 edit 执行替换
  那么 编辑被拒（mtime 门兜底 bash 面）
  并且 read 重读后编辑放行

场景: fork 清空台账
  测试:
    过滤: test_fork_clears_ledger_structural
    层级: 守卫
  假设 台账已记录条目
  当 /clear /compact /partial-compact /resume（Confirm 与 Fork 两臂）/rewind 任一
    fork 处置点执行
  那么 台账为空（新语境全部要求重读）

场景: core 压缩清空台账
  测试:
    过滤: test_compaction_clears_read_state
    层级: 单元
  假设 台账已记录条目且 core 自动压缩或 rpc/SDK 手动压缩触发
  当 压缩回合完成
  那么 台账为空（压缩逐出 read 结果后台账不再承认旧观察）

场景: mtime 严格回退被拒
  测试:
    过滤: test_rollback_mtime_refused_when_content_differs
    层级: 单元
    替身: 真实临时目录
  假设 read 已记录目标文件
  当 盘面被替换为内容不同且 mtime 早于条目的文件（保时间戳恢复面）后 write
  那么 工具被拒（时间回退不进快路径，hash 对比臂兜底）
  并且 内容相同的时间回退放行（假阳性消解臂同形）

场景: 非文本读入账解锁写门
  测试:
    过滤: test_binary_file_read_stub_then_writable
    层级: 单元
  假设 目标文件为非 UTF-8 二进制内容
  当 read 该文件后 write 覆盖
  那么 read 返回字节数事实 stub（不重发字节）且条目 hash-only 入账
  并且 write 放行（NOT_READ 死循环消除）

场景: 图片读入账后写放行
  测试:
    过滤: test_image_read_then_write_passes
    层级: 单元
    替身: 真实临时目录
  假设 目标文件为合法图片且模型接受图片输入
  当 read 该图片后 write 覆盖同一路径
  那么 read 成功且条目 hash-only 入账，write 放行（图片分支早退不入账的死循环消除）

场景: 子代理面孔变更通知持久化
  测试:
    过滤: test_file_change_notice_persists_for_subagent_origin
    层级: 单元
  假设 FileChangeNotice 事件携带子代理 origin
  当 persists_mid_turn 判定该事件
  那么 事件持久化（会话 JSONL 与审计导出可追溯，CacheBreakAlert 同形）

场景: diff 截断字符边界安全
  测试:
    过滤: test_diff_snippet_truncates_on_char_boundary
    层级: 单元
  假设 多字节 UTF-8 内容的长 diff 超过字节帽
  当 diff_snippet 渲染截断
  那么 不 panic 且截断点落在字符边界（截断尾注行数只数内容行）

场景: write 落盘失败错误单前缀
  测试:
    过滤: test_write_io_error_single_prefix
    层级: 单元
    替身: 真实临时目录
  假设 write 目标为不可落盘路径（如目录）
  当 tracked_write 返回 io 错误
  那么 工具错误文本恰含一次路径前缀（display: io 错误，无双写）

场景: 词法拼写变体同条目
  测试:
    过滤: test_ledger_keys_normalize_lexical_spelling
    层级: 单元
  假设 read 以 src/a.rs 拼写记录条目
  当 edit 以 ./src/a.rs 拼写触碰写门
  那么 门命中同一条目（components 归一，假 NOT_READ 消除）

场景: 通知文案不误称过大
  测试:
    过滤: test_invisible_diff_notice_not_labeled_oversize
    层级: 单元
  假设 全文条目的新旧文本经 lossy 归一渲染相等（真实差异为不可见字节）
  当 scan 注入变更通知
  那么 通知不含 file is too large 且如实说明变更不可见为文本差异

场景: wire 回放与渲染面
  测试:
    过滤: test_file_change_notice_roundtrip
    层级: 单元
  假设 会话 JSONL 含 FileChangeNotice 事件
  当 resume 重建与 TUI 渲染消费该事件
  那么 回放字节一致且渲染为 dim 元信息行（专属词汇，不显示为用户发言）
