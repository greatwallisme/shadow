spec: task
name: "checkpoint 双回退：文件快照与会话回退"
inherits: project
tags: [checkpoint, rewind, file-history, tui, session, done]
depends: [shadow-003-session-persistence, shadow-006-tool-system, shadow-008-config-layer]
estimate: 2d
---

## 意图

shadow 的会话层现有 resume 与 fork 续写（003/192），文件编辑（edit/write/apply_patch）写入前
零备份且会话日志不含旧内容，误改不可逆；spec 192 排除范围中的「文件状态回卷」由本合约正式解除并实现。
设计取自四家取证（doc/reference/checkpoint-rewind-mechanisms-comparison.md）：Claude Code 的
触发骨架（每回合快照 + 写前备份）与内容寻址存储（codex-rewind）结合，对话回退复用
`SessionStore::fork` 的任意 seq 分支能力而非截断会话文件。引擎为 shadow-core 子模块（compaction 先例），
默认启用。2026-10-03 用户定夺（原地修订）：blob 池迁项目级获得按项目清理粒度，sessions 与 blob
双清理面（自动清扫+手动 `shadow gc`）并入本合约，旧全局池降级只读回退。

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
  2026-10-03 修订注（用户定夺，旧合约原地修订——存储决策不合理即修本约，不立新约）：blob 目录
  迁移为项目级 `<项目>/.shadow/file-history/{content_hash}`（与 `.shadow/sessions` 同层同纪律），
  由 file_history_dir(project_root) 单源解析，装配不再依赖 HOME（「无 home 即停机」臂随项目级
  退役）；旧全局池 `~/.shadow/file-history` 降级为只读回退源——restore 读侧未命中项目池时回退
  旧池（老会话 rewind 不断），写路径只落项目池、清扫只清项目池；「跨会话同内容天然共享」属性
  收窄为项目内共享；清理面（sessions 老化 + blob 孤儿清扫 + 容量帽 + `shadow gc`）并入本合约
  （见下方清理决策族与清理场景族）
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
  恢复权限；`hash` 为 None 且该路径在本会话后续快照中出现过（见证出生）则删除；两条都不满足则跳过。
  2026-10-05 批2修订：读侧 hash 形状校验前置（第三方复审 FH-1）——`hash` 非 blob 名
  （`is_blob_name` 不中：绝对路径/含路径分隔符/`..`）的条目按「blob 缺失」同款跳过并计数，
  `blob_path` 不接受单 component 之外的形态；畸形会话文件（本地信任面）不得成为
  「读任意文件→写任意位置」的路径穿越通道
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
- 清理-只读回退：restore 读侧 blob 探测与拷取先查项目池、未命中回退旧全局池
  `~/.shadow/file-history`（只读——写路径只落项目池、清扫只清项目池），迁移期老会话 rewind 不断
- 清理-mark 单源：存活会话引用集由 shadow-rollout Store 面供给（扫描 sessions 目录全部会话文件的
  FileCheckpoint 哈希并集），shadow-core 清扫接口只接收集合参数（依赖方向不反转：core 不依赖 rollout）
- 清理-sessions 老化：mtime 早于 30 天保留期（常数 SESSION_RETENTION_DAYS=30）的会话文件删除，
  活动会话 id 豁免，单文件失败跳过计数不中断；报告删除数与字节；fork 祖先闭包保护——存活会话
  的 parent_id 链上任一会话不删（resume/checkpoint_facts 沿父链拼接事件，删祖即断链）
  （2026-10-03 评审修订注 F-1：活动会话即便自身已过期也无条件入祖先闭包行走——resume 一个
  30 天+的 fork 子代不得删掉其父链；F-4 修订注：存活线=mtime 且 resume/create 即刷新——
  会话回到使用的瞬间在一切进程眼里退出过期集，并发实例与手动 gc 均无从删掉他进程正在驱动的链；
  F-13 修订注：清扫单趟枚举携带 mtime/size，stat 失败计入失败账不逃逸）
- 清理-工件同收（2026-10-03 评审修订注 F-5）：会话删除连带回收其 companion 工件——194 facts
  sidecar（`<id>.facts.json`）与 211 子代理运行日志树（`<id>/subagents/`）；两者均不在 `.jsonl`
  枚举形内，无人回收即永久泄漏；字节计入报告（dry-run 同账）
