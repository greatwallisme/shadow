spec: task
name: "shadow-157-m4-grep-ripgrep-kernel"
inherits: project
tags: [m4, feature, tools, grep, done]
depends:
  - shadow-006-tool-system
estimate: 1d
---

## 意图

处置用户 finding（findings.md「相关工具」节）：grep 工具应内置 ripgrep 能力、
不依赖系统环境。现状核实（2026-08-24）：现 GrepTool 已是纯 Rust regex 逐行
匹配，**并不依赖系统 grep**——用户该句对 HEAD 而言证伪；真实缺口是它只能
搜索单个文件（path 必填且按整文件读入），无目录递归、无多文件遍历、无
include 过滤。本合约按 PRD §6.7.1「ripgrep 内核」定案兑现：内嵌 ripgrep
官方库组件（ignore / grep-regex / grep-searcher，纯 Rust、零系统二进制、
三平台同源）重写 GrepTool 为递归搜索引擎。

## 已定决策

- 内核依赖：workspace 新增 ignore（目录遍历，默认尊重 .gitignore/.ignore、
  跳过隐藏文件）、grep-regex + grep-searcher（ripgrep 官方匹配/检索库）；
  禁止以子进程形式调用系统 grep/rg 二进制
<!-- lint-ack: decision-coverage — 由内核接线守卫与二进制禁令守卫两场景覆盖 -->
- schema additive 扩展：pattern 必填不变；path 兼容文件与目录两种目标；
  新增可选 include（glob 数组，过滤相对路径）；required 集合保持
  pattern+path 不变，既有单文件调用的行号+内容输出形态向后兼容
<!-- lint-ack: decision-coverage — 由 include 过滤与单文件兼容两场景覆盖 -->
- 输出格式：目录模式每命中行 `相对路径:行号:行文本`；单文件模式维持现行
  `行号: 行文本`；二进制文件跳过（NUL 探测），无匹配返回空输出成功态
- 结果预算：沿用 external_output=true 的既有预算管线，截断带标记，
  不自建第二套 cap（[157 修订 2026-09-27 TL-1] 工具内全树累计止损使
  grep 输出在源头钉在 SINGLE_RESULT_LIMIT_CHARS 内——编排层 spill 面对
  命中量放大不再可达，结果 inline 承载、同族常量判定）
<!-- lint-ack: observable-decision-coverage — 由结果预算走既有管线场景覆盖 -->
<!-- lint-ack: decision-coverage — 同上场景覆盖 -->
- 取消语义：递归循环逐批检查 ToolContext.cancel，取消即中止遍历返回；
  InterruptBehavior::Cancel 保持
<!-- lint-ack: decision-coverage — 由取消旗中止遍历场景覆盖 -->
- gitignore 语义：walker 默认规则即产品语义（尊重版本库忽略文件、跳过
  hidden），v1 不暴露 no-ignore 开关
- include 匹配语义：globset 语法（ignore 同族 crate），匹配相对搜索根的
  路径，多值为 OR 关系；符号链接不跟随（walker 默认）；大小写敏感性随
  pattern 正则原样（无隐式 smart-case）
- 目录模式输出路径基准：命中行的相对路径以 path 参数所指根为基准
  （非进程 cwd），path 为绝对路径时同样成立
- 输出上限数值不自建：复用 052 输出预算家族既有常量与 spill 管线，
  本合约零新阈值；工具内以同一常量做**累积止损**（命中收集到
  SINGLE_RESULT_LIMIT_CHARS 即停，尾注 TRUNCATION_NOTE 标记），防
  大树宽 pattern 下工具返回前内存无界增长（OOM 前科），截断语义仍属
  既有预算家族而非第二套管线
<!-- lint-ack: decision-coverage — 由收集预算止损场景覆盖 -->
- 单文件错误不中止整树（评审修订，对齐 ripgrep 语义）：递归中任一文件
  读取失败（EACCES/EIO 等）或含无效 UTF-8 时跳过该文件继续搜索，输出
  尾注 `[grep skipped: 路径 (原因), …]` 聚合呈现；walker 在根打开后的
  transient 错误（条目消失竞态）同样降级为跳过；根本身打不开（首个
  entry 前出错）仍为硬错误
