spec: capability
name: "shadow-ide"
tags: [capability]
satisfies: [REQ-SHADOW-049-LOCK, REQ-SHADOW-049-DISCOVER, REQ-SHADOW-049-WS, REQ-SHADOW-049-RECONNECT, REQ-SHADOW-049-NOTIFY, REQ-SHADOW-049-CACHE, REQ-SHADOW-049-INJECT, REQ-SHADOW-049-IDE-CMD, REQ-SHADOW-049-STATUS, REQ-SHADOW-049-AUTH, REQ-SHADOW-049-LOOPBACK]
---

## 意图

shadow CLI 感知 VSCode 编辑器状态：当前打开哪个文件、选中了哪几行。模型在用户下次发消息时自动获得这份上下文。关键约束：loopback-only、token 认证、断开即清除缓存、/ide 命令三态管理。

## 完成条件

### Rule: ide-lock — 锁文件与发现

场景: 扩展激活时写锁文件（critical）
  标签: critical
  测试:
    过滤: test_lock_file_written_with_correct_fields
    层级: 单元
  假设 VSCode 扩展已激活且 WebSocket server 起在 127.0.0.1 的某个未占用端口
  当 扩展写锁文件
  那么 锁文件包含 pid/workspaceFolders/ideName/transport/authToken 五个字段，authToken 是 32 字符小写 hex，文件权限 0600，目录权限 0700

场景: shadow 启动时扫描锁文件
  测试:
    过滤: test_scan_lock_files_finds_valid_entries
    层级: 单元
  假设 ~/.shadow/ide/ 目录存在且包含多个锁文件
  当 shadow 启动扫描
  那么 解析出所有有效锁文件的端口和 authToken，pid 对应进程已不存在的锁文件被跳过

场景: 锁文件格式错误时跳过不 panic
  测试:
    过滤: test_malformed_lock_file_skipped
    层级: 单元
  假设 ~/.shadow/ide/ 包含一个 JSON 格式错误的锁文件
  当 shadow 扫描
  那么 跳过该文件并继续处理其他锁文件，不 panic，不中断启动

<!-- 来源: shadow-ide-integration -->

### Rule: ide-auth — WebSocket 认证与 loopback

场景: 带正确 token 连接成功（critical）
  标签: critical
  测试:
    过滤: test_ws_connect_with_valid_token
    层级: 集成
  假设 扩展的 WebSocket server 运行在 127.0.0.1:port，锁文件包含 authToken
  当 shadow CLI 携带正确的 x-shadow-ide-authorization 头连接
  那么 握手成功，连接建立

场景: token 不匹配时拒绝握手
  测试:
    过滤: test_ws_reject_invalid_token
    层级: 集成
  假设 shadow CLI 携带错误的 token 连接
  当 扩展校验 authToken
  那么 拒绝 WebSocket 握手，shadow CLI 收到连接失败

场景: WebSocket server 只绑 loopback（critical）
  标签: critical
  测试:
    过滤: test_ws_binds_loopback_only
    层级: 单元
  假设 扩展启动 WebSocket server
  当 检查绑定地址
  那么 绑定地址是 127.0.0.1，0.0.0.0 被拒绝

<!-- 来源: shadow-ide-integration -->

### Rule: ide-notify — selection_changed 通知与缓存

场景: 切文件时收到 selection_changed（isEmpty=true）
  测试:
    过滤: test_selection_changed_empty_sent_on_editor_switch
    层级: 集成
  假设 shadow CLI 已连接 IDE
  当 用户在 VSCode 中切换到另一个文件
  那么 shadow 收到 selection_changed 通知，isEmpty=true，text 为空串，filePath 是新文件的绝对路径

场景: 选区变化时收到 selection_changed（带文本和行范围）
  测试:
    过滤: test_selection_changed_with_text_and_range
    层级: 集成
  假设 shadow CLI 已连接 IDE
  当 用户在 VSCode 中选中第 10-15 行
  那么 shadow 收到 selection_changed 通知，text 包含选中内容，selection.start.line=10，selection.end.line=15，isEmpty=false

场景: 新通知覆盖旧缓存
  测试:
    过滤: test_new_selection_overrides_cache
    层级: 单元
  假设 shadow 已缓存选区 A（file.rs:10-15）
  当 收到新的 selection_changed（other.rs:20-25）
  那么 缓存被覆盖为 other.rs:20-25，旧选区不再保留

