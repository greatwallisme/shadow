spec: capability
name: "shadow-ide"
tags: [capability]
satisfies: [REQ-SHADOW-049-LOCK, REQ-SHADOW-049-DISCOVER, REQ-SHADOW-049-WS, REQ-SHADOW-049-RECONNECT, REQ-SHADOW-049-NOTIFY, REQ-SHADOW-049-CACHE, REQ-SHADOW-049-INJECT, REQ-SHADOW-049-AUTH, REQ-SHADOW-049-LOOPBACK, REQ-SHADOW-049-STATUS]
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
- 禁让畸形锁文件、缺失目录、死进程锁文件变成启动失败或 panic——必须逐项跳过
- 禁把非 `<port>.lock` 形式的文件名当成端口来源
- 禁在本 crate 实现 `/ide` 命令面、状态栏渲染或 prompt 注入时机——那些属 shadow-cli / shadow-tui；本 crate 只产出上下文文本与状态片段
- 禁在多条通知之间保留历史——缓存是「最新一条」，不是流水账
- 禁让 `isEmpty=true` 的通知携带选区文本——切文件时必须明确「只有文件、没有选区」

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

### Rule: ide-inject — 上下文渲染与状态片段

场景: 带选区渲染完整上下文块 等 4 项见证
  测试:
    过滤: test_render_ide_context_with_selection
    过滤: test_render_ide_context_file_only
    过滤: test_render_ide_context_empty_when_no_snapshot
    过滤: test_status_bar_fragment
    层级: 单元
  假设 带选区渲染完整上下文块：缓存里有文件路径、行范围与选中文本；无选区时只给文件路径：缓存只有文件路径；无快照时输出为空：缓存里没有任何快照；状态栏片段：缓存分别处于无数据、有选区快照、断开三种状态
  当 带选区渲染完整上下文块：渲染上下文；无选区时只给文件路径：渲染上下文；无快照时输出为空：渲染上下文；状态栏片段：取状态栏片段
  那么 以下各条同时成立：
    - 带选区渲染完整上下文块：输出以 `<ide-context>` 包裹，含 `current file: <路径>`、`selected: lines <起>-<止>` 与 选中文本本身，并以 `</ide-context>` 结束
    - 无选区时只给文件路径：含 `current file:` 且不含任何 `selected:` 行（不得凭空造一个空选区）
    - 无快照时输出为空：返回空串（不产出空框架——空的 `<ide-context></ide-context>` 会被读作「有上下文但内容为空」）
    - 状态栏片段：无数据时为 None；有快照时给出片段（带选区时含范围）；断开后回到 None
