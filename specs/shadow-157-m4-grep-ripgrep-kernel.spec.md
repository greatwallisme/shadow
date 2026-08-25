spec: task
name: "shadow-157-m4-grep-ripgrep-kernel"
inherits: project
tags: [m4, feature, tools, grep]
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
- 结果预算：沿用 external_output=true 的既有预算/spill 管线，截断带标记，
  不自建第二套 cap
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
  本合约零新阈值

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
  当 构造超预算的海量命中树并检索
  那么 输出经既有预算管线截断并带 truncated 标记（不自建第二套 cap）
