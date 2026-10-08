spec: task
name: "shadow-142-m4-tui-input-completion"
inherits: project
tags: [m4, feature, tui, cli, completion, done]
depends:
  - shadow-131-m4-tui-visual-overhaul
estimate: 2d
---

## 意图

交互 TUI 的输入是纯文本缓冲（131/132 只做了多行与光标）：`@` 无法选文件、`/`
没有菜单（仅 `/quit` `/exit` `/compact` 三处硬编码），且 `CommandDispatcher`
从未接进交互循环——分发能力完整存在却只有测试在调用。本合约对齐 pi 的输入补全
三件套：`@` 触发文件模糊搜索、`/` 触发命令与 skill 候选菜单、两者均用自研模糊
匹配；同时把 `dispatch_line` 接入提交路径，让内置/markdown/Lua 自定义命令在
交互面可用。语义细节以 pi 源码实证为基线（2026-08-22 用户定夺与本批 `!` 直执行
拆分为两合约，互不阻塞）。

## 已定决策

- **@ 触发**：光标前 token 以 `@` 开头且 `@` 位于行首或空白（含多字节空白）之后
  即触发文件补全（对齐 pi 正则语义 `(?:^|[\s])@[^\s]*$`；切片必须按字符边界，
  2026-08-22 评审修复：字节 +1 在全角空格处会 panic）；`@src/foo` 形式按最后一段
  之前的路径作为扫描基目录下钻（候选标签带回完整前缀）
- **文件候选源**：自研目录遍历——从扫描根起、跳过隐藏目录与 `.git`/`target`/
  `node_modules` 构建产物、条目数上限 100 即停、深度上限 8；不依赖外部 fd 进程
  （单静态二进制红线）；每次按键全量重扫，上限保证即时性，不引入 debounce；
  单目录物化同样受 100 条上限约束（2026-08-22 评审修复：原实现整目录读取不受限）
- **文件打分**（对齐 pi scoreEntry 数值）：精确文件名 100 > 文件名前缀 80 >
  文件名子串 50 > 全路径子串 30，降序取 top 20；应用时文件候选补一个尾随空格、
  目录候选补尾斜杠不加空格便于继续下钻；含空格路径自动加引号
- **/ 菜单**：输入以 `/` 开头即弹菜单；候选源三路合并——`CommandDispatcher`
  注册表（内置 status/help/compact 等 + markdown + Lua 自定义）、skills 目录中
  `user_invocable != false` 的 SKILL.md、无第四源（pi 同样不含 MCP prompts）；
  重名时内置优先
- **命令描述与可见性单源表**（2026-09-10 修订）：菜单行 name/description 双列，
  描述单源——内建命令的描述随 `Builtin::description()` 穷尽 match（新内建不配
  描述=编译错）；宿主命令（dispatcher 不承载的 exit/clear/mcp）走
  `HOST_SLASH_TABLE` 表驱动（name/visible/description 三字段同表防漂移）。
  别名纪律：一个行为一个可见条目——/exit 可见、/quit 隐藏别名；/clear 可见、
  /reset 与 /new 隐藏别名（隐藏=不进菜单，绝不=不可执行，路由不动）
- **命令模糊匹配**（对齐 pi fuzzyMatch）：大小写不敏感的子序列匹配，词边界命中
  加权、连续命中加权、间隔惩罚；仅匹配 name 字段，description 只展示不参与匹配
- **skill 展开**（2026-09-10 修订，bug.md 第 2 条）：apply 只插 `/name ` label
  （Tab 留编辑、Enter 落穿提交，与命令条目同机制）；SKILL.md 正文绝不进输入框，
  展开移到提交期——提交路径按同一份补全源解析 `/name args`，展开为剥 frontmatter
  的 `<skill name="...">` 块、args 附于闭合标签之后，展开体作为用户消息驱动回合
  （prompt 型语义：对齐 CC 自定义命令——持久化的是展开体，命令行原文绝不落盘）。
  优先级链=route_submit 内建 > dispatcher 注册名 > skills（同名既有命令含义零回归）；
  `user_invocable = false` 的 skill 不入菜单即不可达（单源注册表双面一致）
