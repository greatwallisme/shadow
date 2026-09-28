spec: task
name: "checkpoint 双回退：文件快照与会话回退"
inherits: project
tags: [checkpoint, rewind, file-history, tui, session]
depends: [shadow-003-session-persistence, shadow-006-tool-system, shadow-008-config-layer]
estimate: 2d
---

## 意图

shadow 的会话层现有 resume 与 fork 续写（003/192），文件编辑（edit/write/apply_patch）写入前
零备份且会话日志不含旧内容，误改不可逆；spec 192 排除范围中的「文件状态回卷」由本合约正式解除并实现。
设计取自四家取证（doc/reference/checkpoint-rewind-mechanisms-comparison.md）：Claude Code 的
触发骨架（每回合快照 + 写前备份）与内容寻址存储（codex-rewind）结合，对话回退复用
`SessionStore::fork` 的任意 seq 分支能力而非截断会话文件。引擎为 shadow-core 子模块（compaction 先例），
默认启用。

## 已定决策

- wire：`shadow-protocol` 新增事件臂 `FileCheckpoint { source: String, files: Vec<FileCheckpointEntry> }`，
  entry 为 `{ path: String, hash: Option<String>, mode: Option<u32> }`；`hash` 为 None 表示该时点路径缺席；
  `source` 取值 `turn` | `restore`；`path` 以 cwd 相对路径存储、分隔符统一正斜杠（绝对路径在 workspace
  外时保留原样）；事件臂增加伴随 `CURRENT_SESSION_VERSION` 14→15，新常量
  `SESSION_VERSION_FILE_CHECKPOINT = 15`（192 v14 先例），`shadow-contract` `session_migrations()`
  登记 v15 步骤；旧文件不含新臂属合法形态
- 存储：内容寻址 blob 目录 `~/.shadow/file-history/{content_hash}`（082b5d2 全局路径体系；
  **不分会话子目录**——对话回退与 resume fork 派生的新会话 id 仍能 restore 继承快照引用的 blob，
  跨会话同内容天然共享）；哈希算法 SHA-256（新增 workspace 依赖 `sha2`，RustCrypto 纯 Rust，
  三平台同源），blob 文件名=小写 hex；同 hash 并发写以 tmp+rename 原子落盘幂等；不引入 git、
  不写用户 `.git`、不遍历项目树（跟踪集合 = 本会话编辑触碰过的文件，有界）
- 快照时序：每回合在 `UserPrompt` 事件之前追加恰一条 `FileCheckpoint { source: "turn" }`，
  内容为当时全部已跟踪路径的 `{path, hash, mode}`；files 可为空（纯对话还原点）
- 写前备份：edit/write/apply_patch 执行前，若当前回合 `FileCheckpoint` 未含该路径或该路径标记缺席：
  文件存在则先落当前内容 blob 再执行写入；文件不存在（ENOENT，新建）则以缺席标记进入跟踪、
  不落 blob（CC createBackup null 同型）；变更检测恒按内容哈希比较（193 评审修订：stat
  mtime 指纹捷径不健全——cp -p/rsync -a 保旧 mtime 与时钟回拨都会漏检并静默跳过备份；
  内容相同则免落新 blob）；备份挂在 tooling 执行层单点，188 subagent 扇出的编辑同点覆盖
  （[2026-09-25 评审修订 AG-1 附注] 生产装配曾把子上下文裁成 6 字段致 `file_history`
  到不了子代理——扇出编辑的备份覆盖当时只在直连构造测试成立；base 改父上下文整体副本后
  生产路径同覆盖，`/rewind` 可回退子代理写过的文件（守卫：124
  `test_wire_assembly_child_context_carries_inherited_faces`））
- 备份失败策略：写前备份 IO 失败时写工具照常执行且该路径保持未跟踪（`fail-open`，CC 与
  codex-rewind 同型尽力而为——备份是安全网不是闸门）；恢复侧 IO 失败按跳过计数
