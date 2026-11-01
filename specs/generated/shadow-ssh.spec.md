spec: capability
name: "shadow-ssh"
tags: [capability]
satisfies: [REQ-SHADOW-016-SSH, REQ-SHADOW-040-SSH]
---

## 意图

内置 SSH 客户端（contract 030）。远端主机执行命令与传输文件，**远端零安装**
（plain `exec` + stdin/stdout 通道）。认证三路径：系统密钥（`~/.ssh/id_*`）、
SSH agent（Unix UDS + Windows named-pipe 双平台）、口令（REQ-SHADOW-040-SSH，
russh authenticate_password；值仅接受 vault:// 引用，明文配置装载期双面拒绝）。

四条硬纪律：

1. **known_hosts fail-closed TOFU**（contract 120）。已记录主机必须匹配记录键，
   不匹配拒绝（HostKeyChanged 独立变体，MITM 指示）；未记录主机接受一次并学习
   入档（下次严格校验）；Default 策略解析不到路径（无 HOME/USERPROFILE）时拒绝
   ——解析失败必须 fail closed，绝不降级为全收；唯一接受未验证键的形态是显式
   `KnownHostsPolicy::Disabled`，且必须警告
2. **密码永不落盘/入日志**（030 边界）。失败文案零材料；日志经
   `shadow_audit::sanitize_text` 清洗（password/passphrase 形全剥）
3. **输出收集有界**。`SSH_OUTPUT_CAP_BYTES` 委托 protocol 单源
   （CHILD_OUTPUT_CAP_BYTES 同族 64 KiB，SS-4），收集循环内预算点；
   `truncated` 结构化标记是承重真值（带内 marker 文本可伪造，SS-N5）；
   截断是有限内存不是截断会话（EOF 后仍收 ExitStatus，grace 窗内自然 Close 优先）
4. **失败面类型化可观测**。connect/auth/host-key-changed/exec/timeout 五类错误
   各自独立变体；警告 drained 于成功与失败两路径（120 永不静默）；
   无 ExitStatus 的通道关闭是错误而非静默 exit 0

EOF 语义（120 R5）：RFC 4254 §5.3 允许 exit-status 在 EOF 后到达（真实 sshd 在
stdout 关闭后才收割子进程），exec 与 write drain 循环都不得把 EOF 当终止符。
写面双 bounded（SS-6/N3）：stdin 写与远端 drain 共用一个调用级 deadline，
writer task AbortOnDrop 无条件终止，无 writer 活过调用。

## 边界

### Allowed Changes

- 本能力契约的变更面：它自己的 crate 与其既有跨层接触点（见下方细化范围）、以及本契约文件本身

