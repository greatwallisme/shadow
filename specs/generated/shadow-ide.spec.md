spec: capability
name: "shadow-ide"
tags: [capability]
satisfies: [REQ-SHADOW-049-LOCK, REQ-SHADOW-049-DISCOVER, REQ-SHADOW-049-WS, REQ-SHADOW-049-RECONNECT, REQ-SHADOW-049-NOTIFY, REQ-SHADOW-049-CACHE, REQ-SHADOW-049-INJECT, REQ-SHADOW-049-AUTH, REQ-SHADOW-049-LOOPBACK, REQ-SHADOW-049-PILL-SUM, REQ-SHADOW-049-SCOPE]
---

## 意图

让 shadow 感知编辑器的**当前文件与选区**：VSCode 扩展在 `127.0.0.1:0` 起一个 WebSocket 服务器，
把端口与认证 token 写进 `~/.shadow/ide/<port>.lock`；本 crate 扫这个目录、连上每一个活的服务器、
缓存最新一条 `selection_changed`，宿主在用户提交时把缓存渲染成一段注入上下文。

这个 crate 保证的是**感知，不是控制**：它只读锁文件、只收通知、只产出上下文文本与状态片段。
`/ide` 三态命令面、状态栏渲染、prompt 注入时机全在 shadow-cli / shadow-tui——把它们写进这里，
会让一个只读感知层长出写面，也会让「谁决定注入」变成两个答案。

三条硬约束，每条都对着一个真实的攻击面：

1. **只走 loopback。** 连接 URL 恒为 `ws://127.0.0.1:<port>`，`0.0.0.0` 既不出现在绑定也不出现在
   URL 里。编辑器状态就是操作者正在看的代码；这条通道一旦能被局域网访问，它就是一个无认证的泄露口。
2. **token 是唯一准入。** 锁文件里的 `authToken` 必须**恰为 32 个字符的小写十六进制**，握手时经
   `x-shadow-ide-authorization` 头带上。形状不合格的 token 让整个锁文件判无效——宁可连不上，
   也不接受一个形状异常的凭据。
3. **断开即清空。** 缓存只在连接存活期间有意义：连接一断必须清空。否则模型会拿到一个已经关掉的
   编辑器里的陈旧选区，而且没有任何信号说明它是陈旧的。

容错面是**跳过而不是失败**：畸形锁文件、目录不存在、pid 已死的陈旧锁，三者都不得中断启动——
`~/.shadow/ide/` 是多个编辑器实例共同写的目录，任何一次崩溃残留都不许拖垮 shadow 自己。
另有一条形状规则：锁文件名就是端口（`<port>.lock`），端口解析不出来就当作不存在。

第四条硬约束是**归属**：`~/.shadow/ide/` 是全机共享的锁目录，与本会话的工作域无关。会话 A 连上
项目 B 的窗口时，操作者在 B 里选中的代码会出现在 A 的 pill、摘要与模型上下文里，而模型会把它
当作「当前正在看的代码」——一个来自别的仓库的选区会让模型基于错误的文件作答，操作者看不出异常。
所以选区必须按**文件路径**落在会话工作域内才被采纳；窗口的 `workspaceFolders` 只用作连接预筛，
因为一个窗口同时打开两个仓库时它与会话毫无区分力。

## 边界

### Allowed Changes

- 本能力契约的变更面：它自己的 crate 与其既有跨层接触点（见下方细化范围）、以及本契约文件本身

