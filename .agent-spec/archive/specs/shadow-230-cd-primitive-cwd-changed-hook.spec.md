spec: task
name: "shadow-230-cd-primitive-cwd-changed-hook"
inherits: project
tags: [hooks, cwd, slash-commands, cc-parity, event-vocabulary, done]
depends: [shadow-013-hooks-system, shadow-228-hot-reload-wiring, shadow-229-hooks-event-faces-continuation]
estimate: 2d
---

## 意图

兑现 PRD §6.9.1 的 `cwd_changed` 承诺与 CC 的 `/cd` 原语（2026-10-02 定夺拆分：229 事件面
已兑现，`/cd` 原语与 `cwd_changed` 留置本约）。会话内 `/cd <path>` 换工作目录：工具执行面、
冻结提示环境尾、hook 上下文随新目录走；`cwd_changed` 以词汇表第 22 个事件接入核心直 fire 面
（old_cwd/new_cwd payload、await 语义 CC 对齐）。CC 取证（F-8）：`/cd`=resolve→stat 校验→
chdir→清提示与记忆缓存→await hooks(old,new)；payload 仅 `{old_cwd,new_cwd}`，输出面仅
`watchPaths`；第二生产面=persistent shell 副作用检测（pwd -P 回读）——shadow bash 每调用
独立 `sh -c` 无持久会话，该面不适配，env-hook 体系（watchPaths/env 文件）无等价物，分歧记档。

## 已定决策

- **`/cd` 命令面**：shadow-commands `Builtin` 增 `Cd`，dispatcher 注册名 `cd`
  （description=`Change the session working directory`，CC 同文）；interactive 路由臂
  host-driven（`SubmitRoute::Cd`，Rewind/Resume 同款 idle-only，mid-turn 提交拒绝出提示）；
  非交互 dispatcher 回退 usage 契约文案；Minimal 保留（非后台面，不入
  `MINIMAL_FILTERED_BUILTINS`，`dispatcher_for_profile` 的 Minimal 表加行锁步）。
- **校验语义 CC 对齐**：`~` 前缀展开为家目录（可用性适配，CC 不展开记分歧）；相对路径
  以当前会话目录 resolve；目标必须存在且为目录（文件目标报 `Not a directory` 前缀错误行，
  CC 同文）；成功路径 canonicalize（符号链接解析，pwd -P 对齐）；bare `/cd` 显示当前
  目录且零变更零 fire（/effort /rename 同款惯例，CC 空参=refresh 语义记分歧）。
- **`cwd` 传递形状=共享 slot**：`ToolContext.cwd` 从 `PathBuf` 升为内嵌共享 cell
  （session_id/ssh_session 同族：`Arc<RwLock<…>>`，克隆共享、调用点现读当前值）；
  `ToolContext::new(cwd, spill)` 构造签名不变（138 构造点零改动），读点 `.cwd.get()`
  机械迁移；子代理 `child_context_for` 现读当前值，spawn 后的 /cd 不回溯影响运行中子代理。
- **提示面随动**：`/cd` 成功臂以新目录重建冻结 `SessionPromptContext`（`collect_context`
  单源，环境块含 is_git_repository 按新目录重收），prompt 经 `toolset_changed_rebuild`
  重组装（228 单点），前缀漂移归因 `SystemPromptChanged`（非误报），warm-up 能力门照
  228 面（bigmodel `max_tokens:0` 网关限界既有登记，失败出警告行）。
