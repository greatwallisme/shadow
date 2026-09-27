spec: task
name: "shadow-006-tool-system"
inherits: project
tags: [m1, tools, orchestration]
depends: [shadow-002-core-loop, shadow-007-permission-model]
estimate: 6d
satisfies: [REQ-SHADOW-019]
---
## 意图

实现工具系统：内建工具集 + 工具 schema + 编排四层执行 + 并行准入门控 + 结果预算。
工具是 agent 与本地环境交互的唯一通道，必须保证注册顺序字节稳定（§7.1）与并行安全。

## 已定决策

- 内建工具集与固定插入序：`read` / `ls` / `grep` / `glob` / `edit` / `write` / `apply_patch` / `bash` / `task` / `TaskCreate` / `TaskUpdate` / `TaskGet` / `TaskList`，尾部追加 `web_search` / `web_fetch`（合约 156：web_search 仅在配置了搜索密钥时进表，web_fetch 恒注册；任务工具族系 [2026-09-24 质询修订] 174 四工具接替原 `todo` 位）
- 注册顺序：内建 → 扩展 → MCP，会话内固定，不随轮次变化
- 编排四层：`registry` → `router` → `orchestrator` → 执行器
- 并行准入门控：`isConcurrencySafe` 为真才并行；写/状态改变工具串行
- 保序回填：并行工具结果按原始调用顺序回填（`original_order`）
- 结果预算：单结果 ≤ 50K 字符超限落盘 + 路径预览；每轮聚合 ≤ 200K 字符；绝对上限 100K tokens
- 中断行为：`interruptBehavior`（`cancel` / `block`），超时中止并回填错误
- 执行超时（2026-09-01 原地修订，CC 对齐，用户定夺）：默认 120 秒
  （`DEFAULT_EXEC_TIMEOUT`，CC `BASH_DEFAULT_TIMEOUT_MS` 同值——原 30 秒
  硬编码会砍掉 find/构建类长命令）；`[tools] exec_timeout_secs` 经
  `resolve_tool_limits` 单源解析覆盖（>600 秒分类启动报错，139 纪律）；
  bash 工具 schema 暴露 per-call `timeout` 毫秒参数（模型可对慢命令自带
  更长超时），**钳制上限 600 秒**（`MAX_EXEC_TIMEOUT`，CC
  `BASH_MAX_TIMEOUT_MS` 同值）——超限请求钳到帽而非报错；**该参数同时
  约束 orchestrator 外层 drop 预算与 bash 内层 graceful deadline 两层**
  （外层短于请求值会先 drop future，扩展臂失效）；ask-gated 调用仍不受
  外层超时约束（153/169 审批等待无自动超时语义不变）
- 执行超时常量单源与外层预算键声明式（2026-09-01 评审修复）：`DEFAULT_EXEC_TIMEOUT` `MAX_EXEC_TIMEOUT` 由 `shadow-config` 的
  `DEFAULT_EXEC_TIMEOUT_SECS` / `MAX_EXEC_TIMEOUT_SECS` const 派生（编译期
  单源，运行时钳制帽与配置拒绝帽不可能分叉）；外层 drop 预算的参数键经
  `ToolDefinition::outer_timeout_arg` 声明（bash 定义声明 `timeout` 参数键），
  orchestrator 零工具名字符串特判——第二个带 per-call 超时参数的工具只需
  声明自身定义，不改编排层
<!-- lint-ack: decision-coverage — 由 config 四测试（默认/覆盖/误类型/帽）与 bash per-call 三臂测试（延长/遵守/钳制）共同覆盖 -->
<!-- lint-ack: universal-claim — "两层同源"由 test_bash_per_call_timeout_extends_and_clamps 的延长臂（外层必须放行）与遵守臂（内层必须杀）双向钉死 -->
- [006 修订 2026-09-27 TL-2] apply_patch 行级保真：按行保留每行原行终止符
  （CRLF/LF 混合文件未被触及的行零改写），patch 新增行沿用相邻行行尾——
  与 edit 面 `replace` 逐字节保真语义同族；原 `str::lines()`+`join("\n")`
  整文件 CRLF→LF 归一形态退役（实证 `alpha\r\nbeta\r\ngamma` 被静默改写
  为全 LF，CRLF 仓库得到整文件 diff）
