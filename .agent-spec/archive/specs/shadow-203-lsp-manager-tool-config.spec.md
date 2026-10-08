spec: task
name: "LSP 管理器/lsp 工具/shadow.toml [lsp] 配置"
inherits: project
tags: [lsp, shadow-lsp, tools, config, done]
depends: [shadow-202-lsp-client-base]
estimate: 2d
---

## 意图

shadow-lsp 第二层：多 server 编排层与模型工具面。编排层按扩展名路由到对应
LSP server（首注册者胜出）、维护文档 LRU 与崩溃重启策略；`lsp` 工具以单工具
9 操作注册进 ToolRegistry（D1 定夺）；`shadow.toml` 新增 `[lsp]` 配置节并在
装配期降级解析（误声明不中止会话）。诊断注入与 Edit/Write 挂钩属 204。

## 已定决策

- 路由表：文件扩展名小写映射到 server 名列表，同扩展名首注册者胜出，后续注册者
  仅产警告不参与路由（对齐 CC plugins/3090.js:59-72 行为）
  [2026-09-17 复审修复轮定夺：修订留痕归一化单源] 声明扩展名的所有入口（extension map
  构建、路由表构建）统一小写归一化——直连构造器传大写键也与查询侧 `extension_of`
  小写读法一致（contract 047 的解析层归一化只是兜底）
- extensionToLanguage 必填且至少 1 项映射；`command` 必填非空
- 惰性 spawn（D5 定夺）：启动仅建路由表不 spawn 任何进程；首文件访问命中路由且
  目标 server 处于未启动/错误态时才启动（对齐 CC ensureServerStarted）
- 文档 LRU 上限 50（`[lsp].max_open_documents` 可调）；驱逐最旧文档时补发 didClose
- 崩溃重启：`restart_on_crash` 默认 true、`max_restarts` 默认 3；超限后该 server
  置永久错误并停止重启；主动 restart 与崩溃重启各自独立计数（对齐 CC core/3089.js）
- 工具面（D1/D6 定夺）：单工具名 `lsp`，9 操作枚举入参；`is_concurrency_safe: true`、
  `interrupt_behavior: Cancel`、`external_output: true`（server 产物为外部内容）、
  只读无审批；子代理工具面不注册 lsp 工具
- `workspace_symbol` 操作的 `file_path` 参数可选（其余 8 操作必填）——修正 CC
  反面清单 5 的 schema 与语义不一致。带路径时仍为纯路由提示（不 didOpen/不 LRU/
  不过尺寸门），但路径必须真实存在（metadata 存在性检查，幻觉路径返回 cannot stat
  的 usage 错误而非静默启动 server）
  [2026-09-17 复审修复轮定夺：修订留痕存在性前置]
- 错误面：server 未配置/未启动失败/操作不支持等错误经 `ToolOutput::is_error = true`
  返回（修正 CC 反面清单 3 的散文 tool_result）
- 文件大小守卫：目标文件 >10MB（10_000_000 字节）拒绝且不发 didOpen
  [2026-09-17 复审修复轮定夺：修订留痕从未打开语义] 拒绝是「从未打开」规则而非永久禁令：
  冷会话直开超大文件拒绝且不 spawn（stat 先于任何启动）；已在 server 打开的文档不重复
  拒绝（didOpen 后文件可合法增长；编辑路径无门为契约有意——best-effort 同步已落盘写入）
- 结果整形：人类可读格式化（definition/references 按文件分组行列、hover 带
  `Hover info at L:C:` 头）；空结果返回解释性文案（如「光标不在符号上或定义位于
  LSP server 未索引的外部库」）；总输出超 100_000 字符截断并标注
