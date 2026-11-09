spec: capability
name: "shadow-daemon"
tags: [capability]
satisfies: [REQ-SHADOW-048-DAEMON, REQ-SHADOW-048-E2E, REQ-SHADOW-048-NO-RETENTION, REQ-SHADOW-048-MULTI, REQ-SHADOW-048-ALLOW, REQ-SHADOW-048-ALLOW-FORMAT, REQ-SHADOW-048-REGISTER, REQ-SHADOW-048-REGISTER-CONFLICT, REQ-SHADOW-048-REGISTER-TIMEOUT, REQ-SHADOW-048-KEY, REQ-SHADOW-048-KEY-PERMS, REQ-SHADOW-048-TUNNEL, REQ-SHADOW-048-HEARTBEAT, REQ-SHADOW-048-RECOVER, REQ-SHADOW-048-FORWARD, REQ-SHADOW-048-WS, REQ-SHADOW-048-LOCAL-DOWN, REQ-SHADOW-048-BIND, REQ-SHADOW-048-CONCURRENCY, REQ-SHADOW-048-CLI, REQ-SHADOW-048-CONFIG, REQ-SHADOW-048-ERRORS]
---

## 意图

daemon 模式（合约 235）：把内网里的 shadow 经公网 relay 暴露给外部浏览器。两个角色同一个二进制：
`daemon client` 跑内网，主动外连 relay、用**项目级** ed25519 密钥注册、把隧道流量转发到本地
shadow-server 端口；`daemon relay` 跑公网，绑两个端口（注册/隧道 + WebUI），维护内存路由表
（ID → 隧道），**只按字节转发密文**。

这个 crate 保证的是三件事同时成立，缺一件就不能上公网：

1. **relay 什么都看不见。** 全部流量走 Noise 端到端加密，relay 只经手密文：不解析 HTTP、不解析
   WebSocket、不写磁盘、不打连接级日志（IP / ID / 时间戳都不进日志），重启即丢路由表。这不是
   「我们不记录」的承诺，而是结构守卫——`relay_sees_only_ciphertext` / `relay_no_disk_write` /
   `relay_produces_no_logs` / `websocket_passthrough` 各自扫源码钉死。**relay 一旦能看到明文，
   整套「内网不外漏」的前提就没了。**
2. **未授权者进不来。** 密钥是**项目级**的（不是用户级、不是全局级）：换项目就换身份、删项目就吊销。
   私钥权限不是 0600 就拒绝使用，损坏的密钥文件也被拒绝——**不静默重新生成**，因为静默重生会让
   relay 侧的白名单静默失效（旧公钥还在名单里，新公钥不在，客户端却看起来一切正常）。注册消息带
   ed25519 签名，篡改即验证失败；ID 与公钥都做大小写归一，以匹配浏览器路径的小写查找。
   许可名单缺失时**拒绝启动**（fail-closed），热重载遇到畸形文件时保留旧表并上浮错误——
   绝不在名单坏掉时退化成全放行。
3. **资源有界，故障可恢复。** 隧道表 100、每隧道浏览器 10、单帧 32 KiB、注册超时 30 s、
   心跳 30 s（relay 侧超时 60 s）、重连退避 1 s 起翻倍封顶 60 s，且**成功服务后归零**——否则一次
   成功之后的偶发抖动仍要等满 60 s。没有这些上界，一个公网 relay 会被最廉价的方式打死。

几个只在代码里看得见的取舍，改之前先看：隧道**干净退出**时必须关通道并 await writer（排空队列里的
FIN），只有错误退出才用 abort——否则排空中的 FIN 会被丢弃，浏览器侧永远挂着；收到未知 stream_id
的块必须回一个 FIN，让客户端释放本地连接（否则泄漏一条 stream entry）；客户端每收到一帧隧道数据
都要重置心跳时钟（数据即存活）；relay 对未知 ID 回 404，本地 shadow-server 不可达时合成 502
（明确错误，不是挂起也不是裸 reset）。

## 边界

### Allowed Changes

- 本能力契约的变更面：它自己的 crate 与其既有跨层接触点（见下方细化范围）、以及本契约文件本身