- 清理-mark 单源：存活会话引用集由 shadow-rollout Store 面供给（扫描 sessions 目录全部会话文件的
  FileCheckpoint 哈希并集），shadow-core 清扫接口只接收集合参数（依赖方向不反转：core 不依赖 rollout）
  （2026-10-03 评审修订注 F-2：mark 逐会话扫「自有文件」的 FileCheckpoint 行——不要求祖先链可读，
  断链后代的自有引用照样入 mark；行级损坏跳过不致命，过标只是多留，漏标即销毁；继承引用经祖先
  自身行的并集覆盖；F-6 修订注：扫描为自有文件行扫+034 同一迁移变换，不再经 resume 全量装载；
  F-3 修订注：接口携带 skip 集——gc pass 传入 sessions 清扫的（将）删 id 集，dry-run 与湿跑
  同候选集；F-11 修订注：池无 blob 形条目时跳过 mark 全扫）
- 清理-孤儿宽限与容量帽：不在引用集内且 mtime 早于 24 小时宽限期（BLOB_ORPHAN_GRACE_HOURS=24，
  保护写前备份落盘到下条快照引用之间的窗口）的项目池 blob 删除；项目池总量超 1024MB 软帽
  （BLOB_POOL_SOFT_CAP_MB=1024）时自最老 mtime 起删至帽下——引用集内 blob 也可被帽删除，
  rewind 降级为 skipped+MISSING_BLOB（本约既有回退臂），会话本体无损；三个清理常数 v1 均为
  记档常数不进配置键（008 合并面不动，值同步记档 doc/hld.md），未来配置化另议
  （2026-10-03 评审修订注 F-10：删除失败 blob 的字节留在容量账——帽相看的是盘上现状，
  否则一批删不掉的旧 blob 让清扫对仍超帽的池宣布达标；F-14 修订注：派生常数
  SESSION_RETENTION_SECS / BLOB_ORPHAN_GRACE_SECS / BLOB_POOL_SOFT_CAP_BYTES 随母常数同栖，
  消费面不重推单位算术；F-16 修订注：is_blob_name 与 blob_path 同栖 fs.rs 为命名语法单源）
- 清理-自动清扫：run / interactive / serve 三装配面在会话打开前执行一轮（先 sessions 后 blob，
  引用集随会话清理收缩）；rpc 不装配（不持久会话文件）
  （2026-10-03 评审修订注 F-8：interactive 的 unclean-exit 提示在清扫前计算，候选被清扫删除
  即对账撤提示——提示不得指向已被本次清扫删除的会话）
- 清理-手动命令：`shadow gc [--dry-run]` 对当前项目执行同规则清扫并输出文本报告（sessions 与
  blob 各自删除数/字节与跳过数）；`--dry-run` 只报告零删除
  （2026-10-03 评审修订注 F-15：项目根由 `SessionStore::project_root()` 单源供给，CLI 不重推
  `<project>/.shadow` 布局知识；F-9 修订注：报告人脸唯一=GcOutcome::report_line，per-report
  格式副本退役；F-12 修订注：删除记账块每报告类型恰一份实现）

- FH-2 存储形分隔符归一收窄 Windows 面（2026-10-05 批3c修订，第三方复审）：unix 合法反斜杠
  文件名在 workspace 相对臂不再被 `\→/` 改写（storage/resolve 对称，既有会话读侧兼容两形）
- FH-3 同内容臂补 blob 在盘校验（2026-10-05 批3c修订，第三方复审）：写前备份「内容相同」时
  blob 已被软帽淘汰就就地补写（bytes 在手）——restore 不再拿到无盘 blob 的 hash
- FH-4 快照 blob 写失败回退旧条目（2026-10-05 批3c修订，第三方复审）：`snapshot_existing` 写
  blob 失败回退 previous_entry（与 stat/read 失败臂同形 fail-open）——「快照返回时每个 hash 必有
  blob」承诺恢复为真
- FH-6 mark 扫描 mtime 下界跳过（2026-10-05 批3c修订，第三方复审）：blob 落盘必先于引用它的会话
  追加（程序序+fsync），floor 单调保序——会话 mtime < 池内最老 blob mtime 者不可能引用任何在盘
  blob，扫描跳过（无状态、等价集不变；同秒粒度由严格小于判别保安全）
- FH-7 rewind picker 面补 is_enabled 检查（2026-10-05 批3c修订，第三方复审）：禁用引擎不再开出空
  picker（apply 面本有该检查——两面不对称修复）