- **词汇表 21→22**：`HookEvent` 增 `CwdChanged`（as_str 蛇形 `cwd_changed`）；三分区
  **20+2+0**（可达 20=19+`CwdChanged`，`externally_produced_events` 保持
  [`ConfigChange`,`SessionEnd`]，不可达集=∅）；core 直 fire 名册 8→9（`CwdChanged`
  的生产者是 core `set_working_dir` 单点，经 `fire_host_event` 派发——与 session_end
  的宿主漏斗同族但生产面在 core，故可达而非外生产；无 `HookFace` 枚举变体，不经
  锚映射）；决策矩阵 `cwd_changed` 零杠杆（CC 输出面仅 watchPaths，shadow 无
  env-hook 消费者=丢弃记分歧）；shadow-config 拒配派生面自动=∅、全 22 放行。
  。 [2026-10-03 修订（随 232）] 全 23 放行计数随 232 的 `DirAdded` 入表演进，
  「全部 22 事件可配置」场景选择器换绑 `test_hooks_config_accepts_all_twenty_three_events`；「词汇表恰 22 个事件」换绑 `test_hook_event_vocabulary_is_twenty_three`、
  「三分区 20+2+0 零重叠」换绑 `test_partition_is_twenty_one_reachable_two_external_zero_unreachable`。
- **fire 语义**：`/cd` 成功臂 awaited 恰一次（CC `await onCwdChangedForHooks` + 229
  PreCompact manual 入口先例），经 `fire_host_event` 单点（10s 帽、失败返回由路由臂出
  警告行、不阻塞换目录）；payload 携 `old_cwd`/`new_cwd`（`HookContext` 增两个
  `Option<PathBuf>` 字段，stdin JSON 带 `old_cwd`/`new_cwd` 键（shadow 既有 `event`
  键词汇保持，不改 CC 的 `hook_event_name` 拼法），FileChanged 的 message
  载路径同族先例）；hook 进程工作目录=新目录；无杠杆 blocked 公告按 Ran 记录（079 语义）；
  hooks 未装零开销旁路。
- **watcher 重挂根**：`/cd` 成功后旧 extension watcher 退役、新根重臂（spawn 返回可退役
  句柄，Model 持有替换；228 死通道退役语义不回归）；`/reload` 扫描根现读新目录
  （reload.rs `face.tool_context.cwd` 现状，测试钉住防回归）。
- **项目工件不热换**：skills/agents/instructions/config 发现结果不随 `/cd` 重建
  （228 `/reload` 域），`/cd` 输出行引导 `/reload` 重扫新树。
- **会话纪律**：零新 wire 事件（`/cd` 落时间线 notice，hook 公告走既有 trail 面）；
  不做 process.chdir（`std::env::set_current_dir` 进程级全局，serve/rpc 多会话纪律）；
  cwd 不持久化（resume 回启动 cwd，另案再议）；rpc/serve/run 不接 `/cd` 路由。
- **PRD 与清单归真**：doc/prd.md §6.9.1 `cwd_changed` 行改「230 兑现」；
  doc/prd-non-v1-inventory.md M2+ 批 5 事件行归真（229 兑现 4 件、230 兑现 `cwd_changed`，
  roadmap 批 7 事件保持未实现如实标注）；`shadow-013` 修订注（事件集 22）；
  `shadow-228` 修订注（HookFace 20 面时点+watcher 重挂根收尾）。
