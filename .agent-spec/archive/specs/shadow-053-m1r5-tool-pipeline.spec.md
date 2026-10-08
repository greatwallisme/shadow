spec: task
name: "shadow-053-m1r5-tool-pipeline"
inherits: project
tags: [m1, review-fix, tooling, security, done]
depends: [shadow-006-tool-system, shadow-043-m1r4-tool-pipeline]
estimate: 2d
---
## 意图

处置 M1 第五轮评审发现的工具管道残余缺陷（9 项，全部 CONFIRMED）。核心问题：EditTool 接受空
`old_string`（`contains("")` 恒真 + `replace("", new)` 每字符边界插入，静默毁文件）且非唯一 `old_string`
用 `str::replace` 全量替换（一次意图改全部匹配）；write/edit/apply_patch/TaskUpdate 四个状态变更工具从不
consult `ctx.permission`（仅 BashTool 走 gate.evaluate），权限管道只 gate bash；阻塞读超时（FIFO 无写端）
留下 spawn_blocking 线程永久阻塞，tokio 阻塞池 512 次后耗尽拖垮所有文件工具；`local_shell` 用
`wait_with_output` 无捕获期字节上限，`dd if=/dev/zero` 在 spill 预算生效前先 OOM；`spilled_bytes` 剥
`file://` 前缀后不解码 `%20/#/%`，编码路径下 spill 永不计入 200K 聚合预算；聚合预算内联按 chars、spill
按 bytes，多字节内容计量不一致；spill 文件名仅按 call_id（消毒后）导致重复/空 call_id 并发写同一文件。
修复后空/非唯一 old_string 被拒、状态变更工具全过权限、阻塞读可抢占、捕获输出有界、spill 计量与命名正确。

## 已定决策

- EditTool 拒绝空 `old_string`（返回工具错误，不做任何替换）；非唯一 `old_string` 返回歧义错误并列出匹配数，
  不执行全量替换
- write/edit/apply_patch/TaskUpdate 统一在变更前经 `ctx.permission`（`gate.evaluate` 或等价权限管线）与
  `ctx.sandbox.check_path` 校验；权限 Ask/Deny 不再只覆盖 bash
- 阻塞文件读改用可取消路径：`spawn_blocking` 的底层 read 超时后需可中断（如非阻塞读 + 轮询，或
  丢弃时用独立的读线程 + 结果通道），FIFO 无写端时超时释放线程，阻塞池不泄漏
- `local_shell` 捕获输出加字节上限（如 4 MiB）且达到上限即终止进程；超出部分截断并在结果中标注
- `spilled_bytes` 对 `file://` 路径做 percent-decode（`%20`/`%23`/`%25`/`%3F`）后再 `metadata`，编码路径计入
- 聚合预算统一按字符数计量（内联与 spill 同单位），多字节内容计量一致
- spill 文件名在 call_id 消毒基础上加去重（空 id 用占位、同批同 id 追加序号），杜绝同文件并发写
- [053 修订 2026-09-27 F-6] regular 文件读的 blocking-pool 面定案备案：
  全量与行范围窗口的 regular 文件读取在共享 blocking pool 上执行（快，
  不占 worker）；FIFO/特殊文件保留专用线程可取消面（`blocking-read-
  cancellable` 场景不变）。阻塞 `read(2)` 在支持的三平台均不可取消——
  专用线程面只是隔离泄漏并不消除泄漏，故挂死网络文件系统读钉死池线程
  为已知残余（工具超时丢弃 future 后池线程滞留），由 OS/挂载层兜底。
  同批校正：代码注释把可取消读/edit 校验面误引为 contract 052 的历史
  引用改为本合约（052=permission-security，006 TL-9 落点说明同证）
  <!-- lint-ack: decision-coverage — 定案备案条目无新行为面：blocking-pool 执行面由既有「FIFO 可取消读」「read 超帽」等 blocking-read-cancellable 规则场景承载，引用校正为纯文档收敛，无独立场景可绑 -->

## 边界

### 允许修改
- crates/shadow-core/src/tooling/mod.rs
- crates/shadow-core/src/tools/mod.rs
- crates/shadow-core/src/tools/orchestrator.rs