场景: 连接断开时清除缓存
  测试:
    过滤: test_disconnect_clears_cached_selection
    层级: 单元
  假设 shadow 已缓存选区且 WebSocket 连接活跃
  当 WebSocket 断开
  那么 缓存的选区被清除，状态栏移除 ide 标记，会话不中断

<!-- 来源: shadow-ide-integration -->

### Rule: ide-inject — prompt 上下文注入

场景: 有选区时注入完整上下文
  测试:
    过滤: test_prompt_injects_selection_context
    层级: 集成
  假设 shadow 缓存的选区是 file.rs 第 10-15 行，文本是 "fn main() {}"
  当 用户提交消息 "解释一下这段代码"
  那么 发送给模型的用户消息前拼接了 IDE 上下文块：当前文件绝对路径、行范围 10-15、fenced code block 包裹的选中文本

场景: 只有当前文件无选区时只注入路径
  测试:
    过滤: test_prompt_injects_file_path_only_when_no_selection
    层级: 集成
  假设 shadow 缓存的选区 isEmpty=true，filePath 是 /path/to/file.rs
  当 用户提交消息
  那么 发送给模型的用户消息前只拼接一行当前文件路径，无选区文本

场景: 无选区无文件时不注入
  测试:
    过滤: test_prompt_no_injection_when_no_context
    层级: 集成
  假设 shadow 未连接 IDE 或缓存为空
  当 用户提交消息
  那么 用户消息原样发送，无任何 IDE 上下文块

场景: 选区变化后新 prompt 用新值
  测试:
    过滤: test_prompt_uses_latest_cached_selection
    层级: 集成
  假设 第一次 prompt 时缓存是 file.rs:10-15，之后用户改选 file.rs:20-30，第二次 prompt
  当 第二次 prompt 发送
  那么 第二次 prompt 的上下文块反映 file.rs:20-30，不是旧值

<!-- 来源: shadow-ide-integration -->

### Rule: ide-cmd — /ide 命令

场景: 无锁文件时提示安装
  测试:
    过滤: test_ide_cmd_no_lock_file_shows_install_hint
    层级: 集成
  假设 ~/.shadow/ide/ 目录不存在或无锁文件
  当 用户输入 /ide
  那么 提示安装 shadow-ide 扩展，给出 marketplace 名称或 VSIX 路径

场景: 有锁文件未连接时尝试连接
  测试:
    过滤: test_ide_cmd_connects_when_disconnected
    层级: 集成
  假设 锁文件存在但 shadow 未连接
  当 用户输入 /ide
  那么 尝试连接，成功则显示当前文件/选区状态

场景: 已连接时选择断开
  测试:
    过滤: test_ide_cmd_disconnect_when_connected
    层级: 集成
  假设 shadow 已连接 IDE 且缓存有选区
  当 用户输入 /ide 并确认断开
  那么 连接关闭，缓存清除，状态栏移除 ide 标记

<!-- 来源: shadow-ide-integration -->

### Rule: ide-status — 状态栏显示

场景: 已连接时状态栏显示当前文件
  测试:
    过滤: test_status_bar_shows_ide_file_when_connected
    层级: 单元
  假设 shadow 已连接 IDE，缓存 isEmpty=true，filePath 是 /path/to/main.rs
  当 渲染状态栏
  那么 状态栏包含 "ide: main.rs"

场景: 有选区时状态栏显示行范围
  测试:
    过滤: test_status_bar_shows_ide_selection_range
    层级: 单元
  假设 shadow 已连接 IDE，缓存 file.rs 第 10-15 行
  当 渲染状态栏
  那么 状态栏包含 "ide: file.rs:10-15"

场景: 断开时状态栏移除 ide 标记
  测试:
    过滤: test_status_bar_removes_ide_on_disconnect
    层级: 单元
  假设 WebSocket 断开
  当 渲染状态栏
  那么 状态栏不含 "ide:" 前缀

<!-- 来源: shadow-ide-integration -->

## 边界

- 禁止做 shadow → IDE 的工具调用（openFile / diff / saveDocument）——v1 只收通知
- 禁止做 Zed / JetBrains 支持——Zed 扩展 WASM 沙箱无 socket API
- 禁止做 TLS——loopback 流量，TLS 不提供额外保护
- 禁止在日志或诊断输出中打印 authToken 值
- 禁止在收到通知时立即注入上下文——只在用户提交 prompt 时读取缓存值

<!-- 来源: shadow-ide-integration -->
