spec: task
name: "shadow-016-lua-stdlib"
inherits: project
tags: [m2, lua, stdlib, done]
depends: [shadow-015-lua-runtime]
estimate: 5d
satisfies: [REQ-SHADOW-012]
---
## 意图

实现跨平台标准库（stdlib）14 模块：同一 Lua 脚本三平台行为一致，零平台特定依赖。
脚本 ↔ 界面经 `shadow.terminal` 桥接，为唯一通道。

## 已定决策

- 模块清单：`shadow.fs` / `shadow.path` / `shadow.process` / `shadow.http` / `shadow.json` / `shadow.regex` / `shadow.glob` / `shadow.time` / `shadow.env` / `shadow.terminal` / `shadow.hashing` / `shadow.strings` / `shadow.compression` / `shadow.os`
  （2026-10-01 227 评审清偿：`shadow.http` 可选 headers 缺省形态按空 headers 执行——
  None 与非 table 分流，081「lua 面只增不改」；错误消息 URL 前缀恰好一次——单源已带
  `{url}: ` 前缀时 lua 面不再叠加）
- 跨平台一致：同一脚本在 linux / macOS / windows 行为一致
- 平台抽象：`shadow.process` 统一 cmd-vs-sh 抽象；`shadow.path` 处理路径分隔符
- 安全边界：`shadow.*` 唯一白名单入口
  （2026-10-01 227 修订：Lua 自身库装载根同步白名单化，14 模块集不增删；
  `os.date`/`os.clock`/`os.getenv` 随装载根退役为已知限界，shadow.time/os/env 替代面既有）
- 三平台 CI 跑同一测试集
  （[2026-10-05 批3修订 L-1/LU-4] 数据流动形态的阻塞型原生面 fs/glob/compression
  同受沙箱超时钳位——指令 hook 在原生调用内不触发，wall-clock 检查由调用面自带
  （Deadline 单源，逐 chunk/逐条目检查）；`fs.read_file` 与 `gzip_decompress`
  输出加 64MiB 宿主侧字节帽，超限显式报错；结构守卫钉 `read_to_string` 在
  stdlib 零出现、fs.rs 三函数各自 Deadline::new、glob/gzip 循环内 check。
  已知限界（与 core 工具面 053 同判）：`open()` 自身阻塞（根内无写者 FIFO）与
  首个 `read()` 阻塞（写者在线但静默）不可中断——wall-clock 检查点进不去，该
  形态挂起 VM 至工具超时，为记录在案的平台限制非本批修复面）

- 脚本自带超时的零沙箱语义（2026-10-05 批3c修订，第三方复审 lua L-3）：`sandbox_timeout` 为零（Deadline 语义=不限时）时，脚本显式传入的有限正超时按其原值生效，不落入钳制算术
- 零沙箱下钳制反转退役（同上修订）：原实现在零沙箱超水下把脚本超时钳成 ~1ns 使脚本立即超时（语义反转）；沙箱超水非零时维持 `(0, sandbox_timeout]` 钳制不变

## 边界

### 允许修改
- crates/shadow-lua/stdlib/**

### 禁止做
- 不暴露 `shadow.*` 之外的系统通道
- 不引入平台特定依赖进入 stdlib 公共面
- 不把 `shadow.terminal` 之外通道接入 TUI

## 完成条件

### Rule: module-surface — 模块面

场景: 14 模块全部可用（critical）
  标签: critical
  测试:
    过滤: test_all_stdlib_modules_available
    层级: 集成
  假设 装载沙箱
  当 逐一加载 `shadow.*` 下 `shadow.fs` 至 `shadow.os` 共 14 个模块
  那么 全部加载成功且可调用

场景: shadow.fs 读写
  测试:
    过滤: test_shadow_fs_read_write
    层级: 集成
  假设 一个临时目录
  当 经 `shadow.fs` 写文件再读回
  那么 内容一致且清理临时目录

场景: shadow.http 无头调用形态（评审清偿）
  测试:
    过滤: test_http_headers_absent_accepted
    层级: 单元
  当 以省略可选 headers 参数的形态调用 `shadow.http` 的 `get` / `post` / `request`
  那么 按空 headers 执行而非具名拒绝（缺省与非 table 输入分流）

### Rule: cross-platform — 跨平台

场景: 同一脚本三平台一致
  测试:
    过滤: test_same_script_three_platforms
    层级: 集成
  假设 一个调用 `shadow.fs` 与 `shadow.path` 的脚本
  当 在 linux / macOS / windows 三平台执行同一测试集
  那么 结果一致

场景: 平台特定依赖缺席
  测试:
    过滤: test_no_platform_specific_dep
    层级: 单元
  假设 stdlib 公共 API
  当 检索平台特定命令或路径假设
  那么 不存在硬编码平台分支

### Rule: process-timeout — 进程与超时

场景: shadow.process 超时中止
  测试:
    过滤: test_shadow_process_timeout
    层级: 集成
  假设 一个超时的子进程调用
  当 经 `shadow.process` 执行
  那么 超时后中止且返回明确错误

场景: 零沙箱超水下脚本自带超时按原值生效
  测试:
    过滤: test_process_script_timeout_without_sandbox_deadline
    层级: 集成
  假设 沙箱以 sandbox_timeout=0（Deadline 不限时）构建
  当 脚本以有限正超时运行一个超时子进程
  那么 按脚本超时中止且不落入 sandbox_timeout 钳制算术（非 ~1ns 即时超时也非不限时挂死）

## 排除范围

- Lua 沙箱运行时本身（合约 015）
- skills / agents 解析（合约 017 / 018）
