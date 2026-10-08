spec: task
name: "shadow-232-additional-working-dirs"
inherits: project
tags: [workspace, slash-commands, cc-parity, hooks, session-persistence, sandbox, done]
depends: [shadow-008-config-layer, shadow-013-hooks-system, shadow-228-hot-reload-wiring, shadow-230-cd-primitive-cwd-changed-hook]
estimate: 3d
---

## 意图

让 shadow 像 CC 一样通过 `/add-dir` 把多个目录并入会话工作域（2026-10-03 用户定夺立项；PRD 无多目录
条目，本约是 CC 对齐增量）。会话内 `/add-dir <path>` 把目录并入会话附加目录集：隔离沙箱
模式 bash 可达域与 lexical 边界扩张、附加目录的项目指令与 skills 并入发现链、`dir_added`
以词汇表第 23 个事件接入、集合随会话 JSONL 持久化（resume 恢复、fork 继承）。CC 取证：
`/add-dir`=expandPath→resolve→stat 校验→已在工作目录内则幂等拒绝→permission update
addDirectories→CLAUDE.md/skills/MCP roots 三发现链跟随→可选 remember 持久化；CLI 有同名
flag（"Additional directories to allow tool access to"），配置键
`permissions.additionalDirectories`。边界语义定夺为权限域扩张（A 案）：LocalDirect 下文件
工具本无目录墙，`/add-dir` 不引入白名单执法；生效面=隔离模式挂载扩张+指令/skills 加载域+
会话登记展示。交互形态定夺为直接加+notice（无确认卡、无 remember 三选项）。

## 已定决策

- **`/add-dir` 命令面**：shadow-commands `Builtin` 增 `AddDir`，dispatcher 注册名 `add-dir`
  （description=`Add a new working directory`，CC 同文）；interactive 路由臂 host-driven
  （`SubmitRoute::AddDir`，`SubmitRoute::Cd` 同款 idle-only，mid-turn 提交拒绝出提示）；
  非交互 dispatcher 回退 usage 契约文案；Minimal 保留（CC minimal 帮助明列 `--add-dir`
  为显式上下文入口，不入 `MINIMAL_FILTERED_BUILTINS`，`dispatcher_for_profile` 的 Minimal
  表加行锁步）。
- **校验语义 CC 对齐**：`~` 前缀展开为家目录；相对路径以会话 cwd resolve；目标必须存在且
  为目录（文件目标报 `Not a directory: ` 前缀错误行，`/cd` 同文同门）；成功路径
  canonicalize（符号链接解析，pwd -P 对齐）；canonicalize 非 NotFound 错误报 cannot access
  分类（230 评审修订同族）；目标已在会话 cwd 内或已在附加目录集内则幂等拒绝（错误行
  `Already within a working directory: <path>`，CC alreadyInWorkingDirectory 同语义）；
  bare `/add-dir` 显示当前工作目录列表（cwd 标注+附加目录逐行）且零变更零 fire
  （bare `/cd` 显示当前同款惯例；CC 无参弹输入表单记分歧）。
- **成功 notice 形态（2026-10-03 用户批准）**：直接加无确认卡——成功落屏
  `Added <path> as a working directory for this session.`（CC 同文）+ `Working directories:`
  列表（cwd 标注 `(cwd)`、附加目录逐行）；无 remember 三选项（持久化走配置键，CC 记分歧）。
- **附加目录传递形状=共享槽**：`ToolContext` 增附加目录共享槽（`CwdSlot` 同族
  `Arc<RwLock<Vec<PathBuf>>>`，canonicalize 去重、追加单点）；子代理 `child_context_for`
  现读当前集合；`/cd` 换目录不清除附加目录集（CC additionalDirectories 独立于 cwd）；
  附加目录不是 chdir——bash 工具 cwd 保持会话目录。2026-10-03 评审修订：槽收敛为
  全系统唯一真源——`CoreSandboxGate` 构造持同一槽的克隆（装配入口创建一份、编译器
  强制双向注入），trait `add_working_root` 连同门自有 RwLock 副本退役（双真源四点
  成对双写是静默漂移温床）；会话切换三面（`/resume` 拾取臂、fork 臂、rewind 臂）经
  `resume_into_session` 以目标会话快照 REPLACE（非 union——前会话残留泄漏进后会话
  工具域且会经下次快照写穿污染目标会话 JSONL）；空快照集同时清槽与指令层；切换后
  prompt 经 `toolset_changed_rebuild` 重组装（恢复层只到槽不重组装则模型永不可见，
  `--continue` 启动期由种子面重组装覆盖）。
