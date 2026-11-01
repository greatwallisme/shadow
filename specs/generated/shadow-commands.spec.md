spec: capability
name: "shadow-commands"
tags: [capability]
satisfies: [REQ-SHADOW-012-CMD, REQ-SHADOW-042-COMMANDS, REQ-SHADOW-043-COMMANDS]
---
## 意图

斜杠命令分派层（合约 014 / 043 / 226）。它只做三件事：把一行 `/name args` 切成 (name, args)、在
自己的注册表里查命令、把命令体转成宿主能消费的结果。**它不持任何会话状态**——cwd / effort / 旗标 /
压缩 / 记忆 / IDE 连接全在宿主，`/cd`、`/effort`、`/experimental`、`/reload`、`/add-dir`、`/ide`
这些内建在本层的臂只是 usage 兜底面，交互环在 `route_submit` 就把它们截走了（CM-2：v1 无第二个
消费者）。把会话状态塞进 dispatcher 会让两条真相链并存。

结果形状是这份 crate 的全部价值：`CommandResult` 三态——`Output` 只属于内建，`Expansion` 只属于
自定义命令（markdown 渲染体与 Lua 返回文本都驱动回合，043），失败一律 `Error`。非交互消费者必须
只凭形状就能区分「已展开」与「未执行」，所以 MCP prompt 节点在非交互臂是 `Error(Execution)` 携
interactive-only 文案，绝不用成功形状糊过去（N-5）。

三条单源纪律：`parse_command_line` 是分发器与宿主拦截面共用的唯一 tokenizer（tab 与连续空格同判，
否则一条命令会「拦截面认得、分发器不认得」）；markdown 正文只经 `shadow-protocol::template_render`
渲染（宿主共享活 cell，使 `/cd`、`/effort` 的翻转对下一次 dispatch 立即可见；未挂 cell 时全部形参
保留原文——这是缺省形态，不是错误）；`Builtin` 是穷举枚举，新增内建不带描述或漏接分支即编译失败。
Lua 命令的 VM 面必须跑在阻塞池（`spawn_blocking`），不得钉死 async worker。

## 边界

### Allowed Changes

- 本能力契约的变更面：它自己的 crate 与其既有跨层接触点（见下方细化范围）、以及本契约文件本身