- 开关：配置键 `features.checkpointing`（bool，默认 true，纳入安全键白名单与 [features] 段文档，
  008 合并序不变；键新增伴随 `shadow-contract` 配置快照的版本化变更，034 先例）；
  关闭时不落 blob 不追加事件，`/rewind` 输出不可用 notice。
  2026-09-29 修订注（shadow-cli 审核 CLI-1）：`[features]` 段误配（非布尔值/未知键）为
  分类启动失败——四入口装配前预解析 `checkpointing_from_config`（139 类型严格同形：
  入口解析、工厂再武装），run `--json` 出 `{"ok":false,...}` report，工厂内 panic 形态
  退役（行为场景钉 009）
- 跟踪集合：无独立状态文件——等于会话事件流内全部 `FileCheckpoint` 的路径并集，
  resume/fork 恢复时从事件流重建（003 append-only 单源纪律，与缓存诊断回种同型）
- 对话回退：复用 `store.fork`（fork_at = 该快照 seq；fork_at 语义=最后继承的父事件 seq，含端点，
  0=空前缀为既有测试钉死的先例）——子会话前缀止于该快照、不含该回合对话，父文件不动，
  新会话成为活动会话；该回合原 prompt 文本（快照后继的 UserPrompt）回填可再编辑（CC 同型）
- 文件回退：对目标 `FileCheckpoint` 逐路径恢复——`hash` 有值且当前内容不同则从 blob 拷回并按 `mode`
  恢复权限；`hash` 为 None 且该路径在本会话后续快照中出现过（见证出生）则删除；两条都不满足则跳过
- 恢复安全：执行任何恢复前先追加一条 `FileCheckpoint { source: "restore" }` 记录当前态
  （恢复本身可撤销，codex-rewind 地板规则）；symlink/hardlink/非常规文件跳过并计数；
  blob 缺失跳过并计数；结束输出 restored/deleted/skipped 计数 notice
- 交互面：`shadow-commands` 穷举枚举新增 `/rewind`；无参打开 rewind picker（模态，192 resume picker
  同型：状态在 shadow-tui `Model`、决策在 shadow-cli host、每条目=回合 prompt 首行 + 相对时间 +
  是否含文件改动标记、`source: "restore"` 条目标注恢复前快照）；选中后进入行内三选
  （回代码+对话 / 只回对话 / 只回代码，方向键+Enter 选择，Esc 返回列表）；files 为空的快照
  仅提供只回对话（无文件改动可回，CC 同款）；回合运行中提交 `/rewind` 输出 notice 且不开 picker
  （仅 idle 可用）
- 引擎位置：shadow-core 子模块 `filehistory`（compaction 先例），对 tooling 暴露写前备份与快照接口，
  对 CLI host 暴露恢复接口；文件 IO 经注入 seam（179 RestoreReader 先例）供失败替身测试；
  多平台纪律：std::fs 同源实现，唯一 cfg 面=权限位访问器（unix `PermissionsExt` 完整权限位，
  windows 仅只读位），捕获与恢复对称

## 边界

### Allowed Changes

<!-- 注解一律写在注释里：行内中文括号会使 glob 解析失败（16-phase1 先例，193 实现期复发确认）。 -->

- crates/shadow-protocol/src/**
- crates/shadow-core/src/**
- crates/shadow-core/Cargo.toml
- crates/shadow-contract/src/**
- crates/shadow-contract/tests/contract.rs
- crates/shadow-commands/src/**
- crates/shadow-config/src/**
- crates/shadow-cli/src/**
- crates/shadow-tui/src/**
- crates/shadow-rollout/src/**
- crates/shadow-sanitize/src/**
- crates/shadow-audit/src/**
- crates/shadow-sdk/src/**
- crates/shadow-server/src/**
- crates/shadow-mcp/tests/transports.rs
- **/Cargo.toml
- **/Cargo.lock
- **/shadow.toml.example
- specs/shadow-193-checkpoint-rewind.spec.md
- specs/shadow-192-tui-resume.spec.md
- specs/assets/shadow-155-session-record-sample.jsonl
- doc/hld.md
- doc/reference/checkpoint-rewind-mechanisms-comparison.md

