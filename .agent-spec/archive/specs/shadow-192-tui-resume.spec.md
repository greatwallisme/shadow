spec: task
name: "TUI /resume 会话恢复完全体"
inherits: project
tags: [tui, resume, session, cli, crash-recovery, done]
depends: [shadow-003-session-persistence, shadow-009-cli-modes]
estimate: 2d
---

## 意图

shadow 的会话恢复机制链完整（`SessionStore::resume` 迁移路径 + 消息重建 + 缓存诊断回种），
但入口面只有 `--resume <uuid>` 一个裸 flag：用户必须精确记忆 UUIDv7，无会话列表、无 picker、
TUI 运行中无法切换会话，与 Claude Code（`-c`/`-r`/应用内 `/resume`）和 codex（`resume` 子命令 +
TUI 内 `/resume` picker）存在整层入口差距。本合约补齐该层并超越两家：会话树行内可见、
中断轮检测提示、崩溃恢复启动检测（两家均无）、fork 一键化（CC 需 CLI flag）。

## 已定决策

- wire：`shadow-protocol` 新增事件臂 `SessionTitleSet { title: String, source: String }`
  （`source` 取值 `user` | `auto`）与 `SessionClosed { reason: String }`；事件臂增加伴随
  `CURRENT_SESSION_VERSION` 13→14，新常量 `SESSION_VERSION_RESUME_SURFACE = 14`（190 v13 先例），
  `shadow-contract` `session_migrations()` 登记 v14 步骤；旧文件不含新臂属合法形态
- 列表单源：`SessionStore::session_summaries()` 是会话元数据列表的唯一入口，返回
  `{ session_id, created_at, parent_id, model, modified, size, event_count, title, first_prompt }`；
  元数据读首行 header（046 单首行纪律）+ `file_stamp`，`event_count` 走既有 stamp 缓存，
  标题取倒序最后一条 `SessionTitleSet`，回退首条 `UserPrompt` 文本截断（120 字符）
- 标题胜出序：`user` 来源标题胜出 `auto`；已存在 `user` 标题后 auto 永不覆盖；
  展示序 标题 → 首提示词回退
- auto-title 触发：仅新会话首次 `TurnCompleted` 且无任何标题事件时触发一次；复用当前
  provider 单例生成 3-7 词标题（模型名走 `model()` 单源，禁硬编码）；provider 失败静默
  不重试不刷屏；resume 的旧会话缺标题不补生成
- `/resume` 词法（TUI，host 路由臂）：无参打开 picker；UUID 精确命中直接恢复；
  标题精确唯一命中直接恢复；标题多命中打开 picker 并预填过滤词；未知 id 输出错误 notice；
  回合运行中输入 `/resume` 输出 notice 且不开 picker（仅 idle 可用，先例 = `/clear` host 臂）
- `/rename <title>` 写入 `SessionTitleSet { source: "user" }`；无参显示当前标题
- picker 模态：状态放 `shadow-tui` `Model`（`mcp_panel`/`status_panel` 先例同型），
  渲染在 shadow-tui，装载/选中/fork 决策全在 `shadow-cli` interactive host；
  每条目两行：标题行 + 元数据行（相对时间 · 消息数 · model · `↳ parent` 树标记 · id 前 8 位）；
  排序 mtime 降序；打字即子序列模糊过滤（142 补全 fuzzy 单源复用）；picker 打开时一次性
  加载 summaries，不做逐帧重扫；超过 `SESSION_SIZE_LIMIT` 的文件跳过
- picker 键位：↑/↓ 移动、Enter 恢复、Esc/Ctrl-C 关闭（模态永不困住操作者）；打字即过滤
  （可打印字符直接进过滤词，CC LogSelector 同型）；动作键用 Ctrl 和弦避免与过滤输入冲突：
  Ctrl+V 预览、Ctrl+R 重命名（CC 同型）、Ctrl+F fork 式恢复
- 恢复语义：Enter 默认原地续写同 id（`store.resume` 既有路径）；`f` 走 `store.fork(selected,
  末 seq)` 派生新 id 挂会话树，父文件不动
- 中断轮检测：恢复装配时事件流末尾为 `TurnStarted`/`UserPrompt` 而无对应 `TurnCompleted`
  则 timeline notice「上一轮在响应前中断」（只读事件词汇表既有臂，不新增臂）
- 崩溃恢复面：干净退出路径（正常退出/双 Ctrl-C/挂断清理）append `SessionClosed`；启动时
  无 `--resume`/`--continue` 且最近会话缺 `SessionClosed` 标记则输出一次性 notice 提示可恢复；
  正常退出在主缓冲打印 `shadow --resume <id|标题>` 恢复命令（CC `printResumeHint` 对齐）