- FH-8 缺席删除臂补 non-regular 探测（2026-10-05 批3c修订，第三方复审）：present 臂既有纪律缺席臂
  对齐，symlink/特殊文件不再被直删

## 边界

### Allowed Changes

<!-- 注解一律写在注释里：行内中文括号会使 glob 解析失败（16-phase1 先例，193 实现期复发确认）。 -->

- crates/shadow-protocol/src/**
- crates/shadow-rollout/src/**（FH-6 mark 扫描 mtime 下界跳过的 store 侧：checkpoint_referenced_hashes 携 after 下界参数，2026-10-05 批3c修订）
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
- [2026-10-05 批3修订 FH-5] blob 写 fsync 后 rename（备份池不再有撕裂面）；快路径
  的名字信任升级为「名字+长度一致」完整性门——截断/零长残留被重写而非盲信
- specs/shadow-009-cli-modes.spec.md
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
- 不向旧全局池 `~/.shadow/file-history` 写入（只读回退，清扫不触碰）
- blob 清扫不删除项目池内子目录或非 64-hex 文件名条目
- sessions 清扫不删除活动会话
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
- 快照 blob 的跨会话 GC sweep——已解除排除（2026-10-03 用户定夺，原地修订）：清理面并入本合约，
  见清理决策族（sessions 老化、blob 孤儿清扫与容量帽、`shadow gc` 命令、启动自动清扫）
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
  测试:
    过滤: test_rewind_picker_lists_checkpoints
    层级: 单元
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
  测试:
    过滤: test_rewind_picker_empty_state
    层级: 单元
  假设 活动会话不含任何 FileCheckpoint
  当 提交无参 rewind 命令
  那么 显示空态提示且不崩溃

场景: 回合运行中 /rewind 被拒
  测试:
    过滤: test_rewind_during_turn_refused
    层级: 单元
  假设 当前回合处于运行中
  当 回合运行中提交 rewind 命令
  那么 输出 notice 且 picker 不打开

场景: 写前备份落项目级 blob 池
  测试:
    过滤: test_backup_lands_in_project_scoped_pool
    层级: 集成
    替身: 临时项目目录真实文件
  假设 旧全局池 `~/.shadow/file-history` 在场且项目池为空
  当 edit 工具对未跟踪路径执行写入
  那么 blob 落在 `<项目>/.shadow/file-history/{content_hash}` 且旧全局池无新增文件

场景: 项目池未命中回退旧池只读
  测试:
    过滤: test_restore_falls_back_to_legacy_pool
    层级: 集成
    替身: 临时项目目录加预置旧池
  假设 目标快照引用的 blob 只存在于旧全局池 `~/.shadow/file-history`
  当 执行文件恢复
  那么 恢复成功且旧池该 blob 保持原样（未删除未改写）

场景: shadow gc 实删并报告
  测试:
    过滤: test_gc_command_reports_cleanup
    层级: 集成
    替身: 临时项目目录加过期会话与孤儿 blob
  假设 项目内存在超过保留期的会话文件与超过宽限期的孤儿 blob
  当 执行 `shadow gc`
  那么 两类文件被删除且报告分别含删除数与字节数

场景: dry-run 只报告零删除
  测试:
    过滤: test_gc_dry_run_reports_without_deleting
    层级: 集成
    替身: 临时项目目录加过期会话与孤儿 blob
  假设 项目内存在可清理对象
  当 执行 `shadow gc --dry-run`
  那么 报告同样计数且磁盘无任何删除

场景: 快照引用的 blob 豁免清扫
  测试:
    过滤: test_blob_sweep_spares_referenced_blobs
    层级: 单元
    替身: 临时 store 真事件流加临时项目池
  假设 存活会话 FileCheckpoint 引用某 blob 且其 mtime 早于孤儿宽限期
  当 执行 blob 清扫
  那么 该 blob 保留

场景: 容量超帽最老先删
  测试:
    过滤: test_blob_sweep_cap_evicts_oldest_first
    层级: 单元
    替身: 注入 mtime 序的临时项目池
  假设 项目池总量超过软帽且引用集内外并存多枚 blob
  当 执行 blob 清扫
  那么 自最老 mtime 起删除至帽下且删除序列按 mtime 最老在前

场景: 启动自动清扫三面接线（结构守卫）
  测试:
    过滤: test_startup_sweep_wired_at_assembly
    层级: 单元
    命中: crates/shadow-cli/src
  假设 源码树处于实现完成状态
  当 扫描 run、interactive、serve 三装配面与 rpc 装配面
  那么 三会话承载面均在会话打开前调用清扫且 rpc 装配面无清扫调用

场景: 活动会话豁免老化清理
  测试:
    过滤: test_session_sweep_deletes_expired_and_spares_active
    层级: 单元
    替身: 回拨 mtime 的临时 store
  假设 活动会话文件 mtime 早于 30 天保留期
  当 执行 sessions 清扫
  那么 活动会话文件保留

场景: 新鲜孤儿受宽限保护
  测试:
    过滤: test_blob_sweep_spares_fresh_orphans
    层级: 单元
    替身: 时钟远超宽限期的可推进临时项目池
  假设 某 blob 落盘不足 24 小时且尚无任何 FileCheckpoint 引用，时钟已远离纪元使 cutoff 在场
    （2026-10-03 评审修订注 F-7：豁免必须经 mtime<cutoff 真比较臂——下溢臂恒真不可作判别）
  当 执行 blob 清扫后再推进 2 小时重扫
  那么 窗口内 1 小时处的 blob 保留且越窗后的同一 blob 被删（比较反置即红）

场景: 会话清理收缩 blob 引用集
  测试:
    过滤: test_gc_mark_shrinks_after_session_sweep
    层级: 集成
    替身: 临时项目目录加仅过期会话引用的 blob
  假设 某 blob 仅被一个超过保留期且无存活 fork 后代的会话 FileCheckpoint 引用
  当 执行 `shadow gc`
  那么 该会话先被删除且其引用的 blob 随后按孤儿规则删除

场景: 存活 fork 后代保护过期祖先
  测试:
    过滤: test_session_sweep_spares_fork_ancestors
    层级: 集成
    替身: 临时 store 内 fork 父子夹具（父回拨超保留期）
  假设 会话 B 由超过保留期的会话 A fork 派生且 B 为存活会话
  当 执行 sessions 清扫（活动会话为 B）
  那么 A 保留且 B 可正常 resume 与 checkpoint_facts

场景: 无可清理对象时空跑不失败
  测试:
    过滤: test_gc_noop_when_nothing_to_clean
    层级: 集成
    替身: 无 .shadow 目录的临时项目
  假设 项目目录不含 `.shadow`
  当 执行 `shadow gc`
  那么 退出码为 0 且报告计数为 0 且不创建目录

场景: 非 blob 形态条目不碰
  测试:
    过滤: test_blob_sweep_ignores_non_hash_entries
    层级: 单元
    替身: 临时项目池预置子目录与杂名文件
  假设 项目池内存在子目录与非 64-hex 文件名的条目
  当 执行 blob 清扫
  那么 二者原样保留

场景: 单文件删除失败不中断清扫
  测试:
    过滤: test_session_sweep_counts_per_file_failures
    层级: 单元
    替身: 只读夹具制造单文件删除失败
  假设 两个过期会话中其一删除失败
  当 执行 sessions 清扫
  那么 其余照删且失败计入跳过计数

场景: 过期活动会话的祖先豁免清扫
  测试:
    过滤: test_session_sweep_spares_stale_active_ancestors
    层级: 单元
    替身: 父子皆回拨超保留期的临时 store
  假设 活动会话自身 mtime 超保留期且由同为过期的会话 fork 派生
  当 执行 sessions 清扫（活动会话为该子代）
  那么 父链全保留且子代可正常 resume 拼接父前缀

场景: resume 刷新存活线跨进程生效
  测试:
    过滤: test_resume_touch_keeps_resumed_chain_out_of_sweep
    层级: 单元
    替身: 回拨后经真实 resume 的临时 store
  假设 过期链经 resume 装载且无任何活动豁免参数
  当 执行 sessions 清扫
  那么 链上文件因 mtime 被刷新全部豁免（并发进程同视野）

场景: 会话清扫连带回收工件
  测试:
    过滤: test_session_sweep_removes_sidecar_and_subagent_tree
    层级: 单元
    替身: 预置 facts sidecar 与 subagents 树的临时 store
  假设 过期会话伴存 facts sidecar 与子代理日志树
  当 执行 sessions 清扫
  那么 工件随会话删除且字节计入报告（dry-run 同账不落盘）

场景: mark 容忍断裂祖先链
  测试:
    过滤: test_checkpoint_referenced_hashes_reads_own_lines_past_broken_chain
    层级: 单元
    替身: 手工删除父文件的 fork 夹具
  假设 后代会话的祖先文件已被删除且其自有 FileCheckpoint 在场
  当 构建 blob 引用集
  那么 后代自有引用照常入 mark（祖先缺失不使后代失明）

场景: mark 排除将删会话使 dry-run 对账
  测试:
    过滤: test_checkpoint_referenced_hashes_skips_excluded_sessions
    层级: 单元
    替身: 双会话双检查点夹具
  假设 skip 集含其一会话 id
  当 构建 blob 引用集
  那么 被排除会话的哈希不入 mark 而其余照入

场景: dry-run 与湿跑计数一致
  测试:
    过滤: test_gc_dry_run_counts_match_wet
    层级: 集成
    替身: 过期会话引用 blob 的临时项目
  假设 仅过期会话引用某 blob 且无人引用它
  当 先后执行 dry-run 与湿跑 gc pass
  那么 两面报告同一 blob 删除集且湿跑实删

场景: 失败删除计入容量账
  测试:
    过滤: test_blob_sweep_counts_failed_removal_toward_cap
    层级: 单元
    替身: 注入删除失败的临时项目池
  假设 卡死 blob 字节使幸存者总额被顶过软帽
  当 执行 blob 清扫
  那么 帽相按盘上现状继续逐出最老幸存者（无修复时提前停手即红）

场景: unclean 提示与清扫对账
  测试:
    过滤: test_unclean_notice_reconciled_after_sweep
    层级: 单元
    替身: 临时 store 加回拨会话
  假设 unclean 提示所指候选被启动清扫删除
  当 清扫落地后执行对账
  那么 指向已删候选的提示撤销而幸存候选的提示保留


场景: unix 反斜杠文件名存储形保真
  测试:
    过滤: test_storage_path_preserves_unix_backslash_filename
    层级: 集成
  假设 workspace 内存在名字含反斜杠的合法 unix 文件
  当 storage_path 与 resolve_path 往返（FH-2 存储形分隔符归一收窄后）
  那么 unix 面名字逐字节保真（windows 面分隔符归一语义不变）

场景: 同内容臂校验 blob 在盘
  测试:
    过滤: test_unchanged_backup_verifies_blob_present
    层级: 集成
  假设 路径内容 hash 与台账一致但其 blob 已被软帽淘汰
  当 写前备份「内容相同」臂触发
  那么 blob 在盘校验失败即就地补写（不走 Unchanged 短路）且 restore 可用

场景: 快照 blob 写失败回退旧条目
  测试:
    过滤: test_snapshot_blob_write_failure_keeps_previous
    层级: 集成
  假设 文件已改但 snapshot_existing 的 blob 写失败（只读池）
  当 snapshot_files 返回
  那么 该路径条目回退 previous_entry（不携带无盘 blob 的新 hash）

场景: mark 扫描跳过早于最老 blob 的会话
  测试:
    过滤: test_referenced_mark_skips_sessions_older_than_oldest_blob
    层级: 单元
  假设 池内最老 blob mtime 为 T，存在 mtime 早于 T 的会话文件
  当 构建 referenced mark
  那么 早于 T 的会话文件不被读取（计数可见）且 mark 等价集不变（含新会话引用全保）

场景: 禁用引擎 /rewind 出不可用提示
  测试:
    过滤: test_rewind_picker_disabled_engine_notice
    层级: 单元
  假设 引擎存在但 set_enabled(false)
  当 打开 /rewind picker
  那么 出 checkpointing 不可用提示且不打开 picker（与 apply 面对称）

场景: 缺席删除臂跳过非 regular 路径
  测试:
    过滤: test_restore_absent_skips_non_regular
    层级: 集成
  假设 见证出生的路径现为 symlink
  当 缺席恢复臂执行 non-regular 探测
  那么 跳过并计 NON_REGULAR（不直删链接，与 present 臂纪律对齐）

## 问题

- [x] 对话回退为何用 fork 而非截断？已裁决：003 append-only 是红线不变量，fork 派生分支
  语义等价且保留完整历史（CC 截断对话是其 transcript 非树形所致，shadow 会话天生是树）
- [x] 快照为何逐回合而非逐 prompt 草稿？已裁决：shadow 无草稿态，回合是唯一提交边界；
  CC 每 prompt 一检查点与 shadow 每回合一检查点在各自入口模型下等价
- [x] 备份失败为何 fail-open？已裁决：CC trackEdit 与 codex-rewind 均为尽力而为——备份是
  安全网不是闸门，阻断写工具会把可恢复性问题升级为可用性问题