细化范围（说明性，不参与边界匹配）：crates/shadow-commands/**：src/commands.rs、src/loader.rs、src/lib.rs 及其内联测试模块

能力契约不列路径 glob：guard 把同一份变更集套给目录内全部契约，per-crate 的 glob 会让任一单 crate
提交把其余契约判 not covered；对显式 change set 的机械执法属 task 层契约（agent-spec 项目规则）。

### Forbidden
- 禁 dispatcher 自建渲染逻辑——正文渲染必须经 `shadow-protocol::template_render` 单源
- 禁 dispatcher 内联执行 Lua VM——必须 `tokio::task::spawn_blocking` 跑阻塞池
- 禁 MCP prompt 节点在非交互臂产出 Output 成功形状——必须 Error(CommandError::Execution) 携 interactive-only 文案
- 禁 tokenzier 多源——`parse_command_line` 是 dispatch_line 与宿主拦截面共享的单源（含 tab 分隔一致解析）
- 禁 dispatcher 持会话状态（cwd/effort/flag/compact/memory/IDE 连接）——宿主路由（route_submit），dispatcher 只报 usage/ready 面
- 禁 markdown 命令解析 shadow-frontmatter 切分单源之外的逻辑——`description` 键外的 frontmatter 键 v1 忽略
- 禁扫描子目录或非 `.md` 文件；禁 stem 带空白/控制字符/空名入载荷（跳过+警告点名文件）

## 完成条件

### Rule: command-dispatch — 分发

场景: 内建命令执行 等 3 项见证
  标签: critical
  测试:
    过滤: test_builtin_command_dispatch
    过滤: test_custom_markdown_command
    过滤: test_lua_command_execution
    层级: 单元
  假设 内建命令执行：一个已注册内建表的 dispatcher；自定义 markdown 命令：用户配置了一个 markdown 命令；Lua 命令执行：一个以 Lua 实现的命令
  当 内建命令执行：执行 `/status`；自定义 markdown 命令：执行该 `/command`；Lua 命令执行：执行
  那么 以下各条同时成立：
    - 内建命令执行：输出就绪行并点出可用命令数（计数随注册表实时增减，非固定文案）
    - 自定义 markdown 命令：命令体以扩展（Expansion）形状返回并驱动回合，永不落内建 Output 面
    - Lua 命令执行：Lua 脚本返回值以扩展（Expansion）形状返回，与脚本返回逐字一致

### Rule: command-registry — 注册表语义

场景: 内建表去重与后写胜出 等 5 项见证
  测试:
    过滤: test_stock_builtin_table_is_collision_free
    过滤: test_unknown_command_rejected
    过滤: test_unknown_command_rejected_182
    过滤: test_plugin_namespace_isolation
    过滤: test_builtin_exhaustiveness_after_effort
    过滤: test_builtin_entries_carry_descriptions
    层级: 单元
  假设 内建表去重与后写胜出：新建 stock dispatcher 并重复注册同名命令；未知命令拒绝：执行一个不存在的 `/command`（182 同步包装器同路径）；插件命名空间隔离：两个插件定义同名 `cmd`；Effort 入枚举后全体内建行为不变：182 加入 `Builtin::Effort` 后的 dispatcher；内建菜单描述非空：新建 stock dispatcher
  当 内建表去重与后写胜出：收集全部注册名并对照重复注册后的分派结果；未知命令拒绝：分发；插件命名空间隔离：注册；Effort 入枚举后全体内建行为不变：逐一执行既有内建与未知命令；内建菜单描述非空：经 `entries()` 列出全部内建
  那么 以下各条同时成立：
    - 内建表去重与后写胜出：stock 表内建名互不重复；重复注册可观测后写胜出（新体接管名字）
    - 未知命令拒绝：返回 `unknown_command` 错误且不执行任何动作
    - 插件命名空间隔离：命令名以 `plugin:<name>:<cmd>` 隔离互不冲突且不泄漏顶层 `cmd`
    - Effort 入枚举后全体内建行为不变：每个内建保持原行为；`/effort` 与显式分派同结果；未知命令仍报 UnknownCommand
    - 内建菜单描述非空：每个内建配非空菜单描述（`Builtin::description` 穷举匹配使新内建无描述即编译错误）

### Rule: command-tokenizer — 单源 tokenizer

场景: 单源解析 等 3 项见证
  测试:
    过滤: test_parse_command_line_single_source
    过滤: test_parse_command_line_tab_separator_single_source
    过滤: test_dispatch_lua_runs_off_executor
    层级: 单元
  假设 单源解析：输入行以 `/` 前缀或无 `/` 前缀、带参数或裸命令、含首尾空白；制表符分隔命令名一致解析：输入行以制表符分隔命令名与参数；Lua 命令不冻结执行器：一个长时间运行的 Lua 命令经 dispatch 执行
  当 单源解析：经 `parse_command_line` 解析并交 dispatch_line 分派；制表符分隔命令名一致解析：dispatcher 与宿主拦截面各自解析；Lua 命令不冻结执行器：该 async 分派被 await
  那么 以下各条同时成立：
    - 单源解析：命令名与 args 按首次空白切分（无 `/` 前缀返回 None 拒绝）；未知命令带参同样按 (name, args) 形状报 UnknownCommand
    - 制表符分隔命令名一致解析：两侧命令名与 args 完全一致（首次空白 run 切分，tab 与多空格形态一致）
    - Lua 命令不冻结执行器：VM 跑在阻塞线程池（spawn_blocking）且回归面 runtime 不被钉死

### Rule: command-errors — 错误面

场景: 裸斜杠点名空命令名 等 2 项见证
  测试:
    过滤: test_empty_command_name_names_the_problem
    过滤: test_mcp_prompt_outside_interactive_is_an_error_not_output
    层级: 单元
  假设 裸斜杠点名空命令名：提交一个裸 `/`（解析产出空命令名）；MCP prompt 命令在非交互臂呈错误形状：`Command::McpPrompt` 节点被非交互分派（宿主未拦截的路径）
  当 裸斜杠点名空命令名：dispatch_line 处理；MCP prompt 命令在非交互臂呈错误形状：dispatch 处理
  那么 以下各条同时成立：
    - 裸斜杠点名空命令名：返回执行错误且文案点名「empty command name」，不再产出「unknown command `/`」的误导形状
    - MCP prompt 命令在非交互臂呈错误形状：结果为 Error(CommandError::Execution) 携「interactive-only」文案——非交互消费者按结果形状即可区分「已展开」与「未执行」

### Rule: host-routed-builtins — 宿主路由内建面

场景: reload 非交互 usage 面 等 3 项见证
  测试:
    过滤: test_reload_t0_reports_usage_contract
    过滤: test_cd_builtin_reports_usage_contract
    过滤: test_add_dir_builtin_reports_usage_contract
    层级: 单元
  假设 reload 非交互 usage 面：非交互 dispatcher（T0 帧面）；cd 非交互 usage 面：非交互 dispatcher（cwd slot 在交互会话工具上下文）；add-dir 非交互 usage 面：非交互 dispatcher（additional-dirs slot 在交互会话工具上下文）
  当 reload 非交互 usage 面：执行 `/reload`；cd 非交互 usage 面：执行 `/cd /tmp`；add-dir 非交互 usage 面：执行 `/add-dir /tmp`
  那么 以下各条同时成立：
    - reload 非交互 usage 面：输出 usage 合同文案（reload: interactive only）且绝不真正重载
    - cd 非交互 usage 面：输出 usage 合同文案（cd: interactive only）且绝不移动目录
    - add-dir 非交互 usage 面：输出 usage 合同文案（add-dir: interactive only + 列出现有集合提示）且绝不扩目录集；描述为 CC 措辞

### Rule: experimental-route — 路由与语法

场景: 非交互 dispatcher 回 usage 文案
  测试:
    过滤: test_experimental_builtin_usage
    层级: 单元
  假设 非交互 dispatcher 注册 `experimental`
  当 dispatch `/experimental`
  那么 返回 usage 提示而非执行开关，且含 `/experimental [<name> [on|off]]` 同串文法（交互 usage 错误与渲染 footer 同字节）

### Rule: mcp-prompt-nodes — MCP prompt 节点

场景: prompts 注册为 slash 命令并补全面列出 等 3 项见证
  测试:
    过滤: test_prompts_register_as_mcp_commands
    过滤: test_prompt_args_zipped_positionally
    过滤: test_prompt_command_carries_description_and_required
    层级: 单元
  假设 prompts 注册为 slash 命令并补全面列出：两个 server prompts 以 `mcp__<server>__<prompt>` 拼写注册；参数按位 zip：声明参数名列表与命令行参数；description 与 required 随节点：一个带 description 与 required 声明的 prompt 节点
  当 prompts 注册为 slash 命令并补全面列出：查 `names()` 与 `entries()`；参数按位 zip：按位 zip 到 `prompts/get` arguments 对象；description 与 required 随节点：经 `entries()` 列出并经 `get()` 取回节点
  那么 以下各条同时成立：
    - prompts 注册为 slash 命令并补全面列出：两 prompt 均注册且可补全；非交互分派产出 interactive-only 错误形状（非 Output）
    - 参数按位 zip：位置对位注入；耗尽列表产空字符串保请求形状 total；多余参数忽略；无声明参数产空对象
    - description 与 required 随节点：菜单项携 description；节点携全部声明参数名与 required 名列表（2026-10-01 review 修复：description 曾随 wire 丢失，required 曾解析后丢弃）

### Rule: variable-rendering — 模板变量渲染

场景: 正文四变量替换 等 3 项见证
  标签: critical
  测试:
    过滤: test_command_body_renders_identity_variables
    过滤: test_command_body_missing_effort_keeps_form
    过滤: test_command_body_undefined_form_kept_verbatim
    层级: 单元
  假设 正文四变量替换：一份 command 正文含全部四个 SHADOW_ 变量且会话有 id 与 effort；effort 无值留原文：会话 effort 未设置；正文未定义形参保留原文：command 正文含未定义形参
  当 正文四变量替换：command 加载渲染；effort 无值留原文：command 正文含 effort 形参；正文未定义形参保留原文：command 加载渲染
  那么 以下各条同时成立：
    - 正文四变量替换：正文含项目 cwd、会话 id、effort 档值（skill 目录形式保留原文——command 无 skill 目录来源）
    - effort 无值留原文：该形参保留原文
    - 正文未定义形参保留原文：该形参逐字保留

### Rule: custom-command-loading — 生产加载与扩展形状

场景: 目录扫描产载荷 等 6 项见证
  测试:
    过滤: test_scan_markdown_commands_loads_dir
    过滤: test_scan_markdown_commands_skips_invalid_names
    过滤: test_scan_markdown_command_frontmatter_description
    过滤: test_scan_markdown_commands_ignores_subdirectories_and_extensions
    过滤: test_scan_markdown_commands_missing_dir_is_a_warning
    过滤: test_scan_markdown_commands_follows_symlinks
    层级: 单元
  假设 目录扫描产载荷：目录含两个合法 `.md` 命令文件；非法 stem 跳过并警告：目录含 stem 带空白的 `.md` 文件与合法文件各一；frontmatter 切分与 description：命令文件带 frontmatter 且含 description 键与其他键；子目录与非 markdown 扩展名忽略：目录含子目录（内有 `.md`）与 `.txt` 文件；缺失目录产警告：扫描一个不存在的目录；软链命令文件跟随加载：命令目录含指向别处的 `.md` 软链（dotfiles 式布局）
  当 目录扫描产载荷：扫描；非法 stem 跳过并警告：扫描；frontmatter 切分与 description：扫描；子目录与非 markdown 扩展名忽略：扫描；缺失目录产警告：扫描；软链命令文件跟随加载：扫描
  那么 以下各条同时成立：
    - 目录扫描产载荷：产两条载荷且 stem、description、正文逐字段正确（输出：载荷表）
    - 非法 stem 跳过并警告：非法文件跳过、警告点名文件名与原因、合法文件照常入载荷（输出：警告行文本）
    - frontmatter 切分与 description：载荷 description 取该键、正文为剥 frontmatter 后内容、其余 frontmatter 键被忽略（输出：两字段值）
    - 子目录与非 markdown 扩展名忽略：子目录不递归进入、非 `.md` 扩展名不加载，扫描结果空表且无警告
    - 缺失目录产警告：产一条警告点名目录与原因、载荷表空
    - 软链命令文件跟随加载：软链被跟随加载（`is_file` 跟随链接而非 `DirEntry::file_type`）、载荷字段正确

场景: markdown 命令分发产扩展形状 等 2 项见证
  测试:
    过滤: test_markdown_command_dispatch_expands_arguments
    过滤: test_lua_command_dispatch_expands_output
    层级: 单元
  假设 markdown 命令分发产扩展形状：注册一个正文含 `${SHADOW_ARGUMENTS}` 的 markdown 命令；Lua 命令分发产扩展形状：注册一个返回文本的 Lua 命令
  当 markdown 命令分发产扩展形状：带 args 分发；Lua 命令分发产扩展形状：分发
  那么 以下各条同时成立：
    - markdown 命令分发产扩展形状：结果为扩展形状且参数已替换；裸命令无参时该形式保留原文（输出：扩展文本）
    - Lua 命令分发产扩展形状：结果为扩展形状且文本即脚本返回、永不落内建 Output 面（输出：扩展文本）