- [006 修订 2026-09-27 TL-3/TL-5] read 面行范围与体积帽：schema 增可选
  `offset`（1 起始行号）与 `limit`（最大行数）行范围参数（CC Read 同形，
  Minimal 剖面 search hint「optionally by line range」措辞随之成真）；行范围
  读取按行流式切片（有界内存）；文本路径增 preflight 体积帽（与图片面
  同族，超帽元数据层先拒不整读，报错提示用行范围分段）；字符设备（如
  `/dev/zero`）显式拒绝（原专用线程 `read_to_end` 对其永不返回＝线程泄漏
  + 无界内存，FIFO 可取消路径保留）
- [006 修订 2026-09-27 TL-6] ls 输出字典序排序（对齐 218 glob「消除目录序
  随文件系统漂移」的确定性取向），两个目录列举工具取向一致
- [006 修订 2026-09-27 TL-8] 文件工具路径 `canonicalize` 沙箱复检推广：
  read/ls/edit/write/apply_patch 与 grep/glob 对齐——目标存在则
  canonicalize 后复检 `SandboxGate::check_path`，write/edit 新建目标则
  canonicalize 父目录后拼接文件名复检（157/218 评审修订同款边界语义，
  消除「同一边界检查两种语义」不对称；隔离模式 OS 兜底之上的纵深）
- [006 修订 2026-09-27 TL-9] 状态类文件工具权限面 deny-only 入约背书：
  `gate_permission` 对 `Decision::Ask` 放行（不 park 到审批门）为合约明文
  立场——文件操作已被沙箱路径边界约束、显式 Deny 规则是行政兜底；
  bash/ssh 的 Ask park 面不变。权限判定管线本身仍属合约 007
- [006 修订 2026-09-27 TL-10] 图片 meta 行入清洗域：read 图片分支 meta
  文本构造时经 `sanitize_trusted_content` 受信清洗单源（不可见字符剥离 +
  尖括号中和，不叠加 `<external-data>` 数据边界——Image reference 框架
  自有载体）；决策与场景详见 shadow-033/181，本合约零重复扫描
- [006 修订 2026-09-27 F-1] 悬空 symlink 边界追链：`canonicalize` 失败且
  末段为悬空 symlink 时沿 `read_link` 追链（16 跳帽）至可判定的真实目标
  再复检——原「父目录 canonicalize 拼回词法名」回退对悬空链接复检的是
  链接自身的词法名（唯一不暴露落点的路径形态），`File::create` 跟随链接
  在界外落盘＝TL-8 宣告的边界被回退臂击穿；追链不可判定（链接不可读/
  环超跳帽）显式拒绝，普通缺失目标的父目录回退与自然 IO 错误面不变
- [006 修订 2026-09-27 F-2] 行范围窗口字节预算：`offset`/`limit` 窗口与
  全量读取同受一族体积帽约束（逐次读取 `take` 封顶，未终止超长单行也在
  帽内）——原帽仅在 offset 与 limit 同时缺席时生效，`offset:1`（读到
  EOF）即把超帽文件整个读进内存，「窗口=有界替代」宣告为假；超预算报错
  提示收窄 `offset`/`limit`
- [006 修订 2026-09-27 F-3/F-4/F-5/F-8] 边界复检不迁移操作拼写：沙箱
  复检通过后工具继续以模型书写的词法路径执行 I/O——输出标签、权限规则
  匹配面（`gate_permission` 前缀串）、LSP edit-sync 钩子全部键词法拼写，
  canonicalize 只作边界判定对象；无沙箱时解析完全不跑（默认模式零成本
  零行为变化）。原实现把 canonical 路径喂给 I/O 与钩子：deny 规则按词法
  书写时失配（绕过向）、LSP 文档 LRU 按 URI 失配（didChange 静默丢失）。
  同批：块设备（`/dev/vda` 形态）与字符设备同列显式拒绝（F-5，无界源
  拒绝收全）；read 图片分支对 `offset`/`limit` 显式 `InvalidArguments`
  拒绝（F-8，schema 宣告的参数静默丢弃禁绝）
- [006 修订 2026-09-27 F-12/F-13/F-14] 清理批：read 特殊文件臂 unix/非
  unix 重复段收编共享尾；磁盘流式与内存切片两窗口面共用单一
  `LineWindowCursor`（skip/limit 语义单源）；`MAX_TEXT_READ_BYTES` 与
  `image_meta_line` 可见性收窄到实际消费面