- **沙箱扩根（隔离模式生效面）**：`CoreSandboxGate` 增附加根共享槽；`check_path` 判定集
  并入附加根（writable 语义）；`exec_with_mounts` 每次执行把附加根并入 writable 挂载声明
  （032 exec-mount 面，memory store 先例）；LocalDirect 下 `check_path` 直通语义不变
  （权限域扩张定夺，不设目录墙）；`SandboxConfig` 构造冻结面不动。2026-10-03 评审
  修订：执行声明并入附加根前做存在性过滤——根在会话中途被删（tmp 清理/网络卷卸载）
  时降级为「未挂载」，绝不以缺失 `--bind` 源毒杀每一次执行（restore 存在性过滤只护
  resume 路径，会话内删除的自愈在 exec 面）。
- **项目指令加载=追加层**：主指令链 159/171 first-set-wins 冻结纪律不动；附加目录的
  AGENTS.md/CLAUDE.md 链进共享追加槽（prompt 组装面与 `compose_child_prefix` 同读）；
  启动面（`--add-dir` flag/配置键）在指令组装时并入，运行时 `/add-dir` 成功臂追加槽并经
  `toolset_changed_rebuild` 重组装（228 单点，230 `/cd` 重建同族），前缀漂移归因
  `SystemPromptChanged`；附加根无指令文档时追加层为空串（零字节引入）。2026-10-03
  评审修订：`/reload` 与附加根 watcher 触发的 auto-apply 每轮以当前根树重组装追加层
  （重组装文本变化加入重建条件——附加根 watcher 存在的意义就是让编辑过的
  AGENTS.md/CLAUDE.md 到达 prompt，只重扫 skills 层则槽文本冻结在 `/add-dir` 时刻）；
  空主链取层文本 verbatim（无前导孤儿空行，`\n\n` 拼接仅用于非空主链）。
  2026-10-05 批2修订：附加根 watcher 谓词放行附加根层指令文档
  （AGENTS.md/CLAUDE.md，第三方复审 cli NEW-1——旧谓词只认 skills/agents 与配置文件，
  附加根 AGENTS.md 编辑永不唤醒 auto-apply，232 承诺不可达）；场景测试改走真实
  watcher 信号链（直接调 `apply_session_reload` 绕过谓词=假绿）。
  同批：追加层指令收集限定在附加根本身域内——`discover_project_context(root, …)`
  的向上祖先链不得越过附加根（兄弟目录把仓库根/文件系统根的 AGENTS.md 重收进
  追加层=主链重复注入；无 git 根时收集到 `/`=越界注入，第三方复审 NI-1）；
  `child_context_for` 显式共享父 `additional_dirs`/`additional_context` 双槽
  （第三方复审 SB-7，四处同源一并清）。
- **skills 发现随附加根**：`.shadow/skills`/`.shadow/agents` 发现面扫描根集=会话 cwd+附加
  目录集（每根同形），结果并入 228 既有应用面（激活门与提示清单一真）；`/reload` 扫描面
  同样覆盖附加根。2026-10-03 评审修订：全局 skills 层只随首根（cwd）扫一次——全局层
  对每根恒同，逐根重扫既倍增 I/O 也把同一坏技能的告警行按根数逐字复制。
- **watcher 盯附加根**：附加目录各挂一个 extension watcher（230 spawn/retire 句柄机制，
  Model 持有句柄集）；`/add-dir` 成功臂为该根重臂 watcher 并做 discovery-only 重基线
  （230 重挂根同款，不应用不 fire）；`/cd` 主根重挂不触碰附加根句柄；会话退出全句柄
  退役。2026-10-03 评审修订：退役面落事件循环出口本体（非进程退出隐式兜底），字段
  文档与代码一致；combiner 发送端以借用形传入 apply 臂（每次 join 克隆自臂，无
  「首目录用尽发送端」的假状态机形状）。
- **词汇表 22→23**：`HookEvent` 增 `DirAdded`（as_str 蛇形 `dir_added`）；三分区
  **21+2+0**（可达 20+`DirAdded`，`externally_produced_events` 保持
  [`ConfigChange`,`SessionEnd`]，不可达集=∅）；`DirAdded` 生产者是 core
  `add_working_dir` 单点（`set_working_dir` 同族），经 `fire_host_event` 派发入直 fire
  名册（无 `HookFace` 枚举变体，不经锚映射）；决策矩阵 `dir_added` 零杠杆
  （`allowed_decisions` 默认臂）；shadow-config 拒配派生面自动=∅、全 23 放行。