<!-- lint-ack: decision-coverage — 由不可读文件跳过不致命场景覆盖 -->
- 单文件模式无效 UTF-8 维持旧实现整文件报错语义（read_to_string 的
  InvalidData 等价错误），目录模式跳过+尾注——不再 lossy 替换字符静默
  进模型上下文
<!-- lint-ack: decision-coverage — 由无效 UTF-8 双模式场景覆盖 -->
- 根路径 canonicalize 后再走沙箱复检（评审修订）：ignore walker 对
  depth-0 根条目豁免不跟随规则，符号链接根会递归下降目标树；先
  canonicalize 使搜索始终在真实路径上执行，解析结果重过
  SandboxGate::check_path，词法边界检查被符号链接绕过的口子闭合
<!-- lint-ack: decision-coverage — 由符号链接根解析与沙箱复检场景覆盖 -->
- CRLF 锚点兼容（评审修订）：旧实现匹配 str::lines 输出（行尾 \r 已
  剥离），needle$ 在 CRLF 文件命中；内核通过 pattern 层锚点适配（作为
  锚的 $ 改写为 \r?$，字符类内 [a$] 与转义 \$ 的字面量不动）复刻该
  语义，LF 文件行为不变
<!-- lint-ack: decision-coverage — 由 CRLF 锚点 parity 场景与锚点改写表场景覆盖 -->
- include 形状严格校验（评审修订）：include 非 null/缺省/字符串数组
  形态（标量、数字元素、布尔元素等）一律 InvalidArguments 明确报错，
  禁止静默丢弃退化为整树搜索
<!-- lint-ack: decision-coverage — 由 include 形状错误明确报错场景覆盖 -->
- pattern 含换行符预先拒绝（评审修订）：含 \n 的 pattern 提前以可读的
  InvalidArguments 报错（内核底层 NotAllowed 语义上浮），不再出现
  内部错误文案或旧实现永不匹配的静默行为
<!-- lint-ack: decision-coverage — 由换行 pattern 可读拒绝场景覆盖 -->
- 取消检查下沉到 sink 逐 match（评审修订）：单个巨型文件搜索期间取消
  旗翻转也能即时中止，不再只在文件间检查
- glob 对齐（2026-09-21 修订注）：GlobTool 遍历语义对齐本合约 walker 默认
  语义（gitignore/hidden 剪枝 + 不跟随符号链接，`globset` 匹配）——决策与
  场景详见 shadow-218，本合约 grep 面零改动
- [157 修订 2026-09-27 TL-1] 累积止损预算域精确化为**全树累计**：预算是
  跨文件共享的同一份剩余额度（`SINGLE_RESULT_LIMIT_CHARS` 一次给整棵树，
  不是每文件各发一份），任一文件使累计命中字符到达额度即整树停止收集并
  尾注 `TRUNCATION_NOTE`——原实现每文件新建满额 sink，「20 个各自合规的
  文件把工具返回放大到近 3 倍限额」的形态禁绝；单文件模式语义不变（同一
  份额度）
