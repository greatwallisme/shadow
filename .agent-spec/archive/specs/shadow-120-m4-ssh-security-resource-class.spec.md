spec: task
name: "shadow-120-m4-ssh-security-resource-class"
inherits: project
tags: [m4, review-fix, ssh, security, class-level, resource, done]
depends: [shadow-030-ssh-remote]
estimate: 1d
---

## 意图

处置 M4 四轮评审 SSH 面四条 findings，以**安全与资源面类级约束**收口：
(a) `check_server_key` 恒 `Ok(true)`——无条件接受任意服务器主机密钥，无 known_hosts 校验，连接可被 MITM 完全控制（机密性全量泄露且结果可被篡改）；(b) `exec`/`read_file` 对远端输出无任何大小上限地全量缓冲进内存（最长 2 分钟超时内 `yes`/`cat /dev/zero` 可 OOM），`write_file` 的 round-trip 校验再整份读回翻倍；(c) 通道关闭而无 `ExitStatus` 帧时 `exit_code` 保持默认 0——连接中断的远程命令被报告为成功；(d) `shell_quote` 空串走安全字符快速路径不引号化——空路径 `cat -- ` 从 stdin 读入挂起至超时。

事实链：`check_server_key`（ssh/lib.rs:77-82）恒 `Ok(true)`；`exec` 循环（250-266）`output.extend_from_slice` 无 cap，
`Some(ChannelMsg::Eof | ChannelMsg::Close) | None => break` 时 `exit_code` 未更新保持 0；`shell_quote`（386-394）
`s.chars().all(...)` 对空串为真返回未引号化空串。
<!-- lint-ack: output-mode-coverage — stdout 触发来自意图中「远端输出」行文；输出处理行为已由 exec cap/ExitStatus 场景族（test_ssh_exec_output_capped 等）钉定，本合约无自身 stdout 承诺 -->

R5 复评（同日）实证首批修复的三个新缺陷，并入本合约收口：
(a) **Eof 即 break 全灭级**——OpenSSH sshd 实际帧时序为 `data → eof → exit-status → close`（exit-status 在 EOF 之后到达，
进程收割晚于 stdout 关闭）；exec 与 write_file 排空循环在 `ChannelMsg::Eof` 分支 break，真实主机的正常命令全部误报
`channel closed without an exit status` / `failed with status None`。russh 官方 client_exec_simple 示例只在
`wait()` 返回 `None`（通道关闭）时退出并注释 "cannot leave the loop immediately"。mock server 恰好在 eof 前发
exit-status（测试形状≠生产形状），必须以**真实 sshd 时序**（eof→exit-status→close）构造夹具；
(b) **截断标记路径 CJK panic**——`String::truncate(cap - marker.len())` 在多字节字符边界断言失败（探针实证 exit 101），
输出 >cap 且切点落在 CJK 字符中间即 panic；
(c) **Windows known_hosts 静默禁用**——`default_known_hosts_path` 只读 `HOME`，Windows 无 HOME 恒 `None` →
host key 校验静默消失（三平台同源硬约束被破坏）。

**资源面推演（强制前置②）**：输出收集的预算点必须存在于**收集期前**——tool-result 预算只在完整收集后生效，
收集期本身无界即缺陷；cap 的语义 = 超限截断 + 显式截断标记（不是丢弃也不是无限）。

**帧时序推演（强制前置③，R5 新增）**：客户端收流循环的终止条件只能是「通道关闭」（`wait()` 返回 `None` 或
`ChannelMsg::Close`），**EOF 不是终止信号**——RFC 4254 §5.3 允许 server 在 EOF 后继续发 exit-status；
截断标记必须在 UTF-8 字符边界内截断（`floor_char_boundary` 语义或逐字节收集期即保边界）。

## 已定决策

- **host key 校验（known_hosts）**：新增 known_hosts 校验——`~/.ssh/known_hosts` 存在时严格校验
  （主机名匹配（含 hashed host 或明文）且密钥指纹一致 → 接受；不匹配 → `SshError::Auth` 拒绝连接）；
  known_hosts 缺失时接受但**每次连接产生可见 warning 消息**——告警以消息字符串经
  `SshConnectOptions { warnings }` 返回（成功与失败路径都排空），由调用方以流自有 seq/turn_id 经
  `ssh_warning_event`（kind="ssh_host_key"）构造成事件——**本 crate 不伪造事件坐标**（seq:0 违反
  Event 1-based 契约，R5 finding）；v1 无交互确认，缺失降级为显式可见而非静默（安全面最小完备，
  不扩大范围到 host key 缓存写入）。known_hosts 解析策略 = `KnownHostsPolicy`（Default=跨平台
  `HOME`→`USERPROFILE` 回退解析 / Path=显式注入（测试面）/ Disabled=禁用校验仍告警）。
  home 目录解析跨平台：优先 `HOME`，回退 `USERPROFILE`（Windows），两者皆无才降级 warning 路径——
  不允许平台差异静默关闭校验（R5 finding）。
  [2026-09-28 评审修订] 基座解析补空值过滤：空 `HOME` 曾解析出 CWD 相对
  `.ssh/known_hosts`（仓库可种植该文件冒答 host-key 校验）——回退链语义
  不变（`HOME`→`USERPROFILE`，两者皆非空才降级 warning 路径）；该面是
  `shadow_protocol::platform` 家目录单源的记档例外（`~/.ssh` 基座非
  `.shadow` 域，回退链为本合约钉定决策，单源扫描守卫白名单显式点名）