- git ignore 过滤：definition/references/implementation/workspaceSymbol 结果经
  `git check-ignore` 过滤（整体超时 5s；git 不可用时跳过过滤不失败）
  [2026-09-16 评审修复轮 C12 定夺：修订留痕单进程形态] 原「分批 50 argv」对仓外路径
  fatal（exit 128 整体放弃）——改为单进程 `--stdin -z` + 仓库根预分区（仓外路径按构造
  不可能命中 ignore 规则，永不进 git）
  [2026-09-17 复审修复轮定夺：修订留痕 canonical 喂入] rev-parse 根是 canonical 真实
  路径而调用方路径可为别名（macOS /private/var、符号链接 workspace）——文本前缀失配=
  过滤 fail-open 泄漏；且仓库内别名路径原样喂入触发 `beyond a symbolic link` fatal。
  现全部候选路径先 canonical 化（容忍已删尾段：最长存在祖先 canonical 化+词法余段）再
  分类与喂入，回显按索引映射回调用方原字符串
- 配置节（D3 定夺，唯一配置源）：`lsp.servers` 下按名字键逐个声明 server，支持 command（必填）、
  args、env（KEY=VALUE 数组保留大小写）、extension_to_language（必填 ≥1）、
  diagnostics（默认 true）、startup_timeout_secs（默认 30，须正整数）、
  restart_on_crash（默认 true）、max_restarts（默认 3，须非负整数）、
  shutdown_timeout_secs（默认 10，须正整数；优雅停止超时后强杀）、
  initialization_options（表透传 initialize）、settings（start 成功后经
  workspace/didChangeConfiguration 下发并对 workspace/configuration 按 section 应答）
- `[lsp]` 顶层：max_open_documents（默认 50）；不提供 transport 与 workspaceFolder
  字段（socket 是 CC 死配置；workspaceFolder 统一用会话 cwd 推导）
- 零 LSP 配置 → lsp 工具不注册（对齐 CC isEnabled 语义，装配期决定）
- 误声明 → stderr 分类错误行 + 会话继续建（降级不中止，对齐 run.rs declared_mcp_servers
  纪律）；诊断 handler 失败有可观测计数（反面清单 4 于 204 落地，本约落 server 级
  状态可查面）
- `shadow.toml.example` 与 SAMPLE_CONFIG 字节镜像守卫同步更新（含 [lsp] 注释样例段）

## 边界