- [157 修订 2026-09-27 TL-4] CRLF 锚点兼容补 `\\$` 形态：锚点改写的转义态
  按**成对反斜杠**维护（奇偶而非单调布尔），`\\$`（字面反斜杠 + 行尾锚，
  「行尾是反斜杠」的自然写法）中 `$` 处于未转义态、照常改写为 `\r?$`——
  修订前第二个 `\` 使转义态滞留，`$` 被当字面量、CRLF 文件漏匹配（LF 面
  恒正确，属 CRLF parity 缺口）；`\\$` 形态入锚点改写表
- [157 修订 2026-09-27 TL-7] 单文件跳过尾注携带成因摘要：per-file 搜索错误
  的跳过条目与 walker 臂 `(walk) {err}` 对称携带错误摘要（有界，聚合面
  cap/4 截断兜底）——EACCES/EIO/ELOOP 可从尾注区分，`let _ = err;` 丢弃
  成因的形态退役
- [157 修订 2026-09-27 F-7] 跳过尾注截断字符边界安全：聚合尾注超 cap/4
  的截断按字符边界回退（`note.truncate` 在多字节字符中间是 panic 位点）
  ——TL-7 把 `{err}` 原文注入 skip 条目后，本地化错误文与非 ASCII 路径
  使该潜在 panic 从「纯路径」触面扩为「路径+错误文」触面

## 边界

### 允许修改
- crates/shadow-core/src/tooling/mod.rs
- crates/shadow-core/Cargo.toml
- Cargo.toml

### 禁止做
- 不以任何形态 spawn 系统 grep / rg 二进制（含 sh -c 包裹与绝对路径直呼）
- 不破坏单文件模式的既有输出形态与 required 参数集
- 不引入 SQLite/嵌入式存储缓存搜索结果（红线）
- 不暴露 no-ignore / 隐藏文件开关（v1 冻结 walker 默认语义）
- 不改工具注册顺序（grep 位次原地重写）

## 排除范围

- 结构化 JSON 输出模式与逐结果上下文行（before/after context）
- 多模式 OR / 正则旗标面（大小写开关等）扩展参数
- 替换类能力（sed 语义不进 grep 工具）

## 完成条件

### Rule: recursive-kernel — 递归搜索内核行为

场景: 目录递归多文件命中（critical）
  标签: critical
  测试:
    过滤: test_grep_recursive_multifile_matches
    层级: 单元
  假设 临时目录树两文件各含一行目标样式文本
  当 path 指向该目录执行 pattern 检索
  那么 输出逐行含 相对路径:行号:行文本 且全部命中无一遗漏

场景: include glob 过滤
  测试:
    过滤: test_grep_include_glob_filters_files
    层级: 单元
  假设 目录树同时含 rs 与 md 文件且两者均有命中行
  当 include 仅给 rs 样式
  那么 输出仅含 rs 文件命中且 md 文件不入结果

场景: gitignore 与隐藏文件跳过
  测试:
    过滤: test_grep_respects_gitignore_and_hidden
    层级: 单元
  假设 目录树含被 .gitignore 忽略的子目录与点前缀隐藏目录且二者均含命中
  当 递归检索
  那么 两处命中均不出现在结果中（walker 默认语义即产品语义）

场景: 二进制文件跳过
  测试:
    过滤: test_grep_skips_binary_files
    层级: 单元
  当 目标树含内嵌 NUL 字节的文件且其字节流恰含样式串
  那么 该文件不入结果、输出无乱码行、检索正常收场

场景: 单文件路径向后兼容
  测试:
    过滤: test_grep_single_file_legacy_shape_unchanged
    层级: 单元
  当 path 指向单个文件执行检索
  那么 输出行保持 行号: 行文本 形态与既有实现逐字节一致

场景: 无匹配空输出成功态
  测试:
    过滤: test_grep_no_match_empty_success
    层级: 单元
  当 全树检索无任何命中
  那么 返回成功且输出为空字符串（非错误非 panic）

场景: 取消旗中止遍历
  测试:
    过滤: test_grep_cancel_flag_aborts_walk
    层级: 单元
  当 以已翻转的取消旗构造上下文执行递归检索
  那么 工具在进入遍历后立即中止并返回取消错误，不做全量扫描

场景: 不可读文件跳过不致命
  测试:
    过滤: test_grep_unreadable_file_skipped_not_fatal
    层级: 单元
  假设 树内含一个读取必然失败的 regular 文件（/proc/self/mem 经 include 白名单钉入）
  当 递归检索
  那么 搜索以成功态收场、其余可读文件命中保留、尾注 [grep skipped: …] 点名跳过项
  并且 跳过条目携带错误成因摘要（2026-09-27 TL-7 修订：非仅 unreadable 标签，
    与 walker 臂 `(walk) {err}` 对称）

场景: 收集预算止损带标记
  测试:
    过滤: test_grep_collection_budget_stops_with_note
    层级: 单元
  假设 单文件含远超预算字符数的命中行
  当 检索
  那么 命中收集在预算处停止、输出尾注 TRUNCATION_NOTE、总输出字符数有界

场景: 多文件全树预算止损（2026-09-27 TL-1 修订新增）
  测试:
    过滤: test_grep_tree_wide_budget_stops_across_files
    层级: 单元
  假设 目录树多个文件各含中等命中面（单文件均远不触预算）
  当 目录模式检索使跨文件累计命中字符到达预算额度
  那么 收集在额度处整树停止、输出尾注 TRUNCATION_NOTE、总输出字符数有界
  并且 任一单文件的命中量都不足独立触发止损（证明止损来自全树累计而非单文件耗尽）

场景: 跳过尾注截断字符边界安全（2026-09-27 F-7 修订新增）
  测试:
    过滤: test_skip_note_truncates_on_char_boundary
    层级: 单元
  假设 聚合尾注含多字节字符且体量超 cap/4 截断点
  当 尾注收编进结果预算截断
  那么 截断落在字符边界（不 panic、不切半字符），帽内尾注原样保留

场景: 符号链接根解析与沙箱复检
  测试:
    过滤: test_grep_symlink_root_resolved_and_sandbox_rechecked
    层级: 单元
  假设 沙箱内符号链接指向沙箱外目录且外目录含命中文件
  当 以该符号链接为 path 检索（沙箱 gate 仅批准沙箱内前缀）
  那么 canonicalize 后的解析目标被 check_path 复检拒绝（边界错误）；
  无沙箱时合法符号链接根检索行为不受影响（解析后正常报命中）

场景: CRLF 锚点 parity
  测试:
    过滤: test_grep_crlf_dollar_anchor_parity
    层级: 单元
  假设 树内同时含 CRLF 与 LF 文件且首行均为样式串
  当 以 needle$ 与 ^needle 分别检索
  那么 两种行尾的 $ 锚命中一致（旧 str::lines 语义）；字符类内 [a$] 与
  转义 \$ 的字面量 $ 不被改写

场景: 锚点改写表
  测试:
    过滤: test_grep_anchor_adaptation_table
    层级: 单元
  当 对锚点改写纯函数施加表驱动断言（行尾锚/类内字面量/转义/多锚/类内转义右括号/
    成对反斜杠后行尾锚 `\\$`——2026-09-27 TL-4 修订新增形态）
  那么 每一输入形态的改写输出与表逐项一致
<!-- lint-ack: bdd-implementation-detail-step — 纯函数表驱动断言，断言对象即改写算法本身，无 UI 层可折射 -->

场景: include 形状错误明确报错
  测试:
    过滤: test_grep_include_malformed_is_invalid_arguments
    层级: 单元
  当 include 分别传字符串标量/数字/含非字符串元素数组/布尔元素数组
  那么 一律 InvalidArguments 报错（非静默退化）；null 与合法数组仍通过

场景: 换行 pattern 可读拒绝
  测试:
    过滤: test_grep_newline_pattern_rejected_readable
    层级: 单元
  当 pattern 含 \n
  那么 InvalidArguments 报错且文案点名 newline 限制

场景: 无效 UTF-8 双模式
  测试:
    过滤: test_grep_invalid_utf8_single_file_errors_dir_mode_skips
    层级: 单元
  假设 树内含无效 UTF-8 文件与正常文件
  当 单文件模式检索该无效文件 / 目录模式检索整树
  那么 单文件报含 UTF-8 的错误（旧语义）；目录模式正常文件命中保留、
  无效文件进跳过尾注、输出无 U+FFFD 替换字符

### Rule: kernel-guard — 内核依赖与系统二进制禁令

场景: ripgrep 库内核接线守卫（critical）
  标签: critical
  测试:
    过滤: test_grep_uses_ripgrep_library_kernel_structural
    层级: 守卫
  假设 crates/shadow-core/src/tooling/mod.rs 生产段源码
  当 扫描 GrepTool 执行路径
  那么 存在对 ignore 遍历与 grep-searcher/grep-regex 匹配内核的使用
  （纯 regex 整文件读入的旧实现形态不存在于递归路径）

场景: 系统二进制禁令结构守卫
  测试:
    过滤: test_no_system_grep_spawn_structural
    层级: 守卫
  假设 crates/shadow-core/src/tooling/mod.rs 生产段源码
  当 扫描进程 spawn 形态
  那么 不存在对系统 grep 或 rg 二进制的任何调用形态（sh -c 包裹同罪）

场景: 结果预算走既有管线
  测试:
    过滤: test_grep_output_budget_via_existing_pipeline
    层级: 单元
  当 构造超预算的海量命中树并经编排层检索
  那么 全树累计止损在源头把输出钉在 SINGLE_RESULT_LIMIT_CHARS 预算内并带
    TRUNCATION_NOTE 标记，结果经编排层既有管线 inline 承载、零 spill 文件
    （工具止损帽与编排层单结果限同族同值，不自建第二套 cap）