范围限定：shadow-rollout / sanitize / audit / sdk / server 仅限新事件臂的迁移与投影适配；
specs/shadow-192 仅限排除范围行的交叉引用修订；doc/hld.md 仅限 [features] 段文档对齐；
Cargo.toml / Cargo.lock 仅限 sha2 workspace 依赖登记。

### Forbidden
- 不引入 git 依赖、不读写用户 `.git`、不引入数据库/向量检索/本地模型依赖
- 不实现全树遍历或全库快照（跟踪集合仅限本会话编辑触碰过的文件）
- 不把 rewind picker 的装载/选中/fork 决策逻辑放进 `shadow-tui`（TUI 只渲染）
- 不截断或重写既有会话文件（对话回退只经 `store.fork` 派生新分支）
- 不静默吞掉跳过的路径（跳过必须计数并进入恢复结果 notice）
- 不硬编码模型名字面量（`model()` 单源纪律）
- 不写占位/mock 实现

## 排除范围

- bash / ssh write_file / Lua write_file / MCP 工具 / 外部进程造成的文件改动跟踪
  （与 CC 编辑工具范围对齐，如实告知局限）
- 目录创建/移动/删除的回滚（只回文件内容）
- /compact 与 /clear（fork_at=0 空前缀续接）之后父会话检查点的跨会话续用——新会话事件流
  不含父检查点，/rewind 空态属预期行为（CC 以「回退到 /clear 前会话」入口另解，后续立项）
- 空输入双击 Esc 触发 rewind（Esc 为中断回合键，键位冲突面另立项）
- CC「Summarize from here / up to here」式检查点压缩变体（shadow 已有 /compact 独立语义）
- 快照 blob 的跨会话 GC sweep（量级=会话编辑文件，独立清理面后续立项）
- serve/webui/rpc/SDK 侧 rewind 能力暴露
- `.gitignore` 式独立忽略边界文件（codex-rewind `.codexsnapignore` 同型）

## 完成条件

<!-- lint-ack: bdd-rule-grouping — 场景按行为面（备份/快照/恢复三选/安全规则/开关与迁移/交互门禁）平铺，维度即规则，无需二次分组 -->

场景: 写工具执行前备份新触碰文件
  测试:
    过滤: test_checkpoint_tracks_edit_before_write
    层级: 集成
    替身: 临时目录真实文件
  假设 会话此前未跟踪路径 "src/lib.rs" 且 file-history 目录为空
  当 edit 工具对该路径执行写入
  那么 blob 先于写入落盘且文件名为该写前内容的内容哈希
  并且 会话 JSONL 中该路径首现于写工具事件之前的备份记录

场景: 每回合开始追加一条回合快照
  测试:
    过滤: test_checkpoint_snapshot_at_turn_start
    层级: 集成
    替身: 临时 store 真事件流
  假设 上一回合跟踪了两个文件
  当 提交第二回合 prompt
  那么 UserPrompt 事件之前追加恰一条 source 为 turn 的 FileCheckpoint
  并且 其 files 含这两个路径的哈希与权限位

场景: 同内容只存一份 blob
  测试:
    过滤: test_checkpoint_content_addressed_dedup
    层级: 单元
    替身: 临时目录真实文件
  假设 两个不同路径的写前内容完全相同
  当 两个写工具先后执行
  那么 file-history 目录内只存在一个该内容的 sha2 blob

场景: 保旧 mtime 改写按内容记录
  测试:
    过滤: test_checkpoint_preserved_mtime_change_is_recorded
    层级: 单元
    替身: 临时目录真实文件（可回拨 mtime）
  假设 路径 "src/lib.rs" 已按内容备份记录
  当 路径被同尺寸改写为不同内容且观测 mtime 回拨早于上一观测（cp -p/rsync -a 保旧时间戳同型）
  那么 写前备份按内容比较记录新 blob 且快照记录新内容哈希（绝不复用旧哈希）