### Allowed Changes
- crates/shadow-lsp/**
- crates/shadow-config/src/**
- crates/shadow-cli/src/run.rs（declared lsp servers 解析函数与接线）
- shadow.toml.example
- specs/shadow-203-lsp-manager-tool-config.spec.md

### 禁止做
- 不改 shadow-mcp 任何文件
- 不做诊断被动注入与 Edit/Write 挂钩（204）
- 不改 `Tool` trait / `ToolDefinition` 形状
- 不实现 9 操作之外的 LSP 能力（completion/codeAction/rename/formatting）
- 不在交互面之外新增 CLI 子命令（/lsp 类斜杠命令属排除范围）

## 排除范围

- 诊断被动注入、wire 版本、审计面（204）
- Edit/Write 落盘挂钩（204）
- LSP server 二进制的自动发现/安装（用户自装自配）
- 远程（ssh/serve 会话）LSP 支持
- SDK（AgentHarness）侧的 LSP 装配面（SDK 用户自接 registry，另行合约）

## 完成条件

场景: 同扩展名两 server 首注册者胜出
  测试:
    过滤: test_lsp_route_first_registration_wins
    层级: 集成
  假设 两个 server 均声明扩展名 rs
  当 构建路由表
  那么 rs 仅路由到先注册者且产出一条冲突警告

场景: 大写声明扩展名经归一化路由
  测试:
    过滤: test_lsp_uppercase_extension_config_routes
    层级: 集成
  假设 某 server 声明大写扩展名 TS
  当 对 component.TS 与 component.ts 分别路由并打开
  那么 两者命中同一路由且 didOpen 端到端送达

场景: 未命中扩展名返回无 server 错误
  测试:
    过滤: test_lsp_route_miss_returns_no_server_error
    层级: 集成
  假设 路由表仅含 rs
  当 请求扩展名 py 的文件
  那么 返回无可用 server 的 is_error 结果

场景: 惰性 spawn 建表不启动首访问才启动
  测试:
    过滤: test_lsp_lazy_spawn_on_first_file_access
    层级: 集成
  假设 已声明一个合法 server
  当 构建管理器
  那么 无子进程产生；首次 openFile 时才 spawn 并完成握手

场景: 文档 LRU 驱逐补发 didClose
  测试:
    过滤: test_lsp_lru_eviction_sends_did_close
    层级: 集成
  假设 max_open_documents 为 2 且已打开 2 个文档
  当 打开第 3 个文档
  那么 最旧文档被驱逐且补发 didClose，驱逐后对该文件的请求触发重新打开

场景: 崩溃重启达上限转永久错误
  测试:
    过滤: test_lsp_restart_exhaustion_permanent_error
    层级: 集成
  假设 max_restarts 为 2 且 server 持续以非零码退出
  当 连续崩溃 3 次
  那么 第 3 次后置永久错误且不再重启，后续请求返回该错误

场景: restart_on_crash 关闭时不重启
  测试:
    过滤: test_lsp_restart_disabled_fails_immediately
    层级: 集成
  假设 restart_on_crash 为 false 且 server 崩溃一次
  当 客户端感知退出
  那么 直接置错误态且无重启尝试

场景: lsp 工具 hover 全链路
  测试:
    过滤: test_lsp_tool_hover_round_trip
    层级: 集成
  假设 已配置桩 server 且文件已注册路由
  当 调用 lsp 工具 hover 操作
  那么 工具结果含 Hover info at 行:列 头与 server 返回内容

场景: workspace_symbol 无需 file_path
  测试:
    过滤: test_lsp_tool_workspace_symbol_without_file_path
    层级: 集成
  假设 已配置桩 server
  当 调用 lsp 工具 workspace_symbol 且不传 file_path
  那么 请求发出且返回符号列表（不触发文件打开）
  <!-- lint-ack: verification-metadata-suggestion — 替身：桩 server（假设步已声明）；file_path 缺省路径为纯参数装配逻辑 -->

场景: 无 server 时错误走 is_error 面
  测试:
    过滤: test_lsp_tool_unconfigured_returns_is_error
    层级: 集成
  假设 零 LSP 配置场景下构造的孤儿调用
  当 lsp 操作执行
  那么 ToolOutput.is_error 为 true 且文案说明未配置

场景: 超大文件拒绝
  测试:
    过滤: test_lsp_tool_rejects_oversized_file
    层级: 集成
  假设 目标文件大于 10000000 字节
  当 调用 lsp 工具任一需开文件的操作
  那么 返回 is_error 结果且未发出 didOpen（冷会话不 spawn server）

场景: 已打开文档越过尺寸限不再拒绝
  测试:
    过滤: test_lsp_size_gate_spares_already_open_documents
    层级: 集成
  假设 文档已在 server 打开后外部增长到大于 10000000 字节
  当 对该文档再次执行查询操作
  那么 查询照常路由成功（warm hit 不重复拒绝）

场景: workspaceSymbol 幻觉路径返回 usage 错误
  测试:
    过滤: test_lsp_tool_workspace_symbol_nonexistent_path_is_usage_error
    层级: 集成
  假设 workspaceSymbol 携带一个磁盘上不存在的 file_path 路由提示
  当 操作执行
  那么 返回 cannot stat 的 is_error 结果且未启动任何 server

场景: git ignore 结果过滤
  测试:
    过滤: test_lsp_references_filtered_by_git_ignore
    层级: 集成
  假设 桩 server 返回含 target/ 下被 ignore 路径的引用列表
  当 findReferences 结果整形
  那么 被 git check-ignore 命中的条目被过滤且 git 不可用时列表原样保留
  <!-- lint-ack: verification-metadata-suggestion — 替身：真实 git 仓库临时目录（假设步声明 target/ 被 ignore）；过滤批参数在断言中核对 -->

场景: git ignore 过滤经符号链接别名仍生效
  测试:
    过滤: test_lsp_git_ignore_filter_survives_symlinked_aliases
    层级: 集成
  假设 真实 git 仓库含被 ignore 的 target/ 目录且 workspace 经仓库内符号链接别名访问
  当 findReferences 结果携带别名形态 URI
  那么 被 ignore 条目仍被过滤（canonical 化对齐 rev-parse 根，不 fail-open）

场景: 超长结果截断
  测试:
    过滤: test_lsp_tool_output_truncated_at_limit
    层级: 集成
  假设 server 返回超 100000 字符的结果
  当 工具整形输出
  那么 输出在 100000 字符内且带截断标注

场景: 配置全字段解析与默认值
  测试:
    过滤: test_lsp_config_full_fields_and_defaults
    层级: 单元
  假设 shadow.toml 含 [lsp] 与 [lsp.servers.demo] 全字段样例及另一仅 command 的
    最小样例
  当 解析配置节
  那么 全字段按声明类型读取且最小样例获得全部默认值（diagnostics true、
    startup_timeout_secs 30、restart_on_crash true、max_restarts 3、LRU 50）

场景: 缺 extension_to_language 报分类错误
  测试:
    过滤: test_lsp_config_missing_extension_map_is_classified_error
    层级: 单元
  假设 [lsp.servers.bad] 仅有 command
  当 解析配置
  那么 返回指名 lsp.servers.bad 的分类错误且不产生该 server 条目

场景: 误声明降级会话继续
  测试:
    过滤: test_lsp_misdeclaration_degrades_session_build
    层级: 单元
  假设 配置含一个非法 [lsp.servers.*] 节
  当 会话装配
  那么 stderr 输出该错误行且会话继续构建、其余合法 server 照常可用

场景: 零配置不注册工具
  测试:
    过滤: test_lsp_zero_config_registers_no_tool
    层级: 单元
  假设 配置无 [lsp] 节
  当 会话装配完成
  那么 ToolRegistry 不含 lsp 工具且无 lsp 相关 stderr 输出

场景: settings 下发与 configuration 应答
  测试:
    过滤: test_lsp_settings_push_and_configuration_reply
    层级: 集成
  假设 server 配置含 settings 表且启动成功
  当 握手完成
  那么 发出 workspace/didChangeConfiguration 携带 settings，且对 server 的
    workspace/configuration 请求按 section 取值应答

场景: 空结果返回解释性文案
  测试:
    过滤: test_lsp_tool_empty_result_explanatory_text
    层级: 集成
  假设 桩 server 对 goToDefinition 返回空结果
  当 lsp 工具整形输出
  那么 结果含解释性文案（光标不在符号上或定义位于未索引外部库）且 is_error 为 false

场景: 主动 restart 独立于崩溃计数
  测试:
    过滤: test_lsp_manual_restart_independent_counter
    层级: 集成
  假设 server 已被主动 restart 2 次
  当 server 崩溃一次
  那么 崩溃重启按自身预算（max_restarts）判断，主动 restart 次数不计入

场景: 优雅停止超时强杀
  测试:
    过滤: test_lsp_shutdown_timeout_force_kill
    层级: 集成
  假设 桩 server 收到 shutdown 请求后不响应
  当 shutdown_timeout_secs 耗尽
  那么 子进程被强制回收且 stop 调用返回

场景: 单 server 启动失败不拖垮其他 server
  测试:
    过滤: test_lsp_one_server_start_failure_isolated
    层级: 集成
  假设 两个已声明 server 其一握手失败
  当 另一 server 路由的文件请求到达
  那么 该请求正常执行且失败 server 的后续请求快速返回错误不挂起

场景: 工具入参非法被拒绝
  测试:
    过滤: test_lsp_tool_invalid_args_rejected
    层级: 集成
  假设 hover 操作入参缺 character 或 line 为负数
  当 lsp 工具执行
  那么 返回 is_error 参数校验错误且未发出任何 LSP 请求

场景: example 字节镜像守卫
  测试:
    过滤: test_shadow_toml_example_is_byte_mirror_of_sample
    层级: 单元
  假设 SAMPLE_CONFIG 已含 [lsp] 注释样例段
  当 对照 shadow.toml.example
  那么 两文件逐字节相同（既有守卫测试继续通过）