- **输出收集字节 cap**：`exec`/`read_file` 输出收集设字节上限 `SSH_OUTPUT_CAP_BYTES = 64 * 1024`（对齐工具
  单结果上限量级）——超限截断并追加 `[truncated]` 标记进输出；截断点必须在 UTF-8 字符边界上回退
  （切点落在多字节字符中间时回退到字符起点再拼标记，杜绝 `String::truncate` 边界 panic，R5 finding）；
  返回输出（标记含）≤ cap。`write_file` round-trip 校验仅在内容 ≤ cap 时整份读回（超 cap 的写入跳过读回
  校验，以退出码为准）。
- **通道关闭无 ExitStatus = 错误；EOF 不终止收流**：exec 与 write_file 排空循环只在 `Close`/`wait()=None`
  （通道真正关闭）时退出；`Eof` 帧后继续等待 `ExitStatus`（RFC 4254 时序：exit-status 合法到达于 EOF 之后）。
  通道关闭且从未收到 `ExitStatus` 时返回 `SshError::Exec`（连接中断不是 exit 0 成功）——mock 夹具必须按
  真实 sshd 时序 `data → eof → exit-status → close` 构造（eof 前发 exit-status 的夹具形状即测试形状≠生产形状）。
- **空路径拒绝**：`read_file`/`write_file` 对空路径直接返回 `SshError::Exec`（不构造 `cat -- `）；
  `shell_quote` 对空串返回 `''`（引号化）作为防御。
- exec 期限随工具超时注入（2026-10-05 批3c修订，第三方复审 SS-N4）：exec/read/write 内层期限 =
  trait 面携参的 per-call `deadline`（exec_bounded/read_file_bounded/write_file_bounded），工具装配点
  注入 `ctx.timeout`——大于 2min 的合法工具超时不再被内层静默截断
- exec 期限缺省保持常量（同上修订）：未注入时内层期限保持 EXEC_TIMEOUT 2min 既有值（缺省行为不变）
- 截断标志结构化（2026-10-05 批3c修订，第三方复审 SS-N5）：exec 结果携 `truncated` 标志（返回面结构化）
- 截断判别不走文本（同上修订）：不再只靠输出内 `[truncated]` 文本判别（文件内容可伪造标记文本）；
  标记文本保留显示面，判别走标志
- **零回归纪律**：030 既有场景原样通过——`test_ssh_connect_auth_failure`、`test_ssh_exec_roundtrip`、
  `test_ssh_write_file_roundtrip`（正常路径行为不变，仅边界新增）。

## 边界

### 允许修改
- crates/shadow-ssh/src/lib.rs（known_hosts 校验 / 输出 cap / exit-status 错误 / 空路径 + 测试）
- crates/shadow-ssh/tests/ssh.rs（边界测试）
- crates/shadow-ssh/Cargo.toml（如需 known_hosts 解析依赖，仅纯解析库）

### 禁止做
- 不允许无 cap 收集远端输出（半完成形态：cap 在完整收集之后）
- 不允许收流循环在 `Eof` 帧退出（半完成形态：EOF≠通道关闭，exit-status 合法到达于 EOF 之后——mock 夹具
  在 eof 前发 exit-status 即钉错了生产时序）
- 不允许截断标记路径在多字节字符边界 panic（半完成形态：只按字节算术不回退字符边界）
- 不允许连接中断报告 exit 0 成功（假成功即半完成形态）
- 不允许静默接受任意 host key（known_hosts 缺失时必须至少发出可见告警事件）
- 不允许 home 目录解析只认 `HOME` 而在 Windows 静默禁用校验（平台差异不得改变安全行为）
- 不允许空路径挂起至超时（空路径必须立即报错）
- 不允许改动 030 的认证/凭据边界（密码永不落盘/入日志）

## 完成条件