细化范围（说明性，不参与边界匹配）：crates/shadow-ssh/**：src/lib.rs、tests/ssh.rs

能力契约不列路径 glob：guard 把同一份变更集套给目录内全部契约，per-crate 的 glob 会让任一单 crate
提交把其余契约判 not covered；对显式 change set 的机械执法属 task 层契约（agent-spec 项目规则）。

### Forbidden
- 禁让 known_hosts 校验降级为接受每个键——解析失败必须 fail closed（120）； 全收只活在显式 Disabled 策略后且必警告
- 禁让密码值落盘或进任何日志/事件文案——失败面零材料（030 边界）
- 禁让输出收集在完整收集后才上帽——预算点必须在收集循环内（120）
- 禁让截断先于 ExitStatus 到达就主动关通道——截断是有限内存，真 exit status 必须尽量保留（120 R5）
- 禁把 EOF 当流终止符——exit-status 可合法后至（RFC 4254 §5.3）
- 禁让结构化消费者读带内 [truncated] 文本判截断——truncated 标记是承重真值（SS-N5）
- 禁复用 2 分钟固定 exec 常量当调用级写 bound——write 双 bounded 共用一 deadline （SS-6/N3）
- 禁在本 crate 直写工具分派/权限管道/会话接线——生产接线在 shadow-core（121） 与 shadow-cli/SDK 注入点（128）

## 完成条件

### Rule: connect-failures — 连接失败面与事件（030）

场景: 不可达主机类型化失败 等 5 项见证
  标签: critical
  测试:
    过滤: test_ssh_connect_failure
    过滤: test_key_agent_forwarding
    过滤: test_remote_zero_install_exec
    过滤: test_remote_read_write
    过滤: test_password_not_persisted
    层级: 集成
  假设 不可达主机类型化失败：连接保留端口 1（无监听）+ 语法合法 ed25519 键；坏键与无 agent 双失败面：坏键文件；SSH_AUTH_SOCK 移除后无 agent；远端零安装 exec：有 SSHD_TEST_TARGET 时经 agent 连接远端；远端读写往返：有 live 主机；密码永不落盘边界：日志行含 password= 与 passphrase: 形；三处重复 secret；Auth 错误事件
  当 不可达主机类型化失败：connect_with_key；坏键与无 agent 双失败面：connect_with_key / connect_with_agent；远端零安装 exec：exec printf；远端读写往返：write_file 后 read_file；密码永不落盘边界：shadow_audit::sanitize_text 清洗
  那么 以下各条同时成立：
    - 不可达主机类型化失败：显式 Connect/Timeout 错误不挂起；错误经 ssh_warning_event 进会话事件流 （Error kind=ssh_host_key、message 非空）
    - 坏键与无 agent 双失败面：两路径均 Auth 类错误显式失败（绝不密码提示）；环境变量测试窗内变异并还原； 有 SSHD_TEST_TARGET 时 agent 认证现场成功
    - 远端零安装 exec：exit 0 且输出零安装字面；无 live 主机时死主机路径仍证类型化错误不挂
    - 远端读写往返：内容逐字节往返相等——同 cat 管线验证
    - 密码永不落盘边界：两形全剥且含 <redacted>；每处出现均剥（光标循环非首处即止）； 错误事件文案不含 password 字面——密码永不落盘/入日志

### Rule: known-hosts — known_hosts fail-closed TOFU（contract 120）

场景: 键不匹配拒绝连接 等 5 项见证
  标签: critical
  测试:
    过滤: test_ssh_known_hosts_mismatch_rejects
    过滤: test_ssh_disabled_policy_warns_and_accepts
    过滤: test_ssh_unknown_host_learns_then_validates_strictly
    过滤: test_ssh_known_hosts_windows_home_fallback
    过滤: test_ssh_warnings_drained_on_connect_failure
    层级: 集成
  假设 键不匹配拒绝连接：known_hosts 记录 OTHER_KEY_PUBLIC、服务器出示 HOST_KEY_PUBLIC；Disabled 策略警告并接受：显式 KnownHostsPolicy::Disabled；未知主机学习后严格校验：空 known_hosts；连接一次后改写记录为异键；USERPROFILE home 回退：移除 HOME、设 USERPROFILE 指向含 .ssh/known_hosts 的目录（记录异键）；失败路径也 drained 警告：TCP 接受但永不完成 SSH 握手的静默服务器
  当 键不匹配拒绝连接：connect；Disabled 策略警告并接受：connect；未知主机学习后严格校验：三次连接；USERPROFILE home 回退：connect_with_key 走默认解析；失败路径也 drained 警告：connect 达 connect deadline
  那么 以下各条同时成立：
    - 键不匹配拒绝连接：HostKeyChanged 拒绝且文案含 host key changed；对照正确键零警告连接—— 无条件接受此处即 MITM 洞，契约封死
    - Disabled 策略警告并接受：连接成功且警告含 unverified host key；警告经 ssh_warning_event 渲染为 kind=ssh_host_key 事件（调用方自持 seq/turn_id 坐标）
    - 未知主机学习后严格校验：首连接受一次、键学习入档、警告点名 not in known_hosts；二连对照学习档 严格校验零警告；三连改键后 HostKeyChanged 拒绝——未知态不可持续
    - USERPROFILE home 回退：USERPROFILE 解析生效、异键拒绝——Windows 现实 home 变量名不同不得令 校验静默消失；HOME 还原取运行时前值（非 option_env! 构建机值，SS-3）
    - 失败路径也 drained 警告：Connect/Timeout 错误返回且 drain 在失败路径完成不阻塞不 panic—— 两结局都 drained（120 永不静默）

### Rule: exec-collection — exec 输出收集与截断

场景: 超帽输出截断带显式标记 等 6 项见证
  测试:
    过滤: test_ssh_exec_output_capped
    过滤: test_ssh_exec_truncation_flag_distinguishes
    过滤: test_ssh_exec_close_without_status_errors
    过滤: test_ssh_exec_immortal_producer_bounded_by_grace
    过滤: test_ssh_exec_deadline_follows_tool_timeout
    过滤: test_ssh_exec_status_after_eof_accepted
    层级: 集成
  假设 超帽输出截断带显式标记：mock 推 3 倍帽数据后正常退出；截断结构化标记判真伪：正常小输出对照真超帽输出；无 ExitStatus 通道关闭是错误：mock 发数据后关闭但永不发 ExitStatus；不死生产者帽后宽限窗内中止：mock 过帽后永关（yes 形态）；exec deadline 随工具超时：ImmortalProducer + 注入 400ms 短 deadline；EOF 后 ExitStatus 接受：mock 按真实 sshd 序 data→eof→exit-status→close
  当 超帽输出截断带显式标记：exec；截断结构化标记判真伪：exec 两形态；无 ExitStatus 通道关闭是错误：exec；不死生产者帽后宽限窗内中止：exec；exec deadline 随工具超时：exec_bounded；EOF 后 ExitStatus 接受：exec
  那么 以下各条同时成立：
    - 超帽输出截断带显式标记：输出含 [truncated] 标记且不超帽、exit 0——预算点在收集循环内（120）
    - 截断结构化标记判真伪：under-cap 输出 truncated=false；真超帽 truncated=true——结构化标记是 承重真值，带内文本可伪造（SS-N5）
    - 无 ExitStatus 通道关闭是错误：Exec 错误含 exit status——断开连接不是静默 exit 0（120）
    - 不死生产者帽后宽限窗内中止：远早于 2 分钟 exec deadline 返回（宽限窗内）、exit 124 约定码、 截断标记携带、已收前缀存活——绝不假成功绝不零信息超时（127/128 批2 SS-N1/N2）
    - exec deadline 随工具超时：秒级内返回 exit 124 truncated=true——内层 bound 随调用方工具超时， 非固定 2 分钟常量（SS-N4）
    - EOF 后 ExitStatus 接受：exit 0 接受迟至 status——EOF 不是终止符（120 R5，RFC 4254 §5.3）

场景: CJK 截断不 panic
  测试:
    过滤: test_ssh_exec_cjk_cap_no_panic
    层级: 集成
  假设 3 字节对齐 CJK 洪泛令切点落字符中点
  当 exec
  那么 不 panic、输出帽内、标记在场、标记前无 U+FFFD 替换符—— String::truncate 非边界切会 abort，边界走回后仍有效（120 R5）

### Rule: file-transfer — 文件传输与写面边界

场景: 空路径立即拒绝 等 4 项见证
  测试:
    过滤: test_ssh_empty_path_rejected
    过滤: test_ssh_exec_roundtrip
    过滤: test_ssh_write_file_status_after_eof
    过滤: test_write_file_deadline_bounds_stalled_stdin
    层级: 集成
  假设 空路径立即拒绝：read_file 与 write_file 各传空路径；写读往返零回归：Normal mock；write 后 read；write drain EOF 语义：cat > 管线真实 sshd 序（eof 先于 exit-status）；卡死 stdin 写受调用级 deadline 约束：mock 静默吞数据永不答 EOF；8MiB 写超通道窗；注入 400ms deadline
  当 空路径立即拒绝：调用；写读往返零回归：往返；write drain EOF 语义：write_file；卡死 stdin 写受调用级 deadline 约束：write_file_bounded
  那么 以下各条同时成立：
    - 空路径立即拒绝：均 Exec empty 立即失败——绝不插值为裸 cat -- 挂 stdin 等超时（120）
    - 写读往返零回归：内容逐字节相等、exit 0——同 cat 管线验证，mock 按真实 sshd 帧序
    - write drain EOF 语义：写入成功——status None 旧形态曾把成功写读作 failed with status None， 封死（120 R5）
    - 卡死 stdin 写受调用级 deadline 约束：远早于 2 分钟返回、错误含 timeout——写任务曾无界 join 且 detached writer 活过调用；现整调用一 deadline 且无 writer 存活（SS-6/N3）

### Rule: transport-options — 传输选项与截断词族钉

场景: keepalive 选项接入传输配置 等 2 项见证
  测试:
    过滤: test_ssh_connect_options_keepalive_plumbed
    过滤: test_ssh_truncation_twins_pinned_to_protocol_family
    层级: 集成
  假设 keepalive 选项接入传输配置：keepalive_interval=100ms/max=3 拨号；截断词族钉 protocol 单源：定义点已委托 protocol 单源（值漂移构造上不成立）
  当 keepalive 选项接入传输配置：connect + exec；截断词族钉 protocol 单源：断言活标记
  那么 以下各条同时成立：
    - keepalive 选项接入传输配置：连接成功 exec exit 0；结构钉 connect_handle 源体 keepalive_interval/max 赋值语句——行为面 alone 分不清设了被忽略（SS-N8）
    - 截断词族钉 protocol 单源：SSH_TRUNCATED_MARKER 恰 [truncated] 逐字——线可见文本钉 verbatim， 静默改写即红（SS-4）

### Rule: vault-password — vault 口令认证（REQ-SHADOW-040-SSH）

场景: vault 解析口令认证成功 等 2 项见证
  测试:
    过滤: test_ssh_password_auth_via_vault_reference
    过滤: test_ssh_auth_failure_surfaces_no_material
    层级: 集成
  假设 vault 解析口令认证成功：mock Normal；连接携已解析口令；认证失败面零材料：mock AuthFail；口令 resolved-P-s3cret
  当 vault 解析口令认证成功：connect_with_password + exec；认证失败面零材料：connect_with_password
  那么 以下各条同时成立：
    - vault 解析口令认证成功：认证成功 exec exit 0——vault 引用在拨号前由调用方解析
    - 认证失败面零材料：Auth 错误文案不含口令原文——失败面永不携带秘密