## 边界

### 允许修改
- crates/shadow-core/src/tools/**
- crates/shadow-core/src/tooling/**

### 禁止做
- 不破坏工具注册插入序（前缀字节稳定纪律）
- 不绕过并行准入门控执行写工具
- 不把超过绝对上限的结果直接注入模型

## 完成条件

### Rule: tool-registry — 注册与 schema

场景: 内建工具集注册（critical）
  标签: critical
  测试:
    过滤: test_builtin_tools_registered
    层级: 单元
  假设 一个新建的 ToolRegistry
  当 完成默认激活集注册
  那么 注册顺序为 `read`、`grep`、`edit`、`bash` 等在列且插入序固定

场景: 注册顺序跨轮稳定
  测试:
    过滤: test_registration_order_stable
    层级: 单元
  假设 同一会话连续两轮
  当 序列化工具表
  那么 字节逐一相同（内建 → 扩展 → MCP）

场景: 读改验证闭环
  测试:
    过滤: test_read_edit_verify_loop
    层级: 集成
  假设 模型依次请求 `read` → `edit` → `bash` 验证
  当 工具系统执行三步
  那么 每步 `tool_result` 正确回填且闭环完成

### Rule: tool-orchestration — 编排

场景: 并行准入门控
  测试:
    过滤: test_concurrency_admission_gate
    层级: 单元
  假设 模型请求并行调用一个 `isConcurrencySafe` 只读工具与一个写工具
  当 `orchestrator` 层执行
  那么 只读工具并行、写工具串行

场景: 保序回填
  测试:
    过滤: test_ordered_result_backfill
    层级: 单元
  假设 并行发出 3 个工具调用
  当 结果就绪
  那么 按 `original_order` 回填，而非完成顺序

场景: 写工具串行
  测试:
    过滤: test_write_tools_serialized
    层级: 单元
  假设 两个写工具并发触发
  当 经串行队列执行
  那么 任一时刻仅一个写工具在运行

### Rule: tool-limits — 预算与中断

场景: 单结果超限落盘
  测试:
    过滤: test_single_result_over_limit
    层级: 单元
  假设 一个输出 60K 字符的工具
  当 处理其结果
  那么 内容落盘到临时目录且回填路径预览

场景: 聚合超限降级
  测试:
    过滤: test_aggregate_over_limit
    层级: 单元
  假设 一轮内多个工具结果合计超 200K 字符
  当 聚合
  那么 触发降级且不越过绝对上限

场景: 取消超时中止
  测试:
    过滤: test_interrupt_timeout_aborts
    层级: 单元
  假设 一个超过超时阈值的工具调用且 `interruptBehavior` 为 `block`
  当 超时触发
  那么 调用中止且错误回填事件流

场景: 执行超时常量单源无字面量漂移
  测试:
    过滤: test_guard_exec_timeout_single_sourced
    层级: 单元
  假设 全 workspace 生产源码（非测试代码）中 `DEFAULT_EXEC_TIMEOUT` 与 `MAX_EXEC_TIMEOUT` 单源
  当 结构守卫扫描 `from_secs(120)` 与 `from_secs(600)` 超时字面量
  那么 零命中——任何字面量回归（第二个真源）守卫即红

场景: 外层预算参数键声明于工具定义
  测试:
    过滤: test_guard_outer_timeout_key_declared_not_name_matched
    层级: 单元
  假设 bash 工具定义声明了 `outer_timeout_arg` 外层预算参数键
  当 结构守卫扫描工具名字符串特判（`.name` 与 `eq(` 同行组合）
  那么 零命中且该声明值为 bash 的 timeout 毫秒参数键——外层预算键只从定义声明读取

场景: 未知工具调用被拒绝
  测试:
    过滤: test_unknown_tool_rejected
    层级: 单元
  假设 模型请求一个未注册的工具名
  当 `router` 路由
  那么 返回错误且不执行任何处理器

### Rule: tool-file-faces — 文件工具行尾/行范围/排序/边界语义（2026-09-27 评审修订）

场景: apply_patch 行级保真不抹平整文件行尾
  测试:
    过滤: test_apply_line_patch_preserves_crlf_line_endings
    层级: 单元
  假设 CRLF 文件含未触及行（含 CRLF/LF 混合行尾形态）
  当 apply_patch 只改写其中一行
  那么 未触及行的原行终止符逐字节保留（混合行尾亦不被归一）、
    patch 新增行沿用相邻行行尾

场景: read 行范围窗口
  测试:
    过滤: test_read_line_range_window
    层级: 单元
  假设 文件含多行文本
  当 以 `offset` 与 `limit` 请求行范围
  那么 返回该行窗口的原始内容（1 起始行号、有界内存流式切片）、
    全量读取路径行为不变

场景: read 超帽文本 preflight 拒绝
  测试:
    过滤: test_read_oversize_text_preflight_rejected
    层级: 单元
  假设 文本文件体积超过与图片面同族的 preflight 体积帽
  当 read 全量请求该文件
  那么 元数据层先拒（不整读进内存）且报错提示可用行范围分段读取

场景: read 字符设备显式拒绝
  测试:
    过滤: test_read_char_device_rejected
    层级: 单元
  假设 目标路径是字符设备（/dev/zero 形态）
  当 read 该路径
  那么 显式报错拒绝（不进专用读线程——线程泄漏与无界内存形态禁绝）；
    FIFO 可取消读取路径行为不变

场景: ls 输出字典序排序
  测试:
    过滤: test_ls_sorted_lexicographic
    层级: 单元
  假设 目录含多个以非字典序创建的条目
  当 ls 该目录
  那么 输出按文件名字典序排列（与 read_dir 交付序无关）

场景: 文件工具符号链接目标复检
  测试:
    过滤: test_file_tool_symlink_target_sandbox_rechecked
    层级: 单元
  假设 沙箱内符号链接指向沙箱外文件
  当 read 该符号链接（沙箱 gate 仅批准沙箱内前缀）
  那么 `canonicalize` 后的解析目标被 `SandboxGate::check_path` 复检拒绝
    （与 grep/glob 根路径边界语义一致）；
    write 对沙箱内不存在的新建目标行为不变（父目录 canonicalize 复检通过）

场景: 状态工具 Ask 放行入约
  测试:
    过滤: test_state_tools_ask_verdict_proceeds
    层级: 单元
  假设 权限策略对 edit/write/apply_patch/todo 目标判定为 Ask
  当 状态类文件工具执行
  那么 调用放行不 park（deny-only 面合约立场）；bash 同判定仍 park 到审批门

场景: 悬空 symlink 目标边界追链
  测试:
    过滤: test_write_dangling_symlink_target_boundary
    层级: 单元
  假设 沙箱内存在目标在沙箱外的悬空符号链接（目标文件不存在）
  当 write 该链接路径
  那么 追链后的真实目标被 `SandboxGate::check_path` 拒绝且界外不落盘；
    指向沙箱内的悬空链接照常写穿（追链判定目标父目录在界内，create
    跟随链接落在界内目标）

场景: 边界复检不迁移词法拼写
  测试:
    过滤: test_file_tools_keep_lexical_path_for_rules_and_hooks
    层级: 单元
  假设 沙箱内目录符号链接 `weblink -> inner`，deny 规则按词法拼写
    `edit <cwd>/weblink/f.txt` 书写，LSP edit-sync 钩子已装
  当 edit 以 `weblink/f.txt` 拼写调用（无 deny 时放行）
  那么 词法 deny 规则命中（canonical 拼写失配＝绕过，禁绝）；
    放行臂上钩子收到的路径与模型书写拼写逐字一致

场景: read 行范围窗口字节预算
  测试:
    过滤: test_read_line_window_byte_budget
    层级: 单元
  假设 磁盘流式窗口读取带字节预算（生产面=体积帽同族常量）
  当 offset 单参（读到 EOF）或单行未终止内容超预算
  那么 超预算显式报错（提示收窄 `offset`/`limit`），不整读进内存；
    预算内的窗口内容不变，预算恰好在 EOF 落地不算超支

场景: read 图片分支窗口参数拒绝
  测试:
    过滤: test_read_image_rejects_line_window_args
    层级: 单元
  假设 目标路径按扩展名路由进图片分支且请求携带 `offset`/`limit`
  当 read 该图片文件
  那么 显式 `InvalidArguments` 拒绝（窗口参数不适用于图片），静默丢弃禁绝

## 排除范围

- MCP 工具接入（合约 012）
- Lua 扩展工具（合约 015）
- 权限审批细节（合约 007）