- **2026-10-02 评审清偿修订注（34 findings 批）**：`/cd` 校验面补齐——bare `~` 过公共
  **is_dir 门**、`~\` 反斜缀展开（Windows 分隔符族）、canonicalize 非 ENOENT 错误改
  **cannot access** 分类（NotFound 才报 no such directory）、Windows `\\?\` verbatim
  前缀剥离；同目标 `/cd` **零变化短路**（零 fire 零 rebuild 零 warmup）；watcher 死亡后
  `/cd` **可重臂**（watcher_supported 旗标门替代 is_some 门）；重挂根随根做
  **discovery-only 重基线**（skills/config 基线随新根换，不应用不 fire——首个新树事件
  不再对旧基线整树换装，应用仍留 `/reload` 域）；sandbox 隔离 stance 下目标出 mounts
  出引导警告行；**task 存储根改会话锚定**（`ToolContext` 构造时快照 cwd，tasks 工具与
  CLI sweep 同读冻结根——与 resume 回启动 cwd 的会话纪律同族，tasks 不随 /cd 劈裂）；
  **memory store 保持会话锚定记档**（dream/extraction 读写启动工程 store，分歧档在案）；
  `/cd` 在 `/reload` 之后不再回退提示清单（`shadow-228` 修订注的 layers 回写承载）；
  **footer 根标签随 `/cd` 重算**（`current_branch_in` 以会话 cwd 派生——进程 cwd 在
  不做 process.chdir 的纪律下永不移动，原一次性进程读把标签永久钉在启动目录）。
  新增 Rule: review-fix-230 钉新行为。

## 边界

### 允许修改
- crates/shadow-hooks/src/**（event.rs 词汇表+矩阵、runner.rs/lib.rs、tests）
- crates/shadow-config/src/**（可达集演进+测试）
- crates/shadow-core/src/**（tools/mod.rs cwd slot、agent/mod.rs set_working_dir 与
  fire_host_event、agent/hooks.rs 面、subagent/mod.rs、prompt、tests）
- crates/shadow-commands/src/**（Builtin::Cd + dispatcher 注册 + tests）
- crates/shadow-cli/src/**（interactive SubmitRoute::Cd 臂与校验器、reload watcher 重挂根、
  tests）
- crates/shadow-sdk/src/**、crates/shadow-server/src/**（cwd 读点机械迁移，如编译需要）
- doc/prd.md、doc/prd-non-v1-inventory.md
- specs/shadow-013*.spec.md、specs/shadow-228*.spec.md（修订注）
- CLAUDE.md（测试计数同步）

### 禁止做
- 不做 process.chdir / `std::env::set_current_dir`（进程级全局，多会话纪律）
- 不建 env-hook 体系、不建持久 shell 副作用检测（pwd -P 回读面）
- 不热换 skills/agents/instructions/config 发现结果（228 `/reload` 域）
- 不增 wire `EventKind` 变体（v27 冻结）
- 不把 `/cd` 接入 rpc/serve/run 路由
- 不把 cwd 写入会话持久化（resume 语义不动）
- 不引入 SQLite/向量检索/Responses API（项目红线）

## 完成条件

### Rule: cd-command — /cd 命令面与校验

场景: /cd 换目录且工具随动（critical）
  标签: critical
  测试:
    过滤: test_set_working_dir_swaps_cwd_for_tool_execution
    层级: 单元
  假设 临时目录 A 下建子目录 B，装好 bash 工具的会话启动于 A
  当 对会话应用 `/cd B` 的换目录面
  那么 `tool_context` 的 cwd 为 B 的规范路径，且 bash 工具执行 `pwd` 输出落在 B

场景: 相对路径与符号链接规范解析
  测试:
    过滤: test_cd_route_resolves_relative_and_canonical
    层级: 单元
  假设 目录 A 下有子目录 B 与指向 B 的符号链接 L
  当 分别以相对路径 `B` 与符号链接 `L` 为参数解析 `/cd` 目标
  那么 两者解析为同一规范路径（canonicalize，pwd -P 对齐）

场景: 目标不存在报错且目录不变（critical）
  标签: critical
  测试:
    过滤: test_cd_route_rejects_missing_target
    层级: 单元
  假设 会话目录 A 下不存在名为 missing 的路径
  当 提交 `/cd missing`
  那么 输出显式错误行，cwd 保持 A，`cwd_changed` 零 fire

场景: 文件目标拒绝
  测试:
    过滤: test_cd_route_rejects_file_target
    层级: 单元
  假设 目录 A 下有普通文件 f
  当 提交 `/cd f`
  那么 错误行含 `Not a directory: ` 且 cwd 保持 A

场景: bare /cd 显示当前目录
  测试:
    过滤: test_cd_route_bare_shows_current_directory
    层级: 单元
  假设 会话目录为 A
  当 提交 `/cd`（空参）
  那么 输出行含 A，与 `/effort` `/rename` 的空参显示形态同款（show-current 惯例），
    cwd 不变且 `cwd_changed` 零 fire

场景: ~ 前缀展开为家目录
  测试:
    过滤: test_cd_route_expands_home_prefix
    层级: 单元
  假设 家目录可解析
  当 提交 `/cd ~`
  那么 解析目标为家目录的规范路径

场景: mid-turn 提交拒绝
  测试:
    过滤: test_cd_midturn_refused_with_notice
    层级: 单元
  假设 回合运行中
  当 提交 `/cd <dir>`
  那么 出 idle-only 提示 notice，cwd 不变，零 fire

场景: Minimal 保留 cd
  测试:
    过滤: test_cd_allowed_under_minimal_profile
    层级: 单元
  假设 Minimal profile 的 `dispatcher_for_profile`
  当 查命令表
  那么 `cd` 在表且 `MINIMAL_FILTERED_BUILTINS` 不含 `cd`

场景: 非交互 dispatcher 回退 usage
  测试:
    过滤: test_cd_builtin_reports_usage_contract
    层级: 单元
  假设 无会话的裸 dispatcher
  当 dispatch `cd` 带 `/tmp` 参数
  那么 输出 usage 契约文案（交互面提示），零目录变更

### Rule: cwd-slot — cwd 传递形状

场景: 子代理 spawn 现读新目录
  测试:
    过滤: test_child_context_after_cd_uses_new_cwd
    层级: 单元
  假设 会话启动于 A，子代理 spec 可解析
  当 换目录到 B 后构建 `child_context_for`
  那么 子上下文 cwd 为 B（`child_context_for` 现读共享 slot）

场景: 冻结提示上下文重建
  测试:
    过滤: test_cd_rebuilds_frozen_prompt_context
    层级: 单元
  假设 会话启动于 A（非 git 目录），B 为一 git 仓库根
  当 换目录到 B
  那么 `frozen_prompt_context` 的 cwd 渲染为 B 且环境块 is_git_repository 翻转为真

场景: 前缀漂移归因 SystemPromptChanged
  测试:
    过滤: test_cd_rebuild_marks_system_prompt_changed
    层级: 单元
  假设 会话已构建系统提示
  当 换目录触发 prompt 重组装
  那么 前缀指纹的 system_prompt 分量变化且归因面为 `SystemPromptChanged`（非误报面）

场景: /reload 扫描根现读新树
  测试:
    过滤: test_reload_after_cd_scans_new_tree
    层级: 集成
  假设 新目录 B 下布置 `.shadow/skills/` 树，会话启动于 A
  当 `/cd B` 后执行 `/reload`
  那么 B 树的 skill 被发现、A 树的 skill 不再出现在激活面

场景: watcher 重挂根（critical）
  标签: critical
  测试:
    过滤: test_cd_reroots_extension_watcher
    层级: 集成
  假设 装好 extension watcher 的会话（根=A）
  当 `/cd B` 后在 B 树 touch 触发面文件，随后在 A 树 touch 同类文件
  那么 B 树事件送达 auto 信号、A 树事件在轮询窗内零信号（旧 watcher 已退役）

### Rule: cwd-changed-face — cwd_changed hook 面

场景: 词汇表恰 22 个事件（critical）
  标签: critical
  测试:
    过滤: test_hook_event_vocabulary_is_twenty_three
    层级: 单元
  假设 `HookEvent` 枚举
  当 取 `all()` 全表并逐一 `as_str`
  那么 恰 22 个变体且含蛇形名 `cwd_changed`

场景: 三分区 20+2+0 零重叠（critical）
  标签: critical
  测试:
    过滤: test_partition_is_twenty_one_reachable_two_external_zero_unreachable
    层级: 单元
  假设 词汇表 22 事件
  当 取 `reachable_events` 与 `externally_produced_events` 两集
  那么 可达恰 20（含 `CwdChanged`）、外生产恰 [`ConfigChange`, `SessionEnd`]、
    不可达集为空且三集零重叠

场景: core 面分区与词汇表同源
  测试:
    过滤: test_hook_face_partitions_match_cwd_changed_addition
    层级: 单元
  假设 core 直 fire 名册与锚映射表
  当 对 22 事件做面映射分区断言
  那么 20 个可达事件各有 core 生产面（`CwdChanged` 入直 fire 名册且不落锚映射）、
    2 个外生产事件无 core 面、零事件漏配

场景: cwd_changed 决策杠杆为零
  测试:
    过滤: test_allowed_decisions_cwd_changed_has_no_levers
    层级: 单元
  假设 `allowed_decisions` 表驱动单源
  当 查询 `cwd_changed`
  那么 `can_block`/`can_rewrite`/`can_feedback` 全 false

场景: 全部 22 事件可配置（critical）
  标签: critical
  测试:
    过滤: test_hooks_config_accepts_all_twenty_three_events
    层级: 单元
  假设 shadow-config 装载器
  当 对 22 个事件逐一解析 `[hooks.<event>]` 段
  那么 零分类启动错误且 `hooks_unreachable_events` 派生为空集

场景: /cd awaited fire 恰一次携 old/new（critical）
  标签: critical
  测试:
    过滤: test_cd_fires_cwd_changed_once_with_old_new_payload
    层级: 单元
  假设 装 stdin 记录器脚本为 `cwd_changed` hook 的会话启动于 A
  当 换目录到 B
  那么 hook 恰执行一次，stdin JSON 含 `event=cwd_changed`（shadow 既有输入词汇，
    非 CC 的 `hook_event_name` 键）、`old_cwd=A`、`new_cwd=B`，且 hook 进程工作
    目录为 B

场景: 无杠杆 blocked 公告按 Ran 记录
  测试:
    过滤: test_cwd_changed_block_announcement_records_ran
    层级: 单元
  假设 `cwd_changed` hook 输出 `{"decision":"blocked"}`
  当 `cwd_changed` 事件派发该 hook
  那么 汇总决策为 Continue 且公告按 Ran 记录（079 无杠杆语义保持）

场景: hook 失败不阻塞换目录
  测试:
    过滤: test_cd_succeeds_when_cwd_changed_hook_fails
    层级: 单元
  假设 `cwd_changed` hook 以非零码退出
  当 换目录到 B
  那么 cwd 仍换到 B 且失败经返回值浮出（路由臂警告行来源），换目录不被阻塞

场景: 未装 hooks 零 fire
  测试:
    过滤: test_cd_without_hooks_skips_cwd_changed_fire
    层级: 单元
  假设 未装任何 hook 的会话
  当 换目录到 B
  那么 零派发（slot 空旁路），换目录照常完成

### Rule: doc-truth — 文档归真

场景: PRD 与清单与触达注记归真（critical）
  标签: critical
  测试:
    过滤: test_prd_and_inventory_notes_match_230_semantics
    层级: 单元
  假设 doc/prd.md §6.9.1、doc/prd-non-v1-inventory.md、specs/shadow-013、specs/shadow-228
  当 文本守卫扫描归真标记
  那么 PRD `cwd_changed` 行注记 230 兑现；清单 M2+ 批行标注 229 兑现 4 件与 230 兑现
    `cwd_changed`、roadmap 批 7 事件保持未实现；013 含事件集 22 修订注；228 含
    HookFace 20 面与 watcher 重挂根修订注

### Rule: review-fix-230 — /cd 校验与重挂根清偿

场景: bare ~ 过目录门
  测试:
    过滤: test_cd_bare_tilde_requires_directory
    层级: 单元
  假设 HOME 指向一个普通文件
  当 /cd ~（bare 形式）
  那么 拒绝且报 Not a directory（与常规路径同门），会话 cwd 不动

场景: ~\ 反斜缀按平台展开
  测试:
    过滤: test_cd_tilde_backslash_expansion_helper
    层级: 单元
  假设 home 相对前缀判别助手收到 `~\x` 与 windows 旗标
  当 判别展开
  那么 windows 旗标下按家目录相对处理、unix 下保持字面路径

场景: 非 ENOENT 访问错误改分类
  测试:
    过滤: test_cd_access_error_classification
    层级: 单元
  假设 目标以普通文件为父路径（canonicalize 产 ENOTDIR，非 NotFound）
  当 /cd 该目标
  那么 错误行为 cannot access 分类（no such directory 前缀只属 NotFound）

场景: 同目标 /cd 零变化短路
  测试:
    过滤: test_cd_same_target_noop
    层级: 单元
  假设 目标 canonicalize 后与当前会话 cwd 相同
  当 /cd 该目标
  那么 出提示、零 cwd_changed fire、零提示重组装、零 warm-up 请求

场景: watcher 死亡后 /cd 重臂
  测试:
    过滤: test_cd_rearms_dead_watcher
    层级: 单元
  假设 非 Minimal 会话的 watcher 已死亡（信号通道关闭退役）
  当 /cd 到新目录
  那么 重臂成立（新 rx/stop 在位）而非被 is_some 门短路

场景: 重挂根 discovery-only 重基线
  测试:
    过滤: test_cd_reroot_rebaselines_discovery_only
    层级: 单元
  假设 A 树有 skill 的会话 /cd 到含不同 skill 的 B 树
  当 重挂根执行
  那么 基线随 B 树重发现（不应用、不 fire、零时间线 reload 行）；B 树首事件 diff 不再
    对 A 基线整树换装

场景: sandbox 出 mounts 出引导行
  测试:
    过滤: test_cd_sandbox_outside_mounts_warns
    层级: 单元
  假设 隔离沙箱 stance 的会话 /cd 到 mounts 之外目标
  当 换目录完成
  那么 出引导警告行（工具将 boundary 拒绝与去向提示），换目录本身不阻塞

场景: task 存储根会话锚定
  测试:
    过滤: test_task_store_session_root_anchored
    层级: 单元
  假设 会话构造于 A 后 set_working_dir 到 B
  当 任务工具解析存储路径、CLI sweep 取 cwd
  那么 两侧均读构造时冻结的 A 根（task store 不随 /cd 劈裂）

场景: Windows verbatim 前缀剥离
  测试:
    过滤: test_windows_verbatim_prefix_stripped
    层级: 单元
  假设 剥离助手收到 \\?\\C:\\proj 与 \\\\?\\UNC\\srv\\share 两种形态
  当 规整
  那么 分别得 C:\\proj 与 \\\\srv\\share（unix 输入原样返回）

场景: footer 根标签随 /cd 重算
  测试:
    过滤: test_footer_root_label_follows_cd
    层级: 单元
  假设 会话 /cd 到新目录（非 git 树取短目录名、git 树取分支名）
  当 footer 根标签重算
  那么 标签以新目录派生（非启动目录的冻结值）

场景: /reload 后 /cd 不回退提示清单
  测试:
    过滤: test_cd_after_reload_keeps_listing
    层级: 单元
  假设 /reload 已应用新 skills 清单（live layers 回写，见 shadow-228 修订注）
  当 /cd 到新目录触发重组装
  那么 重组装后的提示仍列 /reload 后的清单（gate 与提示面不分叉）

## 排除范围

- CC env-hook 体系（hook 返回 `watchPaths` 扩充监听、session-env 文件注入）——shadow 无
  等价物，`watchPaths` 丢弃记分歧
- CC persistent shell 副作用检测（exec.ts pwd -P 回读生产面）——shadow bash 每调用独立
  `sh -c` 无持久会话，不适配
- CC 空参 `/cd` 的 refresh 语义（shadow bare=显示当前）
- worktree 体系（CC EnterWorktree/ExitWorktree chdir 面）
- cwd 的会话持久化与 resume 恢复（另案）
- roadmap 批 7 hook 事件（worktree_create/worktree_remove/setup/teammate_idle/
  elicitation/elicitation_result/instructions_loaded）