### 禁止做
- 不引入无界输出捕获（不出现不封顶的 `read_to_end`/`wait_with_output` 直接接 LLM 结果）
- 不改变单结果 50K / 聚合 200K 预算阈值本身（合约 006/043 定义）
- 不把权限判定逻辑写入 UI 层

## 完成条件

### Rule: edit-input-validation — Edit 输入校验

场景: 空 old_string 被拒绝（critical）
  标签: critical
  测试:
    过滤: test_edit_rejects_empty_old_string
    层级: 单元
  假设 文件内容为 "abc"
  当 调用 edit { old_string: "", new_string: "X" }
  那么 返回错误且文件内容保持 "abc"

场景: 非唯一 old_string 返回歧义错误
  测试:
    过滤: test_edit_rejects_ambiguous_old_string
    层级: 单元
  假设 文件内容为 "foo bar foo"
  当 调用 edit { old_string: "foo", new_string: "baz" }
  那么 返回歧义错误且文件内容保持 "foo bar foo"

### Rule: state-tools-gated — 状态变更工具过权限

场景: 全部状态变更工具在 Deny 下被拦截（critical）
  标签: critical
  测试:
    过滤: test_all_state_tools_honor_deny
    层级: 集成
  假设 权限模型配置为对目标路径 Deny，且目标为各工具对应的合法参数
  当 分别调用 `write`、`edit`、`apply_patch`、`TaskUpdate`（状态变更工具集）
  那么 每个均返回权限拒绝结果且无文件/状态变更

场景: 权限 Allow 时 write 正常执行
  测试:
    过滤: test_write_honors_permission_allow
    层级: 集成
  假设 权限模型配置为 Allow
  当 调用 write { path, content }
  那么 文件内容写入成功

### Rule: blocking-read-cancellable — 阻塞读超时释放线程

场景: FIFO 无写端读超时不泄漏线程（critical）
  标签: critical
  测试:
    过滤: test_fifo_read_timeout_releases_thread
    层级: 集成
  假设 目标为无写端的 FIFO 且工具超时为短值
  当 调用 read 触发超时
  那么 返回 `tool timed out` 且阻塞池线程可复用（后续工具调用仍可调度）

### Rule: shell-output-bounded — 命令输出捕获有界

场景: 无限输出在 OOM 前被截断（critical）
  标签: critical
  测试:
    过滤: test_shell_infinite_output_truncated
    层级: 集成
  当 经 `local_shell` 调用 bash 执行 `cat /dev/zero` 且工具超时为 1s
  那么 返回截断结果（字节上限内）而非进程 OOM，且子进程被终止

### Rule: spill-size-correct — spill 计量正确

场景: 编码路径 spill 计入聚合预算（critical）
  标签: critical
  测试:
    过滤: test_spill_encoded_path_counted_in_aggregate
    层级: 集成
  假设 spill 目录路径含空格（生成 `%20` 编码的 file:// URL）
  当 单个结果超限 spill 且应用聚合预算
  那么 spill 文件字节数计入聚合累计

场景: 聚合预算内联 spill 同单位计量
  测试:
    过滤: test_aggregate_budget_unit_consistent
    层级: 单元
  假设 内联结果与 spill 结果内容等长
  当 应用聚合预算
  那么 两者按同一单位计量（不出现 chars/bytes 混用）

### Rule: spill-name-collision-safe — spill 命名去重

场景: 空 call_id 与重复 call_id 不互写同一文件（critical）
  标签: critical
  测试:
    过滤: test_spill_name_unique_for_duplicate_call_ids
    层级: 单元
  假设 同批两个结果的 call_id 均为空或相同
  当 两者都超限触发 spill
  那么 生成两个不同文件且各结果引用各自文件

### Rule: test-spill-dir-clean — 测试 spill 目录清理

场景: spill 测试不残留临时文件（critical）
  标签: critical
  测试:
    过滤: test_orchestrator_temp_ctx_cleans_spill_dir
    层级: 单元
  当 运行 spill/aggregate 相关测试后检查临时目录
  那么 `shadow-orch-tests-<pid>` 目录被清理（无残留 .result.txt）

## 排除范围

- 沙箱 bwrap/Container 逃逸审计（合约 032 覆盖）
- 工具 schema 字节稳定性（合约 039/051 覆盖）
- 结果预算阈值调整（合约 006 定义 50K/200K 不变）