- **键位**（对齐 pi，130 键面冻结纪律）：Up/Down 循环移动（到顶回绕）、Tab 应用
  选中项、Enter 应用且 slash 命令 fall-through 直接触发提交（文件补全只插入不
  提交）、Esc 仅关菜单不改文本
- **Dispatcher 接线**：交互循环提交 `/name args` 行走
  `CommandDispatcher::dispatch_line`；`classify_submit` 对 `/quit` `/exit` 的
  截断优先级保持，`/compact` 保持宿主压缩路径（066 语义不变）；未知命令把
  UnknownCommand 错误渲染到界面而非静默吞掉或当 prompt 发送
- **控制面/回合分界**（2026-09-10 原地修订）：宿主处理完毕的提交行（一切
  Handled 路由——compact/clear/dream/remember/effort/mcp/dispatcher 命令/`!`
  直执行）在事件循环的 outcome 消费处终结，绝不落穿到回合驱动：零 user_prompt
  事件、零 session 追加、零 provider 回合。对齐 codex `InputResult::Command`
  与 `Submitted` 的互斥分发、CC 非 prompt 型命令纯客户端。submit 臂拆解
  （submit_route/drive_turn 提取）曾把 Handled 与 Turn 合并成臂，每条命令的
  原文被重交一轮（`/effort max`、`/mcp`、`/clear` 会话实证落成 user_prompt
  并跑满 provider 回合）；类级 pty 场景 + 源码守卫双钉防复发
- **菜单渲染**（2026-08-22 修订锚定方位；2026-09-10 修订尺寸）：弹窗覆盖层锚定于
  输入行正上方、覆盖时间线内容区下缘（标准补全交互位；原「输入框下方」为起草
  笔误——下方是 help/footer 行，无承载空间），底部 `(n/total)` 计数，
  name 与 description 双列展示，选中行高亮；maxVisible=8（描述列成为一等菜单
  内容后行数补偿），宽度响应式=48 列下限与帧宽 3/5 取大再以帧宽封顶（窄终端
  全宽不越界；对照 CC 菜单约占终端宽一半以上）
- **通知面多行渲染**（2026-09-29 修订）：notice 块的消息体按 `\n` 硬换行拆行渲染
  与测量——换行是行边界，不参与词折行；长段仍在自身行内折行，高度测量与绘制同拆
  同源（测量行数=绘制行数，滚动边界不漂）。缺陷取证：`/experimental` 旗标表
  （`join("\n")` 多行文本）被整段塞进单个渲染行，`\n` 被当空白词分隔，整表 reflow
  成流式段落、折行处与下一旗标名直接粘连（tmux 实机 133x42 复现）；/effort 列表
  与多行错误文本同病同源
- **通知面多行级别前缀**（2026-09-29c 修订，用户实测定夺）：多行通知的级别前缀
  **每行同置**（用户令「要么都没有，要么都有」，取都有）——29 修订最初刻成前缀
  只骑首段，`/experimental` 实跑复核读作残缺项目符列表（仅首行有弹点）；每段
  同置保留 info/error 级别标记在多行块的可见性，渲染与测量两处同改，
  测量行数=绘制行数不漂
<!-- lint-ack: decision-coverage — 渲染布局参数由菜单结构场景侧面验证 -->

## 边界