细化范围（说明性，不参与边界匹配）：crates/shadow-daemon/**：src/{allow,client,frame,key,protocol,relay,tunnel,lib}.rs 与

能力契约不列路径 glob：guard 把同一份变更集套给目录内全部契约，per-crate 的 glob 会让任一单 crate
提交把其余契约判 not covered；对显式 change set 的机械执法属 task 层契约（agent-spec 项目规则）。

### Forbidden
- 禁让 relay 接触明文——隧道两端的全部流量走 Noise 端到端加密，relay 只按字节转发
- 禁让 relay 解析 HTTP 或 WebSocket 之上的任何结构（WebSocket 帧是不透明字节）
- 禁让 relay 写磁盘（唯一允许的文件读取是许可名单）；禁在路由表上做任何持久化
- 禁打连接级日志——IP、ID、时间戳都不得进日志；只允许启动/关闭与生命周期事件级（注册被拒、 隧道解密失败、浏览器泵错误、许可名单重载失败）
- 禁把密钥做成用户级或全局级——身份是项目级的；禁在私钥权限不是 0600 时继续使用
- 禁在密钥文件损坏时静默重新生成（会让 relay 白名单静默失效）；必须拒绝并上报
- 禁让许可名单缺失时放行——缺失即拒绝启动；热重载畸形时必须保留旧表并上浮错误（fail-closed）
- 禁放宽注册校验：签名必须验、ID 与公钥必须是合法长度与十六进制、混写大小写必须归一到小写
- 禁让注册 ID 冲突时覆盖既有隧道（重复 ID 必须被拒绝，原隧道保持可路由）
- 禁让帧长度无界——单帧上限 32 KiB，超过即拒绝；零长度帧同样拒绝；干净 EOF 返回 None 而非错误
- 禁让隧道表或每隧道浏览器数无界（100 / 10 是硬上界，超出必须被拒绝而非静默排队）
- 禁让隧道干净退出时用 abort 丢弃排空中的 FIN——先关通道再 await writer；只有错误退出才 abort
- 禁让未知 stream_id 的块被静默丢弃——必须回 FIN，让客户端释放本地连接
- 禁让重连退避无上限或成功后不归零
- 禁让心跳只看时钟不看数据——任何收到的隧道帧都要重置心跳时钟
- 禁让本地 shadow-server 不可达时挂起——必须给浏览器合成 502
- 禁在 `shadow-server` 里塞 daemon / 隧道代码

## 完成条件

### Rule: daemon-identity — 项目级身份与密钥

场景: 首次运行生成密钥对且权限 0600 等 6 项见证
  标签: critical
  测试:
    过滤: test_first_run_generates_keypair
    过滤: test_restart_preserves_id
    过滤: test_private_key_permissions
    过滤: test_corrupt_key_file_rejected
    过滤: test_project_level_key_isolation
    过滤: test_sign_and_verify
    层级: 单元
  假设 首次运行生成密钥对且权限 0600：项目下还没有 daemon 密钥；重启保持身份：同一项目已有密钥；私钥权限过宽被拒：私钥文件被改成 0644；损坏密钥文件拒绝且不重生：`key.pem` 内容不是合法密钥（权限仍是 0600）；跨项目身份隔离：两个不同项目目录；签名与验签：一个已生成的身份与另一份身份
  当 首次运行生成密钥对且权限 0600：首次 `load_or_generate`；重启保持身份：再次 `load_or_generate`；私钥权限过宽被拒：校验权限；损坏密钥文件拒绝且不重生：加载身份；跨项目身份隔离：各自生成身份；签名与验签：用自己的私钥签名并分别用自己 / 对方的公钥验签
  那么 以下各条同时成立：
    - 首次运行生成密钥对且权限 0600：生成 `key.pem` 且文件权限恰为 0600（不是先创建再 chmod 的窗口形态）
    - 重启保持身份：ID 与公钥逐字不变（浏览器书签因此在重启后仍然可用）
    - 私钥权限过宽被拒：拒绝（0600 通过、0644 失败）——权限是密钥可用性的前置条件，不是建议
    - 损坏密钥文件拒绝且不重生：报错且不生成新密钥——静默重生会让 relay 白名单里仍留着旧公钥
    - 跨项目身份隔离：两边 ID 与公钥互不相同（身份粒度是项目，不是用户也不是机器）
    - 签名与验签：自己验签通过、对方验签失败

场景: 十六进制解码
  测试:
    过滤: test_hex_decode
    过滤: test_hex_decode_odd_length
    过滤: test_hex_decode_invalid_chars
    层级: 单元
  假设 合法偶数长度十六进制串、奇数长度串、含非十六进制字符的串
  当 解码
  那么 合法串解出预期字节；奇数长度与非法字符各自报错（不截断、不静默丢字符）

### Rule: daemon-register — 注册消息与校验

场景: 注册消息形状 等 5 项见证
  标签: critical
  测试:
    过滤: test_register_message_wellformed
    过滤: test_register_signature_valid
    过滤: test_register_message_tamper_detected
    过滤: test_register_invalid_format_rejected
    过滤: test_register_canonicalizes_case
    过滤: test_register_conflict_rejected_by_relay_logic
    层级: 单元
  假设 注册消息形状：一条由身份构造的注册请求；注册签名可验证、篡改可检出：一条合法注册请求，以及把 ID / 公钥 / 签名任一处改掉的三条变体；格式非法拒绝：ID 长度不对、公钥长度不对、含非十六进制字符、签名为空的注册请求；大小写归一：ID 与公钥写成混合大小写（合法十六进制）；冲突 ID 不被接受：一个已注册的 ID 再次发起注册
  当 注册消息形状：检查字段；注册签名可验证、篡改可检出：校验；格式非法拒绝：校验；大小写归一：校验；冲突 ID 不被接受：relay 处理
  那么 以下各条同时成立：
    - 注册消息形状：`type` 为 `register`、ID 32 个十六进制字符、公钥 64 个、签名 128 个，且 ID 与公钥全为 十六进制字符
    - 注册签名可验证、篡改可检出：合法者通过；三种篡改各自失败（签名覆盖所有被签字段，改动任何一处都要能被发现）
    - 格式非法拒绝：每种都被拒绝并点名原因（不得把畸形输入当成「验证失败」混为一谈）
    - 大小写归一：两者都被归一到小写——relay 的路由键与浏览器路径的小写查找必须能对上
    - 冲突 ID 不被接受：拒绝，且原隧道仍然可路由（冲突不得覆盖既有注册）

### Rule: daemon-noise — 端到端加密握手

场景: Noise XX 握手完成 等 3 项见证
  标签: critical
  测试:
    过滤: test_noise_xx_handshake
    过滤: test_noise_forward_secrecy
    过滤: test_noise_tamper_detection
    层级: 单元
  假设 Noise XX 握手完成：一对发起者 / 响应者；前向保密：同一对端连续建立两个会话；密文篡改被检出：一帧密文中的任意一个字节被翻转
  当 Noise XX 握手完成：走完三条握手消息；前向保密：用第一会话的密钥材料尝试解密第二会话的密文；密文篡改被检出：解密
  那么 以下各条同时成立：
    - Noise XX 握手完成：双方各自推导出可用会话（后续可加解密），握手消息长度符合协议
    - 前向保密：失败——会话密钥各不相同，泄漏一次会话不连带泄漏历史流量
    - 密文篡改被检出：认证失败并报错（不产生看似合法的明文）

### Rule: daemon-frame — 帧层

场景: TCP 上往返 等 4 项见证
  测试:
    过滤: test_roundtrip_over_tcp
    过滤: test_eof_returns_none
    过滤: test_oversized_frame_rejected
    过滤: test_zero_length_frame_rejected
    过滤: test_max_message_size_covers_browser_chunk
    层级: 集成
  假设 TCP 上往返：一个真实的 TCP 连接与一对握手完成的端；干净 EOF 返回空：对端在帧边界处关闭连接；超长与零长帧拒绝：声明长度超过 32 KiB 的帧、以及声明长度为零的帧；单帧上限覆盖浏览器块：帧上限常量与浏览器块大小常量
  当 TCP 上往返：一方写帧、另一方读帧；干净 EOF 返回空：读帧；超长与零长帧拒绝：读帧；单帧上限覆盖浏览器块：编译期比较
  那么 以下各条同时成立：
    - TCP 上往返：读出的内容与写入逐字节一致（长度前缀与 body 都正确跨网络边界）
    - 干净 EOF 返回空：返回 `None` 而非错误——正常关闭不是故障
    - 超长与零长帧拒绝：两者都被拒绝（超长必须在分配前拒；零长是同一种畸形）
    - 单帧上限覆盖浏览器块：上限足以容纳一个浏览器块——否则正常流量会被自己的帧层拒绝

### Rule: daemon-allow — 许可名单

场景: 加载并判定 等 6 项见证
  标签: critical
  测试:
    过滤: test_allow_list_load_and_check
    过滤: test_allow_file_missing_refuses_start
    过滤: test_allow_file_malformed_rejected
    过滤: test_reload_malformed_file_keeps_old_entries_fail_closed
    过滤: test_allow_list_hot_reload
    过滤: test_empty_allow_list_denies_all
    层级: 单元
  假设 加载并判定：一份含两条合法公钥的名单；名单文件缺失拒绝启动：名单路径不存在；畸形名单拒绝：名单里有一行不是合法公钥；热重载畸形保留旧表：已加载一份好名单，随后磁盘上的文件被换成畸形内容；热重载生效：名单从只有 A 改为只有 B；空名单拒绝全部：一份空名单
  当 加载并判定：加载并查询；名单文件缺失拒绝启动：加载；畸形名单拒绝：加载；热重载畸形保留旧表：重载；热重载生效：重载；空名单拒绝全部：查询任意公钥
  那么 以下各条同时成立：
    - 加载并判定：长度恰为 2，两条都在名单内
    - 名单文件缺失拒绝启动：报错并拒绝启动（缺失不等于「谁都不许」，而是配置错误——但两者都不得放行）
    - 畸形名单拒绝：报错并点名该行（不得跳过坏行继续——跳过等于悄悄缩小或扩大白名单）
    - 热重载畸形保留旧表：报错，且内存里的旧名单原样保留、判定结果不变——绝不在重载失败时清空白名单
    - 热重载生效：未变化时返回「无变化」，变化后 B 通过、A 被拒
    - 空名单拒绝全部：全部拒绝且 `is_empty()` 为真

场景: 大小写不敏感
  测试:
    过滤: test_allow_list_case_insensitive
    过滤: test_allow_list_lookup_uppercase_key_matches
    层级: 单元
  假设 名单里存的是大写公钥，查询用小写；以及反过来的组合
  当 查询
  那么 两个方向都匹配——公钥比较必须归一，否则同一把密钥会因大小写被拒

### Rule: daemon-tunnel-table — 路由表

场景: 注册与查找 等 6 项见证
  测试:
    过滤: test_register_and_lookup
    过滤: test_duplicate_id_rejected
    过滤: test_unregister
    过滤: test_max_tunnels_enforced
    过滤: test_multiple_clients_register
    过滤: test_is_empty
    层级: 单元
  假设 注册与查找：空表；重复 ID 拒绝：同一 ID 已经注册；注销：一个已注册的隧道；隧道数上限：已注册满 100 条；多客户端并存：三个不同 ID 先后注册；空表判定：空表
  当 注册与查找：注册一个 ID 并查找；重复 ID 拒绝：再次用同一 ID 注册；注销：注销；隧道数上限：注册第 101 条；多客户端并存：注销其中一个；空表判定：注册一条隧道
  那么 以下各条同时成立：
    - 注册与查找：查得到且 ID 正确；未知 ID 查不到；表长为 1
    - 重复 ID 拒绝：第二次被拒，表长仍为 1，原注册仍可查找
    - 注销：表长归零且查找为空
    - 隧道数上限：被拒绝，表长仍为 100
    - 多客户端并存：表长先为 3 再降为 2，被注销者查不到、其余仍可查
    - 空表判定：`is_empty()` 由真变假

场景: 每隧道浏览器上限为正
  测试:
    过滤: test_max_browsers_per_tunnel_constant
    层级: 单元
  假设 每隧道浏览器上限常量
  当 检查取值
  那么 大于零（为零等于该隧道永远不可用）

### Rule: daemon-relay-routing — 端口与路径解析

场景: 两个绑定地址解析 等 5 项见证
  测试:
    过滤: test_parse_bind_addrs_two
    过滤: test_bind_requires_exactly_two_ports
    过滤: test_extract_id_basic
    过滤: test_extract_id_root_only
    过滤: test_extract_id_with_query
    过滤: test_extract_id_case_normalized
    过滤: test_extract_id_rejects_unknown_id
    过滤: test_request_routed_to_correct_client
    过滤: test_two_ports_bound
    过滤: test_unknown_id_returns_404
    层级: 单元
  假设 两个绑定地址解析：`--bind` 给两个地址、一个地址、三个地址、零个地址；从路径提取 ID：带后缀路径、只有根 ID、带查询串、大写 ID、以及短 ID / 单斜杠 / 空串；请求路由到正确隧道：两个不同 ID 的路径；两个端口都真的绑上：relay 以两个地址启动；未知 ID 回 404：浏览器请求一个未注册的 ID
  当 两个绑定地址解析：解析；从路径提取 ID：提取；请求路由到正确隧道：提取；两个端口都真的绑上：分别连接隧道端口与 WebUI 端口；未知 ID 回 404：处理
  那么 以下各条同时成立：
    - 两个绑定地址解析：两个地址得到隧道与 WebUI 两端；一 / 三 / 零个全部拒绝（恰好两个是硬要求）
    - 从路径提取 ID：前四种各自解出 ID 与剩余路径（查询串不进入剩余路径，ID 归一为小写）；后三种返回空 （不把畸形路径当成某个隧道）
    - 请求路由到正确隧道：两个 ID 不同、剩余路径相同——路由只按 ID 决定，不按其余路径
    - 两个端口都真的绑上：两个连接都成功建立
    - 未知 ID 回 404：返回 404 响应（明确的状态，不是挂起或断连）

### Rule: daemon-relay-concurrency — 并发、泵与排空

场景: 浏览器计数准入与归还 等 7 项见证
  测试:
    过滤: test_browser_admission_is_capped_and_released
    过滤: test_browser_admission_settles_to_zero_under_concurrency
    过滤: test_pump_returns_err_when_outbound_closed
    过滤: test_unknown_stream_sends_fin_back
    过滤: test_pumps_joined_on_tunnel_exit
    过滤: test_one_client_multiple_browsers
    过滤: test_clean_tunnel_exit_drains_writer
    层级: 单元
  假设 浏览器计数准入与归还：某隧道的浏览器连接被接纳到上限、再各归还一次；计数在多线程下归零：八个线程各做 500 次「接纳即归还」；泵在出站通道关闭时返回错误：浏览器泵的出站通道被关闭；未知 stream 回 FIN：隧道收到一个没有存活浏览器写入者的 stream_id；隧道退出时汇合并中止泵：一个隧道带着若干浏览器泵；一个客户端多个浏览器：一个已注册隧道；干净退出排空 writer：隧道事件循环以 Ok 退出且队列里还有帧（含 FIN）
  当 浏览器计数准入与归还：接纳超限、逐个归还、再接纳一次；计数在多线程下归零：并发执行接纳/归还；泵在出站通道关闭时返回错误：泵写失败；未知 stream 回 FIN：处理；隧道退出时汇合并中止泵：隧道事件循环返回；一个客户端多个浏览器：多个浏览器连接；干净退出排空 writer：退出
  那么 以下各条同时成立：
    - 浏览器计数准入与归还：超限的一次被拒绝且不移动计数；每个租约恰好归还一个槽位；最后一个归还后条目从表中移除；表为空后重新接纳从零开始——旧形态的饱和 `fetch_sub` 可把计数卡在 `usize::MAX`，此后该隧道每条连接都吃 503
    - 计数在多线程下归零：终态恰为 0 且表为空——旧形态的两条「野减一」交错即可把计数永久卡在 `usize::MAX`；租约使「减一」与「准入」同寿，交错不再存在
    - 泵在出站通道关闭时返回错误：它把错误传播出去而非静默退出——调用方必须能区分「真实拆卸」与「丢失的 FIN」
    - 未知 stream 回 FIN：回一个 FIN 给客户端，让其释放本地连接（不泄漏 stream 条目）
    - 隧道退出时汇合并中止泵：它中止 JoinSet 中的全部泵并排空——没有任何泵能活过它所属的隧道
    - 一个客户端多个浏览器：每个浏览器连接各有一个独立泵任务（互不阻塞）
    - 干净退出排空 writer：关闭帧通道并 await writer，让队列里的帧真正写出；只有错误退出路径保留 abort

### Rule: daemon-client-loop — 重连、退避与心跳

场景: 退避参数 等 6 项见证
  测试:
    过滤: test_next_backoff_initial_backoff_value
    过滤: test_next_backoff_doubles
    过滤: test_next_backoff_caps_at_max
    过滤: test_backoff_resets_after_success
    过滤: test_register_rejected_backoff
    过滤: test_tunnel_drop_does_not_exit
    过滤: test_client_auto_reconnects
    过滤: test_relay_unreachable_error
    过滤: test_heartbeat_maintains_registration
    层级: 单元
  假设 退避参数：初始退避常量与逐次翻倍；成功后退避归零：一次成功服务的隧道之后出现短暂故障；注册被拒走退避重试：relay 拒绝注册；隧道错误不退出进程：一次隧道连接出错；relay 不可达是明确错误：配置的 relay 地址无人监听；心跳维持注册：客户端心跳间隔与 relay 侧超时常量
  当 退避参数：计算下一档；成功后退避归零：计算下一次重试；注册被拒走退避重试：客户端处理；隧道错误不退出进程：客户端循环处理；relay 不可达是明确错误：连接；心跳维持注册：比较
  那么 以下各条同时成立：
    - 退避参数：初值 1 s、上限 60 s；1→2→4→8 s 逐次翻倍；接近上限时被封顶到 60 s
    - 成功后退避归零：从初值重新开始，而不是沿用陈旧的 60 s 上限
    - 注册被拒走退避重试：用同一套指数退避重试，而不是立即放弃或忙轮询
    - 隧道错误不退出进程：错误进入重连路径而非进程退出（守护进程的核心义务是继续守护）
    - relay 不可达是明确错误：返回带清晰消息的网络错误（不静默、不 panic）
    - 心跳维持注册：客户端 30 s、relay 60 s（恰为两倍，留一次丢包余量）

场景: 心跳超时注销
  测试:
    过滤: test_heartbeat_timeout_deregisters
    层级: 守卫
  假设 relay 隧道循环同时 select 心跳超时与帧
  当 超时先到
  那么 返回错误并丢弃隧道；而**任何收到的隧道帧都重置心跳时钟**（数据即存活）

### Rule: daemon-client-forward — 转发语义

场景: 新 stream 的首块必须转发 等 6 项见证
  测试:
    过滤: test_first_chunk_of_new_stream_forwarded
    过滤: test_local_eof_sends_fin
    过滤: test_tunnel_forwards_to_local_server
    过滤: test_local_server_down_reports_error
    过滤: test_browser_recovers_after_reconnect
    过滤: test_tunnel_persistent_after_register
    层级: 守卫
  假设 新 stream 的首块必须转发：一个客户端从未见过的 stream_id 的首个数据块；本地 EOF 回送 FIN：本地 shadow-server 关闭了自己那侧；转发到本地端口：一个新 stream；本地服务不可达给 502：本地 shadow-server 没有监听；浏览器在重连后恢复：客户端断线重连并重新注册；注册后隧道保持：注册完成
  当 新 stream 的首块必须转发：收到；本地 EOF 回送 FIN：泵发现 EOF；转发到本地端口：客户端处理；本地服务不可达给 502：浏览器请求到达；浏览器在重连后恢复：浏览器重新请求同一书签；注册后隧道保持：隧道等待浏览器数据
  那么 以下各条同时成立：
    - 新 stream 的首块必须转发：该块在泵被派生之前就已投递给本地服务——丢掉它等于丢掉整个请求
    - 本地 EOF 回送 FIN：经隧道回一个带 FIN 标记的块，让 relay / 浏览器侧正常终止而不是挂起
    - 转发到本地端口：它对 `127.0.0.1:<local_port>` 建立 TCP 连接（转发目标是本地 shadow-server）
    - 本地服务不可达给 502：客户端合成一个 502 Bad Gateway 响应（明确错误，不是挂起也不是裸 reset）
    - 浏览器在重连后恢复：成功——ID 跨重连稳定（密钥是项目级的，ID 由公钥派生）
    - 注册后隧道保持：事件循环继续阻塞在浏览器接收上（连接不因注册完成而关闭）

场景: 隧道断开即清表
  测试:
    过滤: test_tunnel_disconnect_clears_entry
    层级: 守卫
  假设 一个已注册隧道
  当 隧道循环退出
  那么 路由表中的该条目被立即移除（不给后续浏览器留一个死入口）

### Rule: daemon-privacy — relay 零保留

场景: relay 不写盘 等 5 项见证
  标签: critical
  测试:
    过滤: test_relay_no_disk_write
    过滤: test_relay_restart_clears_registry
    过滤: test_relay_produces_no_logs
    过滤: test_relay_sees_only_ciphertext
    过滤: test_tunnel_data_tamper_detected
    过滤: test_websocket_passthrough
    过滤: test_shadow_server_unchanged
    层级: 守卫
  假设 relay 不写盘：relay 生产源码；relay 无连接级日志：relay 源码里的格式串；relay 只见密文：relay 的隧道事件循环源码与一份被篡改的隧道数据；WebSocket 透传：relay 源码；shadow-server 不含隧道代码：shadow-server 源码
  当 relay 不写盘：扫描文件写入路径；relay 无连接级日志：扫描日志面；relay 只见密文：扫描并在协议层验证；WebSocket 透传：扫描；shadow-server 不含隧道代码：扫描
  那么 以下各条同时成立：
    - relay 不写盘：除许可名单读取外无任何落盘代码；路由表只在内存，进程退出即丢（无持久化代码）
    - relay 无连接级日志：不含 IP / ID / 时间戳等连接级信息；只允许启动关闭与生命周期事件（注册被拒、隧道解密失败、 浏览器泵错误、许可名单重载失败）——这是操作者排查「我的客户端为什么连不上」的唯一出口
    - relay 只见密文：浏览器块在写入隧道套接字之前已被加密；被篡改的隧道帧解密失败
    - WebSocket 透传：不解析 WebSocket（帧是不透明字节）——WebSocket 只在字节层透传
    - shadow-server 不含隧道代码：没有 daemon / 隧道相关代码（职责分离：server 只是传输层）

### Rule: daemon-cli-config — CLI 面与配置

场景: daemon 子命令在场 等 6 项见证
  测试:
    过滤: test_daemon_subcommand_registered
    过滤: test_client_args_parsed
    过滤: test_relay_args_parsed
    过滤: test_client_relay_arg_overrides_config
    过滤: test_port_conflict_reports_error
    过滤: test_max_registrations_enforced
    过滤: test_register_timeout
    过滤: test_max_browsers_per_client_enforced
    过滤: test_daemon_config_section
    过滤: test_daemon_config_security_key
    层级: 集成
  假设 daemon 子命令在场：冻结的 CLI 表面快照；子命令参数解析：`daemon client --relay a --local-port b` 与 `daemon relay --bind x --allow y`；`--relay` 可选且覆盖配置：配置里有 `[daemon] relay_addr`，命令行给不给 `--relay`；端口冲突是明确错误：一个已被占用的端口；注册上限与超时常量：路由表与两个上限常量；配置段与安全键：示例配置文件与安全键分类面
  当 daemon 子命令在场：检查；子命令参数解析：解析；`--relay` 可选且覆盖配置：解析；端口冲突是明确错误：relay 绑定；注册上限与超时常量：填满路由表、检查常量；配置段与安全键：检查
  那么 以下各条同时成立：
    - daemon 子命令在场：含 `daemon` 子命令（且 `daemon client` / `daemon relay` 两个子面存在）
    - 子命令参数解析：各字段落到正确位置（relay / local_port / bind / allow）
    - `--relay` 可选且覆盖配置：不给时由配置提供地址，给了则命令行值覆盖配置
    - 端口冲突是明确错误：返回点名该端口的网络错误（不 panic、不静默重试）
    - 注册上限与超时常量：第 101 条注册被拒、表长停在 100；注册超时为 30 s；每隧道浏览器上限为正且由 relay 的 503 路径执行
    - 配置段与安全键：示例里记录了 `[daemon]` 段与 `relay_addr` / `local_port` 两键；且 `daemon.*` 全部归入 安全敏感键（项目层不得改写转发目标——那等于把隧道指向攻击者的 relay）

场景: 许可名单与注册的集成面
  测试:
    过滤: test_allow_listed_key_registers
    过滤: test_unlisted_key_rejected
    层级: 集成
  假设 一份名单，一个在名单内、一个不在名单内的客户端
  当 各自注册
  那么 名单内者注册成功并能建立隧道；名单外者被拒（或在期限内无进展）