- **fire 语义**：`/add-dir` 成功臂 awaited 恰一次（230 `cwd_changed` 同族），10s 帽、失败
  经返回值浮出为警告行、不阻塞加目录；payload 携 `path`（新加目录）与 `dirs`（当前全集合）
  （`HookContext` 增字段，stdin JSON 同名键；`old_cwd/new_cwd` 同族先例）；hook 进程工作
  目录=会话 cwd（不切换）；无杠杆 blocked 公告按 Ran 记录（079 语义）；hooks 未装零开销
  旁路。
- **会话持久化=快照式 wire 事件**：`EventKind` 增 `WorkspaceDirsChanged { dirs }`（serde
  蛇形 `workspace_dirs_changed`，纯新增 kind，v28=`SESSION_VERSION_WORKSPACE_DIRS`；
  header 不动，旧文件无该 kind 自然可读，shadow-contract ledger+迁移链登记，旧读者拒 v28
  文件为 version-too-new 分类拒绝）；装配面（flag/配置键种子非空时）与每次 `/add-dir`
  成功臂各落一条全集合快照；resume 取最后一条恢复全集（种子集含 flag/配置键贡献）；
  fork 经父前缀重放自然继承；pre-v28 会话恢复为空集。2026-10-03 评审修订：持久化
  收敛单 helper（基线读+变更比对+落盘一点，写入点无法漏带基线）；基线读走 store
  链式尾扫（逐文件原始行扫、后代优先，不做整会话 `resume` 加载）；文件头版本低于
  v28 时持久化面**拒绝并告警**（append 投影会按文件自身版本静默 OMIT 该行，header
  永不升级——不拒绝则操作者得到一次下次 resume 不兑现的假成功）；恢复面丢弃不可解析
  根逐条出告警行（静默收缩工具域是操作者一次边界拒绝后才发现的谎言）。
- **入口面**：CLI flag `--add-dir <directories...>`（多值，CC 同名 flag 同帮助文
  "Additional directories to allow tool access to"）在 run/interactive/serve 三装配面生效
  （装配期 canonicalize 校验，坏目录出警告行不阻塞启动）；rpc 不接（`/cd` 同纪律）；
  `/add-dir` 斜杠命令仅 interactive。配置键 `[workspace] additional_directories = [...]`
  （安全键级：project 层剥除——项目仓库不得自行扩权，trusted local/global/managed 层可设；
  序列化展示脱敏走 `redact_security` 单源）；flag、配置键、运行时 `/add-dir` 三源并集进
  同一槽，canonicalize 去重。
- **file-history 零改动**：附加目录内编辑走 193 `storage_path` verbatim 绝对路径分支
  （cwd 外路径原样存储），blob 池、restore、清扫面零改动。
- **CC 无对应物记分歧**：无 `/remove-dir`（v1 只进不出）、无 dir_added hook 事件
  （shadow 超集能力）、无参表单+目录补全（shadow bare=显示列表）、MCP roots 通知不进 v1。
- **文档归真**：`shadow-013` 修订注（事件集 23）；`shadow-228` 修订注（发现/扫描根集扩
  附加根）；docs/protocol/protocol.md 记 `workspace_dirs_changed`（v28）。

- 恢复面 watcher 重臂（2026-10-05 批3c修订，第三方复审 cli NEW-2）：resume/fork/picker 三
  恢复面在 `restore_additional_dirs` 换装附加根后重臂扩展 reload watcher（退出旧任务+按新根集
  spawn 同款 admit_root_docs 装配）——恢复后新附加根内扩展文件变更照常触发热加载，不再只盯启动根集

## 边界