### Allowed Changes
<!-- 逐条说明：tui=纯补全模块+菜单弹窗渲染；cli=键拦截/候选源装配/dispatch_line 接线/
skill 展开；commands 与 skills 仅在需要注册表查询或 user_invocable 过滤辅助时触碰，
分发语义不改 -->
- crates/shadow-tui/src/**
- crates/shadow-cli/src/**
- crates/shadow-commands/src/**
- crates/shadow-skills/src/**
- specs/shadow-142-*.spec.md

### Forbidden
- 不允许发明新键位（130 键面冻结；补全仅占用 Up/Down/Tab/Enter/Esc 既有键）
- 不允许引入外部进程依赖（fd 等）与新 cargo 依赖
- 不允许改 `CommandDispatcher::dispatch_line` 的分发语义（只接线不改行为）
- 不允许改协议 wire、provider 与 core 执行路径
- 不允许动 `/quit` `/exit` `/compact` 的既有语义（回归场景钉死）
- 不允许把 description 纳入模糊匹配字段
- 不允许 unwrap()/todo!()

## 完成条件
<!-- lint-ack: bdd-implementation-detail-step — 本合约被测对象即输入缓冲与补全交互，输入步骤即行为本体而非 UI 实现细节 -->

### Rule: at-file-completion — @ 文件补全
场景: @ token 触发并列出候选（critical）
  标签: critical
  测试:
    过滤: test_at_token_triggers_file_completion
    层级: 单元
  假设 cwd 下存在 README.md 与 src/lib.rs
  当 输入 "@Re"
  那么 候选列表含 README.md 且排序在 src/lib.rs 之前

场景: 打分次序精确名优先于前缀优先于子串
  测试:
    过滤: test_file_candidate_scoring_order
    层级: 单元
  假设 cwd 下存在 "main.rs"、"main.rs.bak"、"my_main_helper.rs"
  当 以 "@main" 取候选
  那么 排序为 main.rs、main.rs.bak、my_main_helper.rs 且至多 20 条

场景: Tab 应用文件候选插入路径与尾随空格
  测试:
    过滤: test_tab_applies_file_candidate_with_trailing_space
    层级: 单元
  当 候选选中 README.md 时按 Tab
  那么 输入文本中的 "@Re" 被 "README.md " 替换

场景: 目录候选补尾斜杠不下钻空格
  测试:
    过滤: test_directory_candidate_appends_slash
    层级: 单元
  当 候选选中目录 src 时按 Tab
  那么 插入文本为 "@src/" 且无尾随空格

场景: 含空格路径自动加引号
  测试:
    过滤: test_space_path_quoted_on_apply
    层级: 单元
  假设 存在文件 "my notes.txt"
  当 应用该候选
  那么 插入文本为带双引号的 "\"my notes.txt\" "

场景: 无匹配得空候选且不 panic
  测试:
    过滤: test_no_match_yields_empty_menu
    层级: 单元
  当 输入 "@zzzz_no_such_file"
  那么 候选列表为空且界面正常渲染

场景: 隐藏与构建目录不入候选
  测试:
    过滤: test_hidden_and_build_dirs_excluded
    层级: 集成
  假设 cwd 下存在 .git/HEAD、target/debug/shadow、node_modules/pkg/index.js
  当 以 "@i" 取候选
  那么 候选不含 .git、target、node_modules 下的任何路径

场景: 路径前缀查询按基目录下钻扫描
  测试:
    过滤: test_at_scoped_query_scans_base_directory
    层级: 集成
  假设 cwd 的 src/agent/ 下存在 loop.rs 且仓库根另有 100 个字典序更早的条目
  当 输入 "@src/agent/lo" 取候选
  那么 候选含 src/agent/loop.rs（基目录下钻不受根 cap 截断影响）

场景: 多字节空白后触发不 panic
  测试:
    过滤: test_at_query_multibyte_boundary_safe
    层级: 单元
  当 对含全角空格后接 @token 的输入取触发查询
  那么 返回 @ 后的查询串且无字符边界 panic

### Rule: slash-menu — / 命令与 skill 菜单
场景: 斜杠开头弹出菜单列命令与 skill（critical）
  标签: critical
  测试:
    过滤: test_slash_opens_menu_listing_commands_and_skills
    层级: 单元
  假设 项目 skills 目录存在一个 user_invocable 的 SKILL.md 与一个
    user_invocable 为 false 的 SKILL.md
  当 输入 "/"
  那么 菜单含内置命令名与可调用 skill 名且不含 user_invocable 为 false 的 skill

场景: 子序列模糊命中命令名
  测试:
    过滤: test_fuzzy_subsequence_matches_command_names
    层级: 单元
  当 输入 "/cmp"
  那么 菜单含 compact 且 description 仅作展示列

场景: Enter 应用 slash 命令并触发分发执行
  测试:
    过滤: test_enter_applies_slash_and_dispatches
    层级: 单元
  当 输入 "/status" 后按 Enter
  那么 dispatch_line 收到 "/status" 且其 Output 文本渲染到界面

场景: skill 提交展开为 XML 块
  （2026-09-10 修订：apply 不再展开——只插 `/name ` label，正文绝不进输入框；
    展开移到提交期，按同一份补全源解析，展开体作为用户消息驱动回合）
  测试:
    过滤: test_skill_submission_expands_xml_block
    层级: 单元
  测试:
    过滤: test_skill_apply_inserts_label_only
    层级: 单元
  假设 某 skill 的 SKILL.md 正文为固定文本
  当 应用该 skill 候选（label 入框）后附加参数 "extra" 提交 `/name extra`
  那么 输入框只见过 label、进入 prompt 的文本为 skill 块包裹正文且尾部附
    "extra"，不含 frontmatter，命令行原文绝不作为 prompt 落盘

场景: 展开后光标锚定行尾（2026-09-05 修订：实机测试揭出补全应用经可变字符串
  旁路改写缓冲、光标留在旧缓冲尾，附加参数插进 skill 块中间且输入栏只渲染尾部
  完全不可见；修复=补全应用一律走编辑器整体替换原语，光标同操作内锚定）
  测试:
    过滤: test_skill_apply_inserts_label_only
    层级: 单元
  测试:
    过滤: test_replace_text_anchors_caret_at_new_tail
    层级: 单元
  当 应用 skill 候选插入 label 后继续键入参数
  那么 插入点在行尾（光标等于缓冲长度），参数落在 label 之后而非框内其他位置

场景: Esc 关菜单不改文本
  测试:
    过滤: test_escape_closes_menu_without_text_change
    层级: 单元
  当 菜单打开时按 Esc
  那么 菜单关闭且输入缓冲内容与打开前一致

场景: 未知命令报错可见
  测试:
    过滤: test_unknown_slash_command_reports_error
    层级: 单元
  当 提交 "/no_such_cmd"
  那么 界面出现 UnknownCommand 错误提示且该行未作为 prompt 发送

场景: quit exit compact 既有语义不变
  测试:
    过滤: test_quit_exit_compact_semantics_unchanged
    层级: 单元
  当 分别提交 "/quit"、"/exit"、"/compact"
  那么 前两者退出交互循环、第三者走宿主压缩路径（066）

场景: 宿主直处理命令入补全源（critical）
  标签: critical
  测试:
    过滤: test_completion_sources_include_host_slash_commands
    层级: 单元
  当 以仅含 status/compact 的 dispatcher 注册表装配补全源（2026-08-25 复审修订：
    /quit、/exit 由宿主路由直处理、从不经过 dispatcher，注册表单源装配使
    其对一切模糊前缀不可见；2026-09-10 修订：宿主命令改表驱动 + 别名纪律）
  那么 源内含 /exit、/clear、/mcp 可见条目且各带非空描述、与注册表项去重并存
  并且 /quit、/reset、/new 隐藏别名不入源

场景: 隐藏别名可路由但不进菜单
  测试:
    过滤: test_hidden_slash_aliases_route_but_stay_invisible
    层级: 单元
  当 分别提交 "/quit"、"/reset"、"/new"
  那么 三者照常路由（Quit/Clear/Clear），仅是菜单不广告
  并且 HOST_SLASH_TABLE 满足可见⟺有描述的表卫生断言

场景: 命令描述单源随注册表
  测试:
    过滤: test_command_description_rides_the_menu_entry
    层级: 单元
  测试:
    过滤: test_builtin_entries_carry_descriptions
    层级: 单元
  当 以带描述的 dispatcher 条目装配补全源
  那么 描述进入菜单条目描述列；每个内建都配有非空描述（穷尽 match 编译纪律）

场景: 停手后菜单真实渲染于真机终端
  测试:
    过滤: test_pty_completion_menu_renders_live
    层级: 集成
  当 真机 pty 中键入 "/cl" 后不再有任何按键（2026-08-25 复审修订：
    152 防抖曾无唤醒源致停手后菜单永不出现，单元级过滤测试全数漏检；
    2026-09-10 修订：探针改 /cl→/clear，兼证宿主表条目与描述列渲染，
    /quit 已为隐藏别名不再可探）
  那么 屏幕流中出现含 "/clear" 的菜单行与 "fresh conversation" 描述片段
  并且 不出现 "/quit"

### Rule: control-plane-boundary — 控制面命令不驱动回合
场景: 宿主命令零回合零上下文（critical）
  （2026-09-10 修订：实机取证揭出 submit 臂拆解后 Handled 落穿 drive_turn，
    /effort max、/mcp、/clear 的原文各自落成 user_prompt 并跑满整个
    provider 回合；修复=outcome 消费分臂，仅 Prompt 路由驱动回合）
  标签: critical
  测试:
    过滤: test_pty_handled_command_never_runs_turn
    层级: 集成
  当 真机 pty 中依次提交 "/effort max" 与 "/mcp"
  那么 两条 host 臂 notice 均渲染、footer 计数停在 turn 0
  并且 无任何 provider 回合被发起（键缺失环境无 turn failed 面）

场景: Handled 臂不与 Turn 合臂（源码守卫）
  测试:
    过滤: test_handled_route_never_reaches_drive_turn
    层级: 单元
  当 扫描事件循环 outcome 消费的非测试源码
  那么 `RouteOutcome::Handled` 与 `RouteOutcome::Turn` 分居两臂
  并且 `drive_turn` 调用嵌于 Turn 臂之内

### Rule: skill-prompt-expansion — skill 提交期展开（prompt 型语义）
场景: 展开解析单源注册表（critical）
  标签: critical
  测试:
    过滤: test_skill_expansion_resolve_rules
    层级: 单元
  当 对 "/name args" 行按补全源做提交期解析
  那么 仅 user_invocable 的 skill 命中（opt-out 与未知名与非斜杠行均不命中），
    命令条目永不走 skill 解析路径

场景: 同名优先级 内建高于 dispatcher 高于 skill
  测试:
    过滤: test_skill_line_override_priority_order
    层级: 单元
  当 某 skill 与 dispatcher 注册名同名（如 status）且提交 "/status"
  那么 dispatcher 胜出不展开；未占用的 skill 名才展开（含参数传递）

场景: 提交期展开端到端于真机（critical）
  标签: critical
  测试:
    过滤: test_pty_skill_submission_expands_at_submit
    层级: 集成
  当 真机 pty 的受信 fixture 项目中手输 "/pty-probe" 回车（键缺失环境）
  那么 编辑期屏幕绝无 skill 正文、一个真实回合被发起（turn failed 面）
  并且 会话 JSONL 的 user_prompt 为 `<skill name="pty-probe">` 展开体，
    命令行原文绝不作为 prompt 落盘

### Rule: menu-responsive-width — 菜单宽度响应式
场景: 宽度随帧宽增长且不越界（critical）
  标签: critical
  测试:
    过滤: test_completion_popup_width_responsive
    层级: 单元
  当 以 20/40/48/60/100/133/200 列帧宽求弹窗宽度
  那么 48 列下限与帧宽 3/5 取大、再以帧宽封顶（60→48、100→60、133→79、
    200→120、窄于 48→帧宽全宽）

场景: 宽终端描述列完整渲染
  测试:
    过滤: test_completion_overlay_wide_terminal_shows_description
    层级: 单元
  当 120 列终端渲染含长描述的菜单条目
  那么 "aliases /reset /new" 完整可见（旧 48 列硬编码会截断）

### Rule: notice-multiline — 通知面多行硬换行
场景: 多行通知按硬换行分行渲染（2026-09-29 修订新增）
  测试:
    过滤: test_notice_multiline_message_renders_one_row_per_line
    层级: 单元
  假设 一条 notice 携带含换行的多行文本（如 /experimental 的旗标表）
  当 渲染该 notice 块
  那么 每个换行段各占独立行、级别前缀每行同置（2026-09-29c 用户定夺：全有或全无）
  并且 高度测量行数与绘制行数一致（同拆同源，滚动边界不漂）

## 排除范围

- `!` shell 直执行（合约 141）
- 命令参数级补全（pi getArgumentCompletions 形态）
- 输入历史 ghost text 与 typeahead
- MCP prompts 候选源
- claude-code 式模式切换 UI（红色提示符形态）；本合约保持提交时判定形态
- `#` 触发符（pi 保留位，无内置 provider 使用）