- CLI 面：新增全局 flag `-c/--continue`（当前项目 store 内 mtime 最近会话直接恢复）；
  `--resume` 改为可选值 flag（无值打开 picker，有值按 `/resume` 同词法解析 UUID|标题）；
  `shadow-contract` `cli_surface` 快照 v4→v5 走版本化变更，`tests/cli_contract.rs` 同步
- 启动面 resume 词法（2026-09-29 修订注，shadow-cli 审核 CLI-2/13 定夺）：run/interactive
  启动面的 `--resume <值>` 兑现上行「按 `/resume` 同词法解析 UUID|标题」——
  `resolve_resume_arg` 单源接入启动面；UUID 精确命中直接恢复（含仅头文件与超限文件：
  精确引用属显式意图，放行至 `store.resume` 由其精确错误口径拒绝——仅头文件 0 事件
  恢复是有意设计，resolve_resume_arg 注释随此语义订正，CLI-13）；标题唯一命中恢复；
  标题多命中：interactive 以该标题预填打开 picker、run 分类报错并列出全部命中会话 id
  （退出码 2，不静默选一）；未知标题/无命中：分类报错，run `--json` 出 `{"ok":false,...}`
- 不可读精确引用与词汇单源（2026-09-29 复审修订注，77ec1b2 F-3/F-5）：`--resume <uuid>`
  指向**在项目内但 store 不可服务**的文件（版本过新/损坏/IO）时，`ResumeMatch::Refused`
  携带 store 自身分类词汇拒绝（如 `session <id> has version N, newer than supported M`）
  ——TUI `/resume` 臂、interactive 启动面、run 面 三面同吃该词汇，对在场文件报
  「no session matches」属假话且隐藏升级补救，退役（与 194 降级行 upgrade 提示的
  词汇纪律对齐）；真正不存在的 id 仍为 NotFound。无命中否定词汇单源
  `resume_no_match_message`（`no session matches \`<raw>\``）——TUI 通知、interactive
  启动错误、run 面 report 同一句话（此前 run 面第二措辞
  「matches no session in this project」退役）；歧义命中携带与分类同源的 hits 列表，
  run 面候选清单即分类所见清单（一次扫描，不再对第二次重扫断言多重性）
- 启动面歧义命中的两通道语义（2026-09-29 三审修订注，6f5c037 复审 F-5）：run 面候选
  清单是词法分类的精确相等命中集；interactive 预填走 picker 的 fuzzy 过滤通道（与裸
  `--resume` 同通道，承 142 补全语义），面板可列出精确命中之外的子序列行——两面回答
  的问题不同（无 UI 面的确定分类报错 vs 交互面的渐进过滤）为有意设计，候选 id 清单
  与 picker 行集不要求同集；TUI `/resume` 拒绝臂通知穿「Error resuming: 」操作标签
  与同通道其他失败臂同形（词汇本身不变，6f5c037 复审 F-10）
<!-- lint-ack: decision-coverage — 本条为设计分野记档（有意不同集，不新增行为场景）：TUI 拒绝臂措辞由 test_resume_unreadable_exact_reference_refuses_with_store_message 的分类面钉定，候选集差异属交互通道既有 fuzzy 语义（142），无独立可断言场景 -->
- 预览面：`p` 键渲染选中会话尾部 transcript 只读投影（store 读侧投影文本行，上限 400 行）

## 边界