场景: known_hosts 不匹配拒绝连接（critical）
  测试:
    过滤: test_ssh_known_hosts_mismatch_rejects
    层级: 集成
  假设 临时 known_hosts 含与测试服务器不同的密钥指纹
  当 connect_with_key 连接测试服务器
  那么 返回 SshError::Auth（连接被拒绝）

场景: known_hosts 缺失时告警事件可见
  测试:
    过滤: test_ssh_host_key_warning_without_known_hosts
    层级: 集成
  假设 无 known_hosts 文件
  当 连接成功建立
  那么 warnings 消息含「unverified host key」且经 ssh_warning_event 构造出 kind="ssh_host_key" 事件
  并且 失败路径同样排空（test_ssh_warnings_drained_on_connect_failure：连接失败不吞告警）

场景: 远端输出超 cap 截断
  测试:
    过滤: test_ssh_exec_output_capped
    层级: 集成
  假设 远端命令产出超过 64 KiB 输出
  当 exec 运行该命令
  那么 返回输出 ≤ cap 字节
  并且 输出含截断标记

场景: 通道关闭无 ExitStatus 报错
  测试:
    过滤: test_ssh_exec_close_without_status_errors
    层级: 集成
  假设 通道在未发送 ExitStatus 帧时关闭
  当 exec 运行
  那么 返回 SshError::Exec（不是 exit 0 成功）

场景: EOF 之后到达的 ExitStatus 被接受（critical）
  测试:
    过滤: test_ssh_exec_status_after_eof_accepted
    层级: 集成
  假设 mock 服务器按真实 sshd 时序发送 `data → eof → exit-status(0) → close`（exit-status 在 EOF 之后）
  当 exec 运行
  那么 返回 exit_code 0 与完整输出（不报 "channel closed without an exit status"）

场景: write_file 排空循环接受 EOF 后的 ExitStatus
  测试:
    过滤: test_ssh_write_file_status_after_eof
    层级: 集成
  假设 mock 服务器对 `cat > path` 按 `eof → exit-status(0) → close` 时序应答
  当 write_file 写入并验证
  那么 写入成功（不报 "failed with status None"）

场景: 截断标记不因多字节字符 panic
  测试:
    过滤: test_ssh_exec_cjk_cap_no_panic
    层级: 集成
  假设 远端输出超过 64 KiB 且截断切点落在 CJK 多字节字符中间
  当 exec 运行
  那么 不 panic
  并且 返回输出（含标记）≤ cap 且含 `[truncated]`

场景: Windows home 解析不静默禁用校验
  测试:
    过滤: test_ssh_known_hosts_windows_home_fallback
    层级: 集成
  假设 `HOME` 未设而 `USERPROFILE` 指向临时目录（含 .ssh/known_hosts 记录错误指纹）
  当 连接测试服务器
  那么 返回 SshError::Auth（校验未因平台路径解析缺失而跳过）

场景: 空路径立即报错
  测试:
    过滤: test_ssh_empty_path_rejected
    层级: 集成
  当 read_file("") 或 write_file("", ...) 被调用
  那么 返回 SshError::Exec（不挂起至超时）

场景: 正常路径零回归
  测试:
    过滤: test_ssh_exec_roundtrip
    层级: 集成
  当 正常 exec/写读（既有场景 `test_ssh_connect_auth_failure`、`test_ssh_exec_roundtrip`、
      `test_ssh_write_file_roundtrip` 原样通过）
  那么 退出码与输出语义不变

<!-- lint-ack: external-io-error-strength — SSH 边界经 mock 服务器/脚本化通道夹具验证，无真实远端 I/O -->
<!-- lint-ack: verification-metadata-suggestion — cap/exit-status/known_hosts 由通道夹具计算验证，无需人工审核 -->
<!-- lint-ack: bdd-rule-grouping — 场景按安全/资源/正确性三面平铺 -->

场景: exec 期限随工具超时注入
  测试:
    过滤: test_ssh_exec_deadline_follows_tool_timeout
    层级: 集成
  假设 ssh 工具以短 ctx.timeout 经 SshConnectOptions 注入 exec 期限装配
  当 对不朽远端生产者执行 exec
  那么 内层期限按注入值中止（远早于 EXEC_TIMEOUT 2min 常量）且携部分输出与 deadline 错误面

场景: 截断标志可判别
  测试:
    过滤: test_ssh_exec_truncation_flag_distinguishes
    层级: 集成
  假设 远端输出内含伪造 `[truncated]` 文本但总量在 cap 内
  当 exec 返回（truncated 标志结构化面）
  那么 truncated=false；输出真超 cap 时 truncated=true（判别与标记文本无关）