场景: 同尺寸同时间戳改写走内容比较
  测试:
    过滤: test_checkpoint_same_tick_rewrite_is_recorded
    层级: 单元
    替身: 临时目录真实文件
  假设 路径已按内容备份记录
  当 路径被同尺寸改写为不同内容且 mtime 未前移（同刻改写）
  那么 写前备份按内容比较记录新哈希并落新 blob

场景: /rewind 打开 picker 列出检查点
  测试: test_rewind_picker_lists_checkpoints
  假设 会话含三个 turn 快照与一条 restore 快照
  当 交互循环提交无参 rewind 命令
  那么 picker 列出四条且 restore 条目带恢复前快照标注
  并且 含文件改动的条目带改动标记

场景: 只回代码恢复文件且对话不动
  测试:
    过滤: test_rewind_files_only_restores
    层级: 集成
    替身: 临时目录真实文件
  假设 目标快照记录路径 "src/lib.rs" 的历史内容且当前内容已变
  当 选中该快照并执行只回代码
  那么 该文件恢复为快照内容且活动会话与消息序列不变

场景: 只回对话派生新分支并回填原 prompt
  测试:
    过滤: test_rewind_conversation_only_forks
    层级: 集成
    替身: 临时 store 真事件流
  假设 目标快照之后存在一个完整回合
  当 选中该快照并执行只回对话
  那么 store.fork 产出 parent_id 指向当前会话且 fork_point 等于该快照 seq 的新会话
  并且 磁盘文件内容不变且该回合原 prompt 文本回填可再编辑

场景: 回代码并回话双回退
  测试:
    过滤: test_rewind_code_and_conversation
    层级: 集成
    替身: 临时目录加临时 store
  假设 目标快照记录一个已修改路径且之后存在完整回合
  当 选中该快照并执行回代码+对话
  那么 新分支会话成为活动会话且该文件恢复为快照内容

场景: subagent 编辑经同一备份单点
  测试:
    过滤: test_subagent_edits_are_tracked
    层级: 集成
    替身: 真实 ToolRegistry 加临时目录
  假设 task 工具扇出的 subagent 对未跟踪路径执行 write
  当 该写入执行
  那么 blob 先于写入落盘且该路径进入跟踪集合

场景: 写工具落盘路径经 filehistory 单点（结构守卫）
  测试:
    过滤: test_filehistory_backup_entry_structural
    层级: 单元
    命中: crates/shadow-core/src/tooling
  假设 源码树处于实现完成状态
  当 扫描 edit/write/apply_patch 三个写工具的落盘调用点
  那么 三者均经 filehistory 写前备份接口且备份接口外无对这三工具目标路径的直写旁路

场景: 恢复保权限
  测试:
    过滤: test_rewind_preserves_file_mode
    层级: 单元
    替身: 临时目录真实文件（unix 权限位）
  假设 目标快照记录的 mode 与当前文件 mode 不同
  当 执行文件恢复
  那么 文件内容与权限位均恢复为快照记录

场景: 写前备份 IO 失败不阻断写工具（fail-open）
  测试:
    过滤: test_checkpoint_backup_failure_does_not_block_write
    层级: 单元
    替身: 注入 IO 失败的备份替身
  假设 写前备份 IO 失败（blob 目录不可写）
  当 edit 工具对该路径执行写入
  那么 `fail-open` 生效：写工具照常执行且该路径保持未跟踪且无 panic

场景: 恢复前先快照当前态
  测试:
    过滤: test_restore_checkpoints_current_state_first
    层级: 集成
    替身: 临时目录加临时 store
  假设 会话处于含改动的状态
  当 执行任意文件恢复
  那么 恢复动作前先追加一条 source 为 restore 的 FileCheckpoint 且其出现在 picker 中