### 允许修改
- crates/shadow-hooks/src/**（event.rs 词汇表+矩阵、tests）
- crates/shadow-config/src/**（[workspace] 键+安全键清单+tests）
- crates/shadow-core/src/**（ToolContext 附加目录槽、agent add_working_dir 与 fire 名册、
  prompt 追加层、subagent child prefix、filehistory 测试、tests）
- crates/shadow-commands/src/**（Builtin::AddDir + dispatcher 注册 + tests）
- crates/shadow-cli/src/**（SubmitRoute::AddDir 臂、add_dir 应用面、--add-dir flag、
  watcher 附加根、reload 扫附加根、四装配面、tests）
- crates/shadow-protocol/src/**（EventKind::WorkspaceDirsChanged + 版本常量 + tests）
- crates/shadow-rollout/src/**（迁移链登记 + tests，如接线需要）
- crates/shadow-contract/src/**（cli 快照 bump + ledger + tests）
- crates/shadow-sandbox/src/**（CoreSandboxGate 附加根槽 + tests）
- crates/shadow-sdk/src/**、crates/shadow-server/src/**（读点机械迁移，如编译需要）
- docs/protocol/protocol.md
- specs/shadow-013*.spec.md、specs/shadow-228*.spec.md（修订注）、
  specs/shadow-230*.spec.md（选择器换绑+修订注）
- CLAUDE.md（测试计数同步）

### 禁止做
- 不做 process.chdir / `std::env::set_current_dir`（附加目录不是 chdir，进程/会话 cwd 不动）
- 不建目录白名单执法（LocalDirect 文件工具不因域外拒绝——权限域扩张，2026-10-03 定夺）
- 不加 `/remove-dir` 与任何目录移除面（v1 只进不出）
- 不把 `/add-dir` 接入 rpc/serve/run 路由（`--add-dir` flag 的 run/interactive/serve 面
  除外）
- 不热换主指令链（159/171 first-set-wins 冻结纪律不动）
- 不改 wire 既有 kind 的 serde 形状（纯新增 `workspace_dirs_changed`）
- 不做 MCP roots 通知（v1 排除）
- 不引入 SQLite/向量检索/Responses API（项目红线）

## 完成条件

### Rule: add-dir-command — /add-dir 命令面与校验

场景: /add-dir 加目录成功并登记（critical）
  标签: critical
  测试:
    过滤: test_add_dir_route_adds_directory_and_lists
    层级: 单元
  假设 会话启动于目录 A，另存在目录 B
  当 提交 `/add-dir B`
  那么 输出含 `Added ` 与 `as a working directory for this session.`，列表含 A（标
    `(cwd)`）与 B，附加目录槽恰含 B 的规范路径

场景: 会话切换以目标快照 REPLACE 非 union（critical）
  标签: critical
  测试:
    过滤: test_resume_replaces_set_never_unions_across_switch
    层级: 单元
  假设 槽持有前会话目录 X，目标会话快照为 {T}
  当 经 restore 面切换会话
  那么 槽恰为 {T}（X 不泄漏）；空快照目标同时清槽与指令层

场景: 切换后 prompt 重组装且恢复层可见（critical）
  标签: critical
  测试:
    过滤: test_resume_switch_replaces_set_and_rebuilds_prompt
    层级: 单元
  假设 目标会话快照根 T 内有 AGENTS.md 指令，槽持前会话残留
  当 经 `resume_into_session` 切换并携层快照
  那么 槽 REPLACE、指令层重组装含 T 的指令、系统 prompt 同样可见且残留层消失

场景: 附加根会话中途被删执行自愈（critical）
  标签: critical
  测试:
    过滤: test_exec_skips_additional_root_deleted_mid_session
    层级: 单元
  假设 隔离沙箱会话已加目录 D，随后 D 自磁盘删除
  当 任意 bash 执行
  那么 执行成功（缺失 `--bind` 源被存在性过滤跳过，工具域不被毒杀）

场景: 附加目录内文件工具可达（隔离沙箱）
  测试:
    过滤: test_add_dir_extends_tools_reach_in_sandbox
    层级: 单元
  假设 隔离沙箱 stance 会话装好 read 工具，B 内有文件 f
  当 `/add-dir B` 后 read f 的绝对路径
  那么 边界检查通过且文件内容返回

场景: 相对路径与符号链接规范解析
  测试:
    过滤: test_add_dir_route_resolves_relative_and_canonical
    层级: 单元
  假设 目录 A 下有子目录 B 与指向 B 的符号链接 L
  当 分别以相对路径 `B` 与符号链接 `L` 为参数解析 `/add-dir` 目标
  那么 两者解析为同一规范路径且槽内恰一条（canonicalize 去重）

场景: ~ 前缀展开为家目录
  测试:
    过滤: test_add_dir_route_expands_home_prefix
    层级: 单元
  假设 家目录可解析
  当 提交 `/add-dir ~`
  那么 登记目标为家目录的规范路径

场景: 目标不存在拒绝且零变更（critical）
  标签: critical
  测试:
    过滤: test_add_dir_route_rejects_missing_target
    层级: 单元
  假设 会话目录下不存在名为 missing 的路径
  当 提交 `/add-dir missing`
  那么 输出显式错误行，附加目录槽为空，`dir_added` 零 fire，零 wire 事件

场景: 非 UTF-8 目标门拒（critical）
  标签: critical
  测试:
    过滤: test_add_dir_rejects_non_utf8_target
    层级: 单元
  假设 目录 A 下有非 UTF-8 名目录与指向它的符号链接 L
  当 以 `L` 为参数解析 `/add-dir` 目标
  那么 分类拒绝 `not a valid UTF-8 path: ` 且零登记（快照 ride JSONL 文本，有损记录
    会在下次 restore 静默蒸发）

场景: 文件目标拒绝
  测试:
    过滤: test_add_dir_route_rejects_file_target
    层级: 单元
  假设 目录 A 下有普通文件 f
  当 提交 `/add-dir f`
  那么 错误行含 `Not a directory: ` 且槽不变

场景: cwd 内幂等拒绝
  测试:
    过滤: test_add_dir_route_rejects_inside_current_cwd
    层级: 单元
  假设 会话 cwd 为 A，其子目录 B
  当 提交 `/add-dir B`（B 在 A 内）
  那么 错误行含 `Already within a working directory: ` 且槽为空

场景: 重复加幂等拒绝
  测试:
    过滤: test_add_dir_route_rejects_duplicate
    层级: 单元
  假设 B 已在附加目录槽
  当 再次提交 `/add-dir B`
  那么 错误行含 `Already within a working directory: ` 且槽恰一条，零重复 fire

场景: bare /add-dir 显示列表零变更
  测试:
    过滤: test_add_dir_bare_shows_listing_without_change
    层级: 单元
  假设 会话 cwd 为 A 且槽含 B
  当 提交 `/add-dir`（空参）
  那么 输出列表含 A（标 `(cwd)`）与 B，槽不变，零 fire 零 wire 事件

场景: mid-turn 提交拒绝
  测试:
    过滤: test_add_dir_midturn_refused_with_notice
    层级: 单元
  假设 回合运行中
  当 提交 `/add-dir <dir>`
  那么 出 idle-only 提示 notice，槽不变，零 fire

场景: Minimal 保留 add-dir
  测试:
    过滤: test_add_dir_allowed_under_minimal_profile
    层级: 单元
  假设 Minimal profile 的 `dispatcher_for_profile`
  当 查命令表
  那么 `add-dir` 在表且 `MINIMAL_FILTERED_BUILTINS` 不含 `add-dir`

场景: 非交互 dispatcher 回退 usage
  测试:
    过滤: test_add_dir_builtin_reports_usage_contract
    层级: 单元
  假设 无会话的裸 dispatcher
  当 dispatch `add-dir` 带目录参数
  那么 输出 usage 契约文案（交互面提示），零目录变更

### Rule: workspace-slot — 附加目录传递形状

场景: /cd 不清除附加目录（critical）
  标签: critical
  测试:
    过滤: test_cd_keeps_additional_dirs
    层级: 单元
  假设 会话槽含 B，另有目录 C
  当 `/cd C` 完成后再查槽
  那么 槽仍恰含 B（附加目录集独立于 cwd）

场景: 子代理上下文现读附加根
  测试:
    过滤: test_child_context_sees_additional_dirs
    层级: 单元
  假设 会话启动于 A，子代理 spec 可解析
  当 `/add-dir B` 后构建 `child_context_for`
  那么 子上下文 `ToolContext` 附加目录槽含 B（共享槽现读）
    （2026-10-05 批2修订：断言对象改为**经 `child_context_for` 构建的子上下文**——
    旧测试只断言 `context.clone()` 共享，未打在声称的 API 上，第三方复审 SB-7）

场景: 沙箱边界判附加根内通过
  测试:
    过滤: test_sandbox_check_path_admits_additional_root
    层级: 单元
  假设 隔离模式沙箱 writable 挂载为 A，附加根槽含 B
  当 `check_path` 判 B 内路径
  那么 通过（判定集=配置挂载+附加根）

场景: 沙箱执行声明附加根挂载
  测试:
    过滤: test_sandbox_exec_declares_additional_root_mounts
    层级: 单元
  假设 隔离模式沙箱附加根槽含 B
  当 一次 bash 执行走 `exec_with_mounts`
  那么 挂载声明含 B（writable 语义）且调用方自声明挂载不丢（032 转发纪律）

场景: LocalDirect 直通语义不变
  测试:
    过滤: test_local_direct_boundary_unchanged_by_additional_dirs
    层级: 单元
  假设 LocalDirect 模式沙箱
  当 `check_path` 判附加根外路径
  那么 直通通过（权限域扩张定夺：不因未加目录而拒绝，加目录也不设新墙）

场景: file-history 附加目录 verbatim 备份
  测试:
    过滤: test_additional_dir_edit_backs_up_verbatim
    层级: 单元
  假设 附加目录 B 内有文件 f 且 checkpointing 开启
  当 编辑工具写 f
  那么 blob 落项目池且存储路径为 f 的 verbatim 绝对路径（193 路径纪律，cwd 外不相对化）

### Rule: instructions-linkage — 项目指令追加层

场景: /reload 以当前根树重组装附加层（critical）
  标签: critical
  测试:
    过滤: test_reload_recomposes_additional_instruction_layer
    层级: 单元
  假设 附加根 R 的 AGENTS.md 已编辑为 v2 且 `/add-dir` 时层文本为 v1
  当 `/reload`（含 watcher 触发的 auto-apply）执行
  那么 层文本重组装为 v2 且 prompt_changed 成立（层变化加入重建条件；空根集同时清层）

场景: 启动 flag 指令链并入
  测试:
    过滤: test_add_dir_flag_loads_additional_instructions
    层级: 集成
  假设 B 树布置 `.shadow/AGENTS.md`，以 `--add-dir B` 启动 run 模式
  当 系统提示组装完成
  那么 提示含 B 树指令文档内容

场景: 运行时追加层重组装生效（critical）
  标签: critical
  测试:
    过滤: test_add_dir_appends_instruction_layer_on_rebuild
    层级: 单元
  假设 B 树布置 `.shadow/AGENTS.md`，会话已构建系统提示
  当 `/add-dir B` 触发 `toolset_changed_rebuild` 重组装
  那么 重组装后的提示含 B 树指令内容且前缀漂移归因 `SystemPromptChanged`

场景: 附加根 AGENTS.md 编辑唤醒 auto-apply（2026-10-05 批2修订）
  测试:
    过滤: test_additional_root_agents_edit_triggers_auto_reload
    层级: 集成
  假设 会话已 `/add-dir B`（watcher 已挂）
  当 编辑 B/AGENTS.md 经真实 watcher 信号链到达 idle wake
  那么 auto-apply 触发且追加层重组装含新文本（谓词 `watcher_relevant_path`
    对附加根层指令文档放行）

场景: 追加层不重收祖先链（2026-10-05 批2修订）
  测试:
    过滤: test_additional_layer_no_ancestor_recollect
    层级: 集成
  假设 cwd=`/repo/crates/a` 且 `/repo/AGENTS.md` 存在，`/add-dir /repo/crates/b`
  当 组装主链与追加层
  那么 `/repo/AGENTS.md` 恰出现一次（追加层收集不越过附加根域）；无 git 根的
    附加根不向上收集到文件系统根

场景: 子代理前缀含追加层
  测试:
    过滤: test_child_prefix_carries_additional_layer
    层级: 单元
  假设 附加目录追加层已置
  当 `compose_child_prefix` 渲染子前缀
  那么 项目上下文层含追加层内容（主链快照不变）

场景: 主链冻结纪律保持
  测试:
    过滤: test_main_instruction_chain_stays_first_set_wins
    层级: 单元
  假设 主链快照已冻结
  当 `/add-dir` 只追加附加层
  那么 主链快照字节不变（159/171 first-set-wins 不被运行时改写）

### Rule: discovery-linkage — skills 与 watcher 随附加根

场景: 附加根 skills 进发现集
  测试:
    过滤: test_add_dir_discovers_additional_root_skills
    层级: 单元
  假设 B 树布置 `.shadow/skills/extra/SKILL.md`
  当 `/add-dir B` 后执行发现应用面
  那么 该 skill 经 228 应用面进激活门发现集且提示清单列它，agents 发现面同走 `.shadow/agents` 根集

场景: watcher 盯附加根（critical）
  标签: critical
  测试:
    过滤: test_add_dir_watches_additional_root
    层级: 集成
  假设 装好 watcher 的会话 `/add-dir B`，B 树与文件先于 spawn 布置
  当 B 树 touch 触发面文件、未加目录 C 树 touch 同类文件
  那么 B 树事件送达热加载信号、C 树事件轮询窗内零信号，句柄集含该根（spawn/retire 机制）

场景: /reload 扫描附加根
  测试:
    过滤: test_reload_scans_additional_roots
    层级: 集成
  假设 会话槽含 B，B 树布置 `.shadow/skills/late/SKILL.md`
  当 执行 `/reload`
  那么 late skill 进应用集（扫描根集=cwd+附加根）

### Rule: dir-added-face — dir_added hook 面

场景: 词汇表恰 23 个事件（critical）
  标签: critical
  测试:
    过滤: test_hook_event_vocabulary_is_twenty_three
    层级: 单元
  假设 `HookEvent` 枚举
  当 取 `all()` 全表并逐一 `as_str`
  那么 恰 23 个变体且含蛇形名 `dir_added`

场景: 三分区 21+2+0 零重叠（critical）
  标签: critical
  测试:
    过滤: test_partition_is_twenty_one_reachable_two_external_zero_unreachable
    层级: 单元
  假设 词汇表 23 事件
  当 取 `reachable_events` 与 `externally_produced_events` 两集
  那么 可达恰 21（含 `DirAdded`）、外生产恰 [`ConfigChange`, `SessionEnd`]、
    不可达集为空且三集零重叠

场景: core 面分区与词汇表同源
  测试:
    过滤: test_hook_face_partitions_match_dir_added_addition
    层级: 单元
  假设 core 直 fire 名册与锚映射表
  当 对 23 事件做面映射分区断言
  那么 21 个可达事件各有 core 生产面（`DirAdded` 入直 fire 名册且不落锚映射）、
    2 个外生产事件无 core 面、零事件漏配

场景: dir_added 决策杠杆为零
  测试:
    过滤: test_allowed_decisions_dir_added_has_no_levers
    层级: 单元
  假设 `allowed_decisions` 表驱动单源
  当 查询 `dir_added`
  那么 `can_block`/`can_rewrite`/`can_feedback` 全 false

场景: 全部 23 事件可配置（critical）
  标签: critical
  测试:
    过滤: test_hooks_config_accepts_all_twenty_three_events
    层级: 单元
  假设 shadow-config 装载器
  当 对 23 个事件逐一解析 `[hooks.<event>]` 段
  那么 零分类启动错误且 `hooks_unreachable_events` 派生为空集

场景: /add-dir awaited fire 恰一次携 payload（critical）
  标签: critical
  测试:
    过滤: test_add_dir_fires_dir_added_once_with_payload
    层级: 单元
  假设 装 stdin 记录器脚本为 `dir_added` hook 的会话
  当 `/add-dir B`（此前槽已含 C）
  那么 hook 恰执行一次，stdin JSON 含 `event=dir_added`、`path=B`、`dirs` 含 B 与 C，
    且 hook 进程工作目录为会话 cwd

场景: hook 失败不阻塞加目录
  测试:
    过滤: test_add_dir_succeeds_when_dir_added_hook_fails
    层级: 单元
  假设 `dir_added` hook 以非零码退出
  当 `/add-dir B`
  那么 槽仍收入 B 且失败经返回值浮出（路由臂警告行来源），加目录不被阻塞

场景: 未装 hooks 零 fire
  测试:
    过滤: test_add_dir_without_hooks_skips_dir_added_fire
    层级: 单元
  假设 未装任何 hook 的会话
  当 `/add-dir B`
  那么 零派发（slot 空旁路），加目录照常完成

### Rule: persistence — 快照式持久化

场景: 事件落 JSONL 且 resume 恢复（critical）
  标签: critical
  测试:
    过滤: test_workspace_dirs_event_persists_and_resume_restores
    层级: 集成
  假设 以 `--add-dir B` 启动的会话又 `/add-dir C`
  当 会话文件落两条 `workspace_dirs_changed` 快照且 resume
  那么 恢复集恰为 {B, C}（最后一条快照为单一真源）

场景: fork 继承父链集合
  测试:
    过滤: test_fork_inherits_workspace_dirs
    层级: 单元
  假设 父会话快照含 B
  当 fork 子会话并重放父前缀
  那么 子会话恢复集含 B

场景: pre-v28 会话恢复空集
  测试:
    过滤: test_resume_pre_v28_session_restores_empty_dirs
    层级: 单元
  假设 旧版本会话文件（无 `workspace_dirs_changed` 行）
  当 resume
  那么 恢复集为空且零错误（纯新增 kind：旧文件不含该行，解析零失败）

场景: pre-v28 头拒绝快照并告警（critical）
  标签: critical
  测试:
    过滤: test_persist_refuses_pre_v28_header_with_reason
    层级: 单元
  假设 会话文件头版本为 27（append 投影会按文件版本静默 OMIT v28 行，header 永不
    升级）
  当 `/add-dir` 成功臂尝试落快照
  那么 持久化面拒绝且告警行含 `wire v27`（绝不断言一个下次 resume 不兑现的成功）

场景: 不变集合不重写快照
  测试:
    过滤: test_persist_idempotent_on_unchanged_set
    层级: 单元
  假设 会话已落快照 {B}
  当 以同一集合再次持久化
  那么 会话文件快照行数仍为 1（基线比对在单 helper 内，写入点无法漏带）

场景: 恢复丢弃不可解析根逐条告警（critical）
  标签: critical
  测试:
    过滤: test_restore_warns_on_unresolvable_root
    层级: 单元
  假设 快照记录 {gone, live}，其中 gone 已不在磁盘
  当 restore
  那么 恢复集为 {live} 且告警行恰一条、含 `no longer resolves`

场景: v28 迁移链登记与旧读者拒绝
  测试:
    过滤: test_v28_registered_in_migration_chain
    层级: 单元
  假设 shadow-contract ledger 与迁移链
  当 注册 v28 步并以旧版本读者读 v28 文件
  那么 拒绝为 version-too-new 分类错误（非 mid-stream 反序列化失败）

### Rule: cli-surface — flag、配置键与 contract 随迁

场景: flag 预置种子集（critical）
  标签: critical
  测试:
    过滤: test_add_dir_flag_seeds_startup_dirs
    层级: 集成
  假设 以 `--add-dir B --add-dir C` 启动
  当 装配完成
  那么 附加目录槽恰含 B 与 C 的规范路径，且种子非空时快照事件落会话文件

场景: 坏目录 flag 出警告不阻塞
  测试:
    过滤: test_add_dir_flag_bad_dir_warns_not_blocks
    层级: 单元
  假设 `--add-dir` 携不存在路径
  当 装配完成
  那么 出警告行且启动继续，槽不含坏路径

场景: 装配面守卫
  测试:
    过滤: test_flag_wired_at_assembly_faces
    层级: 单元
  假设 run/interactive/serve 三装配面
  当 逐面检查 flag 消费接线
  那么 三面同型接线（rpc 零接线），守卫钉住装配点

场景: 配置键装载
  测试:
    过滤: test_workspace_additional_directories_config_loads
    层级: 单元
  假设 trusted 层 shadow.toml 写 `[workspace] additional_directories = [...]`
  当 配置装载
  那么 键值进合并配置且不进安全键拒绝账

场景: project 层剥除（critical）
  标签: critical
  测试:
    过滤: test_workspace_additional_directories_stripped_from_project_layer
    层级: 单元
  假设 project 层 shadow.toml 写 `[workspace] additional_directories`
  当 6 层合并
  那么 该键被剥除进拒绝账（项目仓库不得自行扩权），序列化展示走 `redact_security` 单源

场景: cli contract 快照随迁
  测试:
    过滤: test_cli_contract_snapshot_covers_add_dir_flag
    层级: 单元
  假设 shadow-contract CLI 快照
  当 快照版本 bump 且冻结面比对
  那么 `--add-dir` 入冻结面、版本一致、三处既有消费测试随迁通过

### Rule: doc-truth — 文档归真

场景: 文档归真（critical）
  标签: critical
  测试:
    过滤: test_docs_record_add_dir_semantics
    层级: 单元
  假设 docs/protocol/protocol.md、specs/shadow-013、specs/shadow-228
  当 文本守卫扫描归真标记
  那么 protocol.md 记 `workspace_dirs_changed`（v28）；013 含事件集 23 修订注；228 含
    发现/扫描根集扩附加根修订注

## 排除范围

- `/remove-dir` 与任何目录移除面（CC 无对应命令记分歧）
- MCP roots 通知（226 roots 面不动）
- CC 无参输入表单+目录补全、加后 remember 三选项卡（交互形态已定夺：直接加+notice）
- serve WS 控制面的 add-dir 帧（webui 远程加目录）
- worktree 体系（CC EnterWorktree/ExitWorktree chdir 面）
- 附加目录的 lua 沙箱根扩张（227 Project 层 root 独立）
- 目录白名单执法（LocalDirect 域外拒绝——权限域扩张定夺的反面，永不进）
- cwd 的会话持久化（230 排除项保持，另案再议）

场景: 恢复附加根后扩展文件变更触发热加载
  测试:
    过滤: test_resume_rearms_extension_watcher
    层级: 单元
  假设 目标会话记录附加根 R 且恢复前 watcher 未覆盖 R
  当 resume 换装完成
  那么 watcher 覆盖 R——R 内扩展文件变更照常触发热加载（旧根任务退出，不双臂）