### Allowed Changes
- crates/shadow-protocol/src/**
- crates/shadow-rollout/src/**
- crates/shadow-contract/src/**
- crates/shadow-cli/src/**
- crates/shadow-tui/src/**
- specs/shadow-192-tui-resume.spec.md

### Forbidden
- 不引入数据库/向量检索/本地模型依赖
- 不硬编码模型名字面量（`model()` 单源纪律）
- 不把 picker 的装载/选中/fork 决策逻辑放进 `shadow-tui`（TUI 只渲染）
- 不跳过迁移路径恢复会话；不绕过 `shadow-contract` 冻结面改 CLI 语义
- 不新增 provider 实例（auto-title 复用当前 provider 单例）
- 不写占位/mock 实现

## 排除范围

- 跨项目会话列举（会话天生 cwd 隔离，无全局索引）
- 会话删除/归档（codex `/archive`、`/delete` 同型面）
- picker 全文深搜（CC Fuse deep-search 同型）
- `--rewind-files` 类文件状态回卷（由 shadow-193-checkpoint-rewind 承接，本合约仅交付 fork 键）
- serve/webui/rpc 侧 resume 面（v1 仅本地 TUI 与 CLI）
- auto-title 的多语言/长度策略调优

## 完成条件

<!-- lint-ack: bdd-rule-grouping — 场景按入口面（picker/词法/标题/fork/预览/崩溃恢复/迁移健壮性）平铺，维度即规则，无需二次分组 -->

场景: 无参 /resume 打开 picker 列出会话
  测试:
    过滤: test_resume_picker_lists_sessions_mtime_desc
    层级: 单元
  假设 store 内存在两个不同 mtime 的会话文件
  当 交互循环提交无参 resume 命令
  那么 picker 打开且条目由 `SessionStore::session_summaries()` 单源装载并按 mtime 降序排列
  并且 每条目含标题回退首提示词与元数据行

场景: picker Enter 原地恢复选中会话
  测试:
    过滤: test_resume_picker_enter_resumes_same_id
    层级: 单元
  假设 store 内存在含 user prompt 与 assistant text 事件的会话
  当 picker 选中该会话并按 Enter
  那么 活动会话 id 不变且消息序列完整重建
  并且 timeline 折叠回放历史

场景: /resume UUID 精确命中直接恢复
  测试:
    过滤: test_resume_arg_uuid_resumes_directly
    层级: 单元
  假设 store 内存在会话 "01980b1a-0000-7000-8000-000000000001"
  当 交互循环提交带该 UUID 参数的 resume 命令
  那么 直接恢复该会话且不打开 picker

场景: /rename 写入 user 标题且列表显示
  测试:
    过滤: test_rename_writes_user_title_event
    层级: 单元
  假设 活动会话存在且无标题
  当 交互循环提交带新标题参数的 rename 命令
  那么 store 追加 SessionTitleSet 且 source 为 user
  并且 session_summaries 返回该标题

场景: auto 标题不覆盖 user 标题
  测试:
    过滤: test_user_title_beats_auto_title
    层级: 单元
    替身: 临时 store 真事件流
  假设 会话已有 source 为 user 的 SessionTitleSet
  当 auto-title 路径评估该会话
  那么 不追加 auto 标题事件

场景: 首回合后自动生成标题
  测试:
    过滤: test_auto_title_after_first_turn
    层级: 单元
  假设 新会话无任何标题事件且 provider 可用
  当 首个 TurnCompleted 到达
  那么 store 追加恰好一条 source 为 auto 的 SessionTitleSet
  并且 标题词数在 3 到 7 之间

场景: -c 恢复最近会话
  测试:
    过滤: test_continue_flag_resumes_most_recent
    层级: 单元
  假设 store 内存在多个会话且其中一个 mtime 最新
  当 以 continue 标志启动
  那么 恢复 mtime 最新的会话且 session id 与文件一致

场景: --resume 无值打开 picker
  测试:
    过滤: test_resume_flag_without_value_opens_picker
    层级: 单元
  假设 store 内存在至少一个会话
  当 以无值 resume 标志启动交互模式
  那么 启动期进入 picker 而非新会话

场景: --resume 标题唯一命中恢复
  测试:
    过滤: test_run_resume_title_unique_resumes
    层级: 集成
  假设 store 内存在带 user 标题 "my-title" 的会话
  当 以 `--resume my-title` 启动
  那么 恢复该会话且 session id 与标题所属文件一致

场景: --resume 标题多命中 run 列候选
  测试:
    过滤: test_run_resume_title_ambiguous_lists_candidates
    层级: 集成
  假设 store 内两个会话带同名标题 "shared"
  当 以 `--resume shared` 启动 run 模式
  那么 退出码为 2 且报错列出全部命中会话 id（不静默选一）

场景: --resume 标题多命中 interactive 预填 picker
  测试:
    过滤: test_interactive_resume_title_ambiguous_prefills_picker
    层级: 单元
  假设 store 内两个会话带同名标题
  当 以该标题解析启动面 resume 参数
  那么 解析为歧义命中且 picker 以该标题为过滤词预填打开

场景: --resume 未知标题分类报错
  测试:
    过滤: test_run_resume_title_unknown_reports
    层级: 集成
  假设 store 内无标题 "no-such" 的会话
  当 以 `--resume no-such` 启动 run `--json`
  那么 stdout 输出 `{"ok":false,...}` 且退出码非零

场景: --resume 不可读精确引用带 store 词汇拒绝
  测试:
    过滤: test_run_resume_unreadable_session_reports_store_refusal
    层级: 集成
  假设 store 内存在一个损坏会话文件
  当 以 `--resume <其uuid>` 启动 run `--json`
  那么 stdout 输出 `{"ok":false,...}` 携带 store 损坏词汇且不含 `no session matches`

场景: Ctrl+F 键 fork 式恢复派生新 id
  测试:
    过滤: test_picker_fork_keys_new_session_id
    层级: 单元
  假设 picker 选中存在事件的父会话
  当 按 Ctrl+F 键
  那么 store 出现 parent_id 指向父会话的新会话文件
  并且 父文件内容与事件数不变且新会话成为活动会话

场景: Ctrl+V 键预览尾部 transcript
  测试:
    过滤: test_picker_preview_renders_tail
    层级: 单元
  假设 picker 选中含多轮事件的会话
  当 按 Ctrl+V 键
  那么 渲染该会话尾部事件投影且不超过 400 行

场景: 中断轮恢复输出提示
  测试:
    过滤: test_resume_interrupted_turn_notice
    层级: 单元
  假设 会话文件末尾为 TurnStarted 事件且无 TurnCompleted
  当 恢复该会话
  那么 timeline 输出「上一轮在响应前中断」notice

场景: /resume 未知 id 输出错误 notice
  测试:
    过滤: test_resume_unknown_id_error_notice
    层级: 单元
  假设 store 内不存在目标 id
  当 交互循环提交带不存在 UUID 的 resume 命令
  那么 输出错误 notice 且活动会话不变

场景: /resume 标题多命中打开 picker 并预填
  测试:
    过滤: test_resume_ambiguous_title_prefills_picker
    层级: 单元
  假设 两个会话存在同名 user 标题
  当 交互循环提交带同名标题参数的 resume 命令
  那么 picker 打开且过滤词为该标题

场景: 回合运行中 /resume 被拒
  测试:
    过滤: test_resume_during_turn_is_refused
    层级: 单元
  假设 当前回合处于运行中
  当 回合运行中提交无参 resume 命令
  那么 输出 notice 且 picker 不打开

场景: 空 store 打开 picker 显示空态
  测试:
    过滤: test_resume_picker_empty_store
    层级: 单元
  假设 sessions 目录不存在或为空
  当 打开 picker
  那么 显示空态提示且不崩溃

场景: 启动检测未干净退出并提示
  测试:
    过滤: test_startup_detects_unclean_exit
    层级: 单元
  假设 最近会话文件不含 SessionClosed 事件
  当 以无 resume 类 flag 启动交互模式
  那么 输出一次性 notice 提示可用 /resume 恢复
  并且 正常退出后该会话被追加 SessionClosed

场景: 正常退出打印恢复命令
  测试:
    过滤: test_exit_prints_resume_hint
    层级: 集成
    替身: TestBackend 渲染缓冲
  假设 交互会话存在已落盘会话
  当 正常退出（quit 路径）
  那么 主缓冲出现 shadow --resume 恢复命令行

场景: 超大文件跳过不拖死 picker
  测试:
    过滤: test_picker_skips_oversized_files
    层级: 单元
  假设 store 内存在超过 SESSION_SIZE_LIMIT 的会话文件
  当 打开 picker
  那么 加载不读取该文件全量内容且该文件以降级行呈现（contract 194 修订：
  降级行语义取代本合约原「不出现于条目」语义）

场景: auto-title 失败静默回退
  测试:
    过滤: test_auto_title_failure_falls_back
    层级: 单元
    替身: 注入失败的假 provider
  假设 provider 生成标题失败
  当 auto-title 路径执行
  那么 不追加标题事件且 picker 显示首提示词回退

场景: 旧版本会话经迁移可恢复
  测试:
    过滤: test_resume_v13_session_migrates
    层级: 集成
    替身: 临时 store 内 v13 固件文件
  假设 会话文件 header version 为 13
  当 恢复该会话
  那么 迁移路径执行且恢复成功且 migrated 记录含 14

场景: 残行会话可恢复
  测试:
    过滤: test_resume_torn_tail_line_skipped
    层级: 单元
  假设 会话文件末行为无换行符的截断 JSON
  当 恢复该会话
  那么 残行被剔除且恢复成功且下次 append seq 续接完整事件

## 问题

- [x] 会话数量级极大时 picker 打开耗时是否需要分页？已裁决：cwd 隔离下单项目会话数量级
  为百级，一次性加载可接受；v1 不分页，实测超预算再立项