场景: 见证出生的缺席路径被删除
  测试:
    过滤: test_rewind_deletes_witnessed_birth_file
    层级: 集成
    替身: 临时目录真实文件
  假设 目标快照标记 "src/new.rs" 缺席且后续快照记录过它
  当 执行文件恢复
  那么 该文件被删除且计数计入 deleted

场景: 非见证出生的文件不删
  测试:
    过滤: test_rewind_skips_unwitnessed_file_deletion
    层级: 集成
    替身: 临时目录真实文件
  假设 目标快照标记某路径缺席且本会话任何快照均未记录过它存在
  当 执行文件恢复
  那么 该文件保留且计数计入 skipped

场景: symlink 路径跳过并计数
  测试:
    过滤: test_rewind_skips_symlinked_paths
    层级: 单元
    替身: 临时目录真实 symlink（unix）
  假设 快照内某路径当前为 symlink
  当 执行文件恢复
  那么 该路径内容不变且计数计入 skipped

场景: blob 缺失跳过并计数
  测试:
    过滤: test_rewind_skips_missing_blob
    层级: 单元
    替身: 临时目录删除 blob 制造缺失
  假设 目标快照引用的 blob 已被外部删除
  当 执行文件恢复
  那么 对应路径不变且计数计入 skipped 且恢复整体不中断

场景: 恢复结束输出三类计数
  测试:
    过滤: test_rewind_reports_restored_deleted_skipped
    层级: 集成
    替身: 临时目录真实文件
  假设 一次恢复命中 restored、deleted、skipped 各至少一路径
  当 恢复完成
  那么 notice 同时含三类计数值

场景: 非 edit 工具写不跟踪
  测试:
    过滤: test_checkpoint_ignores_non_edit_tool_writes
    层级: 集成
    替身: 真实 bash 工具加临时目录
  假设 回合内仅 bash 工具修改了一个从未跟踪的文件
  当 下一回合快照执行
  那么 该路径不出现在 FileCheckpoint 的 files 内

场景: 开关关闭零副作用且命令被拒
  测试:
    过滤: test_checkpointing_disabled_by_config
    层级: 集成
    替身: 临时目录加 false 配置
  假设 配置 features.checkpointing 为 false
  当 执行写工具与提交回合
  那么 file-history 目录无新文件且会话无 FileCheckpoint 事件
  并且 /rewind 输出不可用 notice 且不开 picker

场景: v14 旧会话迁移合法
  测试:
    过滤: test_v14_session_migrates_to_v15
    层级: 集成
    替身: 临时 store 内 v14 固件文件
  假设 会话文件 header version 为 14 且不含 FileCheckpoint 臂
  当 恢复该会话
  那么 迁移路径执行且恢复成功且 migrated 记录含 15

场景: 无检查点时 picker 空态
  测试: test_rewind_picker_empty_state
  假设 活动会话不含任何 FileCheckpoint
  当 提交无参 rewind 命令
  那么 显示空态提示且不崩溃

场景: 回合运行中 /rewind 被拒
  测试: test_rewind_during_turn_refused
  假设 当前回合处于运行中
  当 回合运行中提交 rewind 命令
  那么 输出 notice 且 picker 不打开

## 问题

- [x] 对话回退为何用 fork 而非截断？已裁决：003 append-only 是红线不变量，fork 派生分支
  语义等价且保留完整历史（CC 截断对话是其 transcript 非树形所致，shadow 会话天生是树）
- [x] 快照为何逐回合而非逐 prompt 草稿？已裁决：shadow 无草稿态，回合是唯一提交边界；
  CC 每 prompt 一检查点与 shadow 每回合一检查点在各自入口模型下等价
- [x] 备份失败为何 fail-open？已裁决：CC trackEdit 与 codex-rewind 均为尽力而为——备份是
  安全网不是闸门，阻断写工具会把可恢复性问题升级为可用性问题