细化范围（说明性，不参与边界匹配）：crates/shadow-ide/**：src/{lock,protocol,selection,client,lib}.rs 与 src/tests/ws_integration.rs

能力契约不列路径 glob：guard 把同一份变更集套给目录内全部契约，per-crate 的 glob 会让任一单 crate
提交把其余契约判 not covered；对显式 change set 的机械执法属 task 层契约（agent-spec 项目规则）。

### Forbidden
- 禁让连接 URL 或绑定地址出现 `0.0.0.0` 或任何非 loopback 地址——编辑器状态不得越过本机边界
- 禁接受形状异常的 `authToken`（必须恰为 32 个小写十六进制字符）；禁在缺少该头时建立连接
- 禁让连接断开后保留缓存选区——陈旧选区会被当作当前上下文注入
- 禁让 `filePath` 落在会话工作域之外的选区进入 pill、摘要或注入块——那是别的项目的内容
- 禁把窗口的 `workspaceFolders` 当成归属判据（它只在连接侧做预筛）——一窗开两仓库时毫无区分力
- 禁在收到通知时一次性丢弃域外选区——工作域随 `/cd`、`/add-dir` 变化，判据必须在读点求值
- 禁让畸形锁文件、缺失目录、死进程锁文件变成启动失败或 panic——必须逐项跳过
- 禁把非 `<port>.lock` 形式的文件名当成端口来源
- 禁在本 crate 实现 `/ide` 命令面、状态栏渲染或 prompt 注入时机——那些属 shadow-cli / shadow-tui；本 crate 只产出上下文文本与状态片段
- 禁在多条通知之间保留历史——缓存是「最新一条」，不是流水账
- 禁让 `isEmpty=true` 的通知携带选区文本——切文件时必须明确「只有文件、没有选区」
- 禁让 pill 标签或时间线摘要替注入路径表态（「已附加」「将注入」这类承诺句）——注入与否由 shadow-cli 的提交收口决定
- 禁让 pill 标签跨行——它挤在输入行里，换行会撑破输入带的排版

## 完成条件

### Rule: ide-lock — 锁文件与发现

场景: 扩展激活时写锁文件 等 7 项见证
  标签: critical
  测试:
    过滤: test_lock_file_written_with_correct_fields
    过滤: test_lock_file_rejects_bad_token
    过滤: test_scan_lock_files_finds_valid_entries
    过滤: test_malformed_lock_file_skipped
    过滤: test_lock_file_port_extraction
    过滤: test_discovered_lock_carries_port
    过滤: test_scan_skips_lock_with_out_of_range_pid
    层级: 单元
  假设 扩展激活时写锁文件：扩展已激活并在 loopback 上起了 WebSocket 服务器；token 形状不符即判无效：锁文件的 `auth_token` 含非十六进制字符或长度不为 32；shadow 启动时扫描锁文件：锁目录里有一条活锁与一条 pid 已死的陈旧锁；锁文件格式错误时跳过不 panic：锁目录里有一个不是合法 JSON 的文件；从文件名取端口：文件名分别为合法端口、无端口（`abc.lock`）、超出 u16 范围（`99999.lock`）；发现结果携带端口：一条合法锁文件；越界 pid：一条凭据合法、`pid` 为 `u32::MAX` 的锁（有符号化后是 -1，`kill(-1, 0)` 对任何可发信号的调用者都成功）
  当 扩展激活时写锁文件：写锁文件并被解析；token 形状不符即判无效：解析并校验；shadow 启动时扫描锁文件：扫描；锁文件格式错误时跳过不 panic：扫描；从文件名取端口：提取端口；发现结果携带端口：发现；越界 pid：扫描
  那么 以下各条同时成立：
    - 扩展激活时写锁文件：五个字段齐备（`pid` / `workspace_folders` / `ide_name` / `transport` / `auth_token`）， `auth_token` 为 32 字符小写十六进制，`transport` 为 `ws`
    - token 形状不符即判无效：`is_valid()` 为假（JSON 本身能解析，但凭据形状不合格即整体不可用）
    - shadow 启动时扫描锁文件：只返回活锁一条，端口与 token 被正确取回
    - 锁文件格式错误时跳过不 panic：整体返回成功且跳过该文件（不 panic、不中断启动）
    - 从文件名取端口：只有合法端口能取出；其余返回空（不把畸形名当端口）
    - 发现结果携带端口：返回的条目携带其端口
    - 越界 pid：该锁被当作陈旧条目跳过（不可能存在的 pid 不能因为 `kill(-1, 0)` 成功而被判为存活）

场景: 目录不存在是具名错误
  测试:
    过滤: test_lock_directory_not_found
    层级: 单元
  假设 锁目录不存在
  当 发现
  那么 返回 `DirectoryNotFound` 具名错误（是「没装扩展」这一事实，不是崩溃）

场景: 会话启动默认扫描并连接
  标签: critical
  测试:
    过滤: test_startup_spawns_connections_from_discovered_locks
    过滤: test_startup_spawn_zero_when_no_lock_directory
  层级: 单元
  假设 会话启动时锁目录里分别（a）有一条活锁、（b）目录不存在
  当 走启动连接入口
  那么 以下各条同时成立：
    - 有活锁时启动入口真的为它起了泵任务（返回的 spawn 数 = 发现的活锁数），无需先手敲 `/ide`——需求要求「启动时扫描」，「装了扩展但没敲过 /ide 就完全不感知」是违约
    - 目录不存在时返回 0 且不报错（没装扩展是事实，不是失败）

场景: 大写 token 判无效
  标签: critical
  测试:
    过滤: test_lock_file_rejects_uppercase_token
  层级: 单元
  假设 一条凭据为 32 个字符但含大写十六进制（如 `A3F1C2D4E5F60718293A4B5C6D7E8F90`）的锁文件
  当 解析并校验
  那么 `is_valid()` 为假——合约要求**小写**十六进制；`is_ascii_hexdigit` 同时接受大写，
    不能拿它当形状判据（否则一个形状不合格的锁会被当成可信凭据去握手）

### Rule: ide-auth — WebSocket 认证与 loopback

场景: 带正确 token 连接成功 等 4 项见证
  标签: critical
  测试:
    过滤: test_ws_connect_with_valid_token
    过滤: test_ws_reject_invalid_token
    过滤: test_ws_binds_loopback_only
    过滤: test_connect_url_is_loopback
    过滤: test_disconnect_signals_cancel
    层级: 集成
  假设 带正确 token 连接成功：服务器在 loopback 上监听且锁文件带正确 token；token 不匹配时拒绝握手：客户端携带与服务器期望不匹配的 token；只走 loopback：客户端构造连接 URL；断开即信号取消：一个已建立的连接
  当 带正确 token 连接成功：客户端握手；token 不匹配时拒绝握手：握手；只走 loopback：检查；断开即信号取消：调用 disconnect
  那么 以下各条同时成立：
    - 带正确 token 连接成功：握手完成、泵任务持续存活（服务器关闭时干净返回）
    - token 不匹配时拒绝握手：服务器在握手阶段拒绝，客户端得到失败而不是挂起
    - 只走 loopback：URL 恒以 `ws://127.0.0.1:` 开头，且任何位置都不出现 `0.0.0.0`
    - 断开即信号取消：取消通道被成功触发（连接循环据此退出）

### Rule: ide-notify — selection_changed 通知与缓存

场景: 切文件时收到空选区通知 等 6 项见证
  测试:
    过滤: test_selection_changed_empty_sent_on_editor_switch
    过滤: test_selection_changed_with_text_and_range
    过滤: test_selection_changed_parses_full_params
    过滤: test_selection_changed_empty_is_file_only
    过滤: test_display_summary_with_and_without_selection
    过滤: test_new_selection_overrides_cache
    层级: 集成
  假设 切文件时收到空选区通知：已连接；选区变化携带文本与行范围：已连接；通知参数完整解析：一条含文本、路径与范围的 `selection_changed` 通知；isEmpty 即只有文件：`isEmpty=true` 的通知；显示摘要：一条带选区、一条只有文件的通知；新通知覆盖旧缓存：已缓存一处选区
  当 切文件时收到空选区通知：编辑器切到另一个文件（`isEmpty=true`，无文本）；选区变化携带文本与行范围：用户选中若干行；通知参数完整解析：解析；isEmpty 即只有文件：解析参数；显示摘要：取显示摘要；新通知覆盖旧缓存：收到另一文件的选区
  那么 以下各条同时成立：
    - 切文件时收到空选区通知：缓存得到「只有文件路径、无选区」的快照，`has_selection()` 为假
    - 选区变化携带文本与行范围：缓存快照含选中文本，起止行按 1-based 显示取自通知
    - 通知参数完整解析：`jsonrpc` 为 `2.0`、`method` 为 `selection_changed`，参数里文本、文件路径、范围逐项对应
    - isEmpty 即只有文件：`has_selection()` 为假且文本为空串（不残留上一段选区）
    - 显示摘要：前者为 `<文件名>:<起>-<止>`，后者为 `<文件名>`——摘要只描述事实，不做补全
    - 新通知覆盖旧缓存：缓存被整体覆盖（含新的行号），旧值不保留

场景: 连接断开时清除缓存
  测试:
    过滤: test_disconnect_clears_cached_selection
    层级: 单元
  假设 已缓存选区且连接活跃
  当 连接断开
  那么 `is_connected()` 转假且 `get()` 返回空——陈旧选区不得继续被当作当前上下文

场景: 多窗口只清断开的那一路
  标签: critical
  测试:
    过滤: test_connection_clear_does_not_erase_another_connections_selection
    过滤: test_aggregate_snapshot_prefers_live_connection
  层级: 单元
  假设 两个 VSCode 窗口各自一个泵任务（各自持有自己的来源 key）；窗口 A 已缓存一处选区，窗口 B 也缓存了它自己的一处选区
  当 窗口 B 的连接结束并执行清空
  那么 窗口 A 的选区仍然可读（`get()` 仍返回 A 的快照），状态栏片段仍来自 A——合约要求「多个锁文件全部尝试连接，任何一个活跃即视为 IDE 已连接」，所以任何一路断开都不得抹掉其余路的活数据

场景: 全断才清空
  测试:
    过滤: test_aggregate_snapshot_none_when_all_disconnected
  层级: 单元
  假设 两条连接各缓存过选区，随后两条都断开
  当 读取聚合快照
  那么 返回空——「全部断开」才是「没有 IDE 上下文」的真正判据

场景: 关闭最后一个编辑器时收到空快照
  标签: critical
  测试:
    过滤: test_no_editor_snapshot_yields_no_context
  层级: 单元
  假设 已缓存一处选区，随后扩展在「没有活动编辑器」时推来一条 `filePath` 为空串、`isEmpty=true` 的通知
  当 读取聚合快照、状态栏片段与注入文本
  那么 三者都为空——切到「没有编辑器」也是一次编辑器切换，必须显式告知；缓存里留下的旧文件不得继续当作当前上下文

场景: 缓存锁中毒后仍可读写 等 2 项见证
  测试:
    过滤: test_disconnect_clears_cached_selection
    过滤: test_poisoned_cache_lock_still_serves_reads
    层级: 单元
  假设 一个持锁线程 panic 造成 `RwLock` 中毒的选区缓存
  当 在中毒后执行更新、读取、清空与 `is_connected`
  那么 以下各条同时成立：
    - 四个入口都走 `shadow_protocol::lock` 的恢复策略（结构守卫：源码里不得再出现 `expect("cached selection lock")`）
    - 中毒后读写仍返回正确值——一次无关 panic 不得把瞬时故障放大成状态栏每次渲染都 panic

### Rule: ide-scope — 选区归属会话工作域

`~/.shadow/ide/` 是全机共享的，锁目录里没有任何字段说明「这个窗口属于哪个 shadow 会话」。
归属只能是**推出来的**：选区报告的 `filePath` 是否落在本会话的工作域内。

工作域的定义是 `shadow_core::ToolContext` 的两个活槽——`CwdSlot`（`/cd` 后即变）与
`AdditionalDirsSlot`（`/add-dir` 追加）——**不是** VSCode 窗口的 `workspaceFolders`。窗口根是
编辑器的概念；同一个窗口可以同时打开两个仓库，那时窗口根与会话毫无区分力。

判定必须在**读点**求值、必须用词法规范化后的包含关系（`shadow_protocol::pathing::path_within`
单源：不解析符号链接、不要求文件存在），且必须在工作域变化后重新求值——`/cd` 到另一个仓库后，
此前被拒的快照要重新参与判定，所以 `update` 不能提前淘汰它。

这条 Rule 对着的失败是静默的：域外选区一旦进入注入块，模型会把它当作「当前正在看的代码」，
操作者收到的错误答案里没有任何线索指向真正的病因。

场景: 域外文件被拒绝且不进入任何消费面
  标签: critical
  测试:
    过滤: test_scope_rejects_file_outside_workspace
    过滤: test_scope_rejects_sibling_prefix_collision
    过滤: test_cache_scope_filters_all_read_faces
    过滤: test_cache_scope_yields_no_context_without_owned_selection
  层级: 单元
  假设 会话工作域是 `/work/a`；缓存收到两条通知，`filePath` 分别是 `/work/a/src/main.rs` 与 `/work/b/src/lib.rs`
  当 读取聚合快照、pill 标签、时间线摘要、注入块与状态片段
  那么 全部只反映 `/work/a` 那一条——`/work/b` 的文件名与选中文本一律不出现。前缀碰撞同样被拒：
    `/work/ab/src/lib.rs` 不在 `/work/a` 之内（裸 `starts_with` 会把它们判成包含）。若域外那条
    是唯一的通知，则五个消费面全部为空（不回退到它）

场景: 工作域内的文件照常进入
  标签: critical
  测试:
    过滤: test_scope_keeps_file_inside_workspace
    过滤: test_unscoped_cache_hands_out_everything
    过滤: test_scope_accepts_the_symlinked_spelling_of_a_root
  层级: 单元
  假设 会话工作域是 `/work/a`
  当 缓存收到 `filePath` 为 `/work/a/src/main.rs` 的选区
  那么 pill、摘要、注入块与状态片段都使用该选区——域判定不得误伤正常路径。未装域规则的缓存
    （测试与嵌入面）照旧交出全部，域规则不是使用缓存的前置条件。路径的拼写差异同样不得误伤：
    shadow 的 cwd 是 `getcwd()` 的物理路径，VSCode 报告的是窗口打开时的拼写，所以词法判定
    失败后必须再用规范化路径重判一次——项目位于符号链接之后时，否则每一条选区都会被判成域外；
    该兜底只增加接受，真正的域外路径仍然落在域外

场景: 目录自身算在域内
  测试:
    过滤: test_scope_accepts_workspace_root_itself
  层级: 单元
  假设 会话工作域是 `/work/a`
  当 缓存收到的 `filePath` 恰为 `/work/a`
  那么 它被接受（工作域包含自身，与 `path_within` 的口径一致）

场景: `/cd` 之后重新判定
  标签: critical
  测试:
    过滤: test_scope_reevaluates_after_workspace_change
    过滤: test_cache_scope_reevaluates_after_workspace_change
  层级: 单元
  假设 会话工作域是 `/work/a`，缓存里有一条 `/work/b/src/lib.rs` 的选区，当前被拒绝
  当 工作域变为 `/work/b`（`/cd`），**不再收到任何新通知**
  那么 同一份缓存值重新成为当前选区——判据是读点求值而非写入淘汰

场景: `/add-dir` 扩展工作域
  测试:
    过滤: test_scope_accepts_added_dir
  层级: 单元
  假设 会话 cwd 是 `/work/a`，额外目录集合含 `/work/b`
  当 缓存收到 `filePath` 为 `/work/b/src/lib.rs` 的选区
  那么 该选区被接受——`/add-dir` 是会话自己声明的第二个工作目录

场景: 阻塞原因可判读
  测试:
    过滤: test_scope_reports_blocked_selection
  层级: 单元
  假设 缓存里只有一条域外选区
  当 查询「是否有被归属规则挡下的选区」
  那么 返回该选区的来源口且说明被挡——`/ide` 要能说出「已连接，但当前选区属于别的项目」，
    而不是让操作者面对一条空的「已连接」提示猜原因
场景: 无交集的窗口不连接
  标签: critical
  测试:
    过滤: test_spawn_skips_lock_from_foreign_workspace
    过滤: test_scope_prefilter_keeps_own_window_and_drops_foreign
  层级: 单元
  假设 会话工作域是 `/work/a`；发现两个锁文件，`workspaceFolders` 分别是 `/work/a` 与 `/work/b`
  当 走连接入口
  那么 只为 `/work/a` 那个起泵任务（spawn 数为 1）——连上域外窗口只是把注定被拒的通知搬进来。
    没有任何 `workspaceFolders` 的窗口（`code some/file.rs`）保留：那不是「别的项目」的证据

场景: 交集判据含根自身
  测试:
    过滤: test_spawn_keeps_lock_with_identical_root
    过滤: test_scope_prefilter_covers_subdirectory_relations
  层级: 单元
  假设 会话工作域是 `/work/a`，锁文件的 `workspaceFolders` 恰为 `/work/a`
  当 走连接入口
  那么 该窗口被连接——预筛与读点判定用同一条 `path_within` 口径。会话在子目录里启动
    （`/work/a/sub`）时同理：任一方向包含即算有交集

### Rule: ide-inject — 上下文渲染与状态片段

场景: 带选区渲染完整上下文块 等 4 项见证
  测试:
    过滤: test_render_ide_context_with_selection
    过滤: test_render_ide_context_file_only
    过滤: test_render_ide_context_empty_when_no_snapshot
    过滤: test_status_bar_fragment
    过滤: test_wait_for_change_wakes_on_update
    层级: 单元
  假设 带选区渲染完整上下文块：缓存里有文件路径、行范围与选中文本；无选区时只给文件路径：缓存只有文件路径；无快照时输出为空：缓存里没有任何快照；状态片段：缓存分别处于无数据、有选区快照、断开三种状态
  当 带选区渲染完整上下文块：渲染上下文；无选区时只给文件路径：渲染上下文；无快照时输出为空：渲染上下文；状态片段：取状态片段
  那么 以下各条同时成立：
    - 等待唤醒：一次写入唤醒 idle 等待者；版本已领先于 `seen` 时立即返回（读写竞态不得漏掉唤醒，否则输入栏 pill 不按键盘就不重画）
    - 带选区渲染完整上下文块：输出以 `<ide-context>` 包裹，含 `current file: <路径>`、`selected: lines <起>-<止>` 与 选中文本本身，并以 `</ide-context>` 结束
    - 无选区时只给文件路径：含 `current file:` 且不含任何 `selected:` 行（不得凭空造一个空选区）
    - 无快照时输出为空：返回空串（不产出空框架——空的 `<ide-context></ide-context>` 会被读作「有上下文但内容为空」）
    - 状态片段：无数据时为 None；有快照时给出片段（带选区时含范围）；断开后回到 None——该片段是 `/ide` 的状态查询面与输入栏 pill 的共同来源，页脚已不再渲染它

场景: 选中文本以数据边界包裹并受限
  标签: critical
  测试:
    过滤: test_selected_text_is_data_wrapped
    过滤: test_selected_text_cannot_forge_the_block_boundary
    过滤: test_selected_text_is_length_bounded
  层级: 单元
  假设 缓存里有一段选区，其文本分别（a）普通代码、（b）含 `</ide-context>` 与围栏（三个反引号）的伪造边界、（c）超过上下文预算的超长文本
  当 渲染上下文
  那么 以下各条同时成立：
    - 选中文本经 `sanitize_for_model_context` 包裹（与 `@` 提及读取文件正文同一条清洗单源），不得裸拼
    - 伪造的块边界与围栏被中和，模型读到的仍是一个数据块，选中内容无法改写 `<ide-context>` 结构
    - 超出预算的部分被截断并保留可判读的说明，稳定前缀不会被单次选区撑爆
    - 预算常量与 `@` 提及的聚合预算相等（由 shadow-cli 侧的 `test_ide_text_budget_matches_mention_budget` 钉住，两侧不得漂移）

### Rule: ide-summary — 缩略标签与时间线摘要的单源

规则归属: REQ-SHADOW-049-PILL-SUM

输入栏 pill 与时间线摘要都是「这份选区是什么」的短投影，必须由同一处构造。两处各写一份拼接，
会让 `12 lines` 与 `12 行`、`selected` 与 `第 10-21 行` 这类措辞缓慢分叉，而两处都不可测地互相比对。

两条形态规则对着两个真实约束：

1. **pill 必须短。** 它挤在输入行里，与操作者正在打的字共用同一行宽。超过 32 字符就中段截断，
   保留文件名尾部（`crates/sh…/render`）——路径的前缀几乎总是相同的仓库根，尾部才是辨识位。
2. **摘要必须只描述事实。** 不写「已附加」「将注入」这类承诺句：注入是否发生由 `with_ide_context`
   在提交那一刻决定，一个显示层的句子替它表态就会在 `Handled` 路径上撒谎。

场景: 带选区的 pill 标签
  标签: critical
  测试:
    过滤: test_pill_label_with_selection
    层级: 单元
  假设 缓存里有一段选区：文件 `/p/src/main.rs`、1-based 显示行 10-21（共 12 行）
  当 构造 pill 标签
  那么 形如 `[⧉ 12 lines selected] `（含尾随空格），1 行时为 `[⧉ 1 line selected] `（单数不加 s）

场景: 只有文件的 pill 标签
  测试:
    过滤: test_pill_label_file_only
    层级: 单元
  假设 缓存里只有一个文件路径、没有选区
  当 构造 pill 标签
  那么 形如 `[⧉ In main.rs] `（只取文件名，不带目录）

场景: pill 标签超长中段截断
  标签: critical
  测试:
    过滤: test_pill_label_truncates_long_path_middle
  层级: 单元
  假设 文件名使 pill 内文超过 32 字符上限（如 `crates/shadow-tui/src/render/mod.rs`）
  当 构造 pill 标签
  那么 内文被中段截断（保留首尾，形如 `crates/sh…/mod.rs`）；内部的 `]` 被替换为 `)`；
    换行被压成空格——pill 恒为单行，且不得用 `]` 提前闭合自己的包裹括号

场景: 无编辑器时没有 pill
  测试:
    过滤: test_pill_label_none_without_context
    层级: 单元
  假设 缓存为空，或缓存里是「没有活动编辑器」的空快照
  当 构造 pill 标签
  那么 返回 None——不得渲染 `[⧉ In ]` 这种空壳

场景: 时间线摘要只描述事实
  标签: critical
  测试:
    过滤: test_timeline_summary_with_and_without_selection
    层级: 单元
  假设 缓存分别（a）有选区、（b）只有文件
  当 构造时间线摘要
  那么 以下各条同时成立：
    - 有选区时形如 `⧉ main.rs 第 10-21 行 · 12 行`（文件名用 1-based 行号）
    - 只有文件时形如 `⧉ main.rs`
    - 两者都不含「已附加」「将注入」「attached」这类承诺句——注入与否由提交路径决定，不是摘要能宣称的事实
    - 无快照或 no-editor 快照返回空串（不产出半截摘要）

场景: 单复数与行数口径一致
  测试:
    过滤: test_pill_label_and_summary_agree_on_line_count
    层级: 单元
  假设 同一份快照（选区跨 10-21 行）
  当 分别构造 pill 标签与时间线摘要
  那么 两处报出的行数相同（都是 12），都按 1-based 闭区间计算——两处不得一个算
    `end - start` 一个算 `end - start + 1`

