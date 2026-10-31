spec: capability
name: "shadow-daemon"
tags: [capability]
satisfies: [REQ-SHADOW-048-DAEMON, REQ-SHADOW-048-E2E, REQ-SHADOW-048-NO-RETENTION, REQ-SHADOW-048-MULTI, REQ-SHADOW-048-ALLOW, REQ-SHADOW-048-ALLOW-FORMAT, REQ-SHADOW-048-REGISTER, REQ-SHADOW-048-REGISTER-CONFLICT, REQ-SHADOW-048-REGISTER-TIMEOUT, REQ-SHADOW-048-KEY, REQ-SHADOW-048-KEY-PERMS, REQ-SHADOW-048-TUNNEL, REQ-SHADOW-048-HEARTBEAT, REQ-SHADOW-048-RECOVER, REQ-SHADOW-048-FORWARD, REQ-SHADOW-048-WS, REQ-SHADOW-048-LOCAL-DOWN, REQ-SHADOW-048-BIND, REQ-SHADOW-048-CONCURRENCY, REQ-SHADOW-048-CLI, REQ-SHADOW-048-CONFIG, REQ-SHADOW-048-ERRORS]
---

## 意图

内网 shadow 经公网服务器中继给外网浏览器客户端，关键约束：relay 不可信（端到端加密）、relay 不保留任何信息、多 shadow 实例共用一台 relay、非许可 shadow 不可注册、浏览器打开书签即用。

## 完成条件

### Rule: relay-allow — 许可名单

场景: 许可名单内的公钥注册成功（critical）
  标签: critical
  测试:
    过滤: test_allow_listed_key_registers
    层级: 集成
  假设 relay 启动时加载了包含公钥 K 的 relay.allow
  当 持有 K 对应私钥的 shadow daemon client 发起注册
  那么 注册成功，shadow client 收到确认，隧道建立

场景: 许可名单外的公钥注册被拒
  测试:
    过滤: test_unlisted_key_rejected
    层级: 集成
  假设 relay.allow 不包含公钥 K
  当 持有 K 对应私钥的 shadow daemon client 发起注册
  那么 relay 返回显式拒绝并关闭连接

场景: 许可名单热重载
  测试:
    过滤: test_allow_list_hot_reload
    层级: 集成
  假设 relay 已启动且许可名单发生修改
  当 relay 检测到文件变更
  那么 新名单生效，被删除的公钥下次心跳时被断开，新加入的公钥下次注册时被接受

场景: 许可名单文件不存在时拒绝启动
  测试:
    过滤: test_allow_file_missing_refuses_start
    层级: 单元
  假设 relay 启动时 --allow 指定的文件不存在
  当 relay 尝试加载
  那么 返回显式错误并拒绝启动，绝不以空名单运行（空名单=拒绝所有注册，不是全部放行）

场景: 许可名单格式错误显式拒绝
  测试:
    过滤: test_allow_file_malformed_rejected
    层级: 单元
  假设 relay.allow 包含非公钥行
  当 relay 解析
  那么 报出具体行号和原因，拒绝启动

<!-- 来源: shadow-235-daemon-mode -->

### Rule: relay-no-retention — 无保留

场景: relay 不落盘
  测试:
    过滤: test_relay_no_disk_write
    层级: 单元
  假设 relay 正在运行且有活跃连接
  当 检查 relay 进程的文件描述符和系统调用
  那么 relay 没有打开任何日志文件，没有写入任何持久化存储

场景: relay 重启后注册表清空
  测试:
    过滤: test_relay_restart_clears_registry
    层级: 集成
  假设 relay 有 N 条活跃隧道
  当 relay 进程重启
  那么 内存路由表清空，所有 shadow client 的隧道断开，shadow client 自动重连并重新注册

场景: 隧道断开后路由表立即清除
  测试:
    过滤: test_tunnel_disconnect_clears_entry
    层级: 集成
  假设 存在活跃隧道 T（ID=X）
  当 T 的 TCP 连接断开
  那么 relay 立即从路由表删除 X，浏览器对 X 的请求返回 404

场景: relay 无日志输出
  测试:
    过滤: test_relay_produces_no_logs
    层级: 单元
  假设 relay 正在运行且处理注册、路由、断开等全部事件
  当 收集 relay 的 stderr/stdout
  那么 没有连接级别的日志（IP、ID、时间戳）；注册拒绝、隧道解密失败、
      浏览器泵错误、许可名单热重载失败这类生命周期事件输出启动/关闭级别
      的最少 warn（不含连接标识），运营者据此排查"我的 client 为何连不上"

<!-- 来源: shadow-235-daemon-mode -->

### Rule: e2e-encryption — 端到端加密

场景: relay 只见密文（critical）
  标签: critical
  测试:
    过滤: test_relay_sees_only_ciphertext
    层级: 集成
  假设 shadow client 已注册，浏览器已连接
  当 relay 检查转发的字节流
  那么 字节流是 Noise 加密后的密文，relay 无法解出任何明文 HTTP/WebSocket 内容

场景: Noise 握手前向保密
  测试:
    过滤: test_noise_forward_secrecy
    层级: 单元
  当 shadow client 和 relay 完成 Noise_XX 握手
  那么 双方使用临时密钥对，长期密钥不用于加密流量，泄露长期密钥不泄露历史会话

场景: 注册消息完整性
  测试:
    过滤: test_register_message_tamper_detected
    层级: 集成
  假设 攻击者修改了注册消息中的 ID 或公钥
  当 relay 验证签名
  那么 签名验证失败，注册被拒绝

场景: 隧道数据完整性
  测试:
    过滤: test_tunnel_data_tamper_detected
    层级: 集成
  假设 攻击者在隧道传输中修改了一个字节
  当 接收方解密
  那么 Noise 解密失败，连接被终止

<!-- 来源: shadow-235-daemon-mode -->

### Rule: register-protocol — 注册协议

场景: 注册消息格式合法
  测试:
    过滤: test_register_message_wellformed
    层级: 单元
  当 shadow client 构造注册消息
  那么 消息包含 type/id/public_key/signature 四个字段，id 为 32 字符 hex，public_key 为 ed25519 公钥，signature 覆盖 id 和 public_key

场景: ID 冲突被拒绝
  测试:
    过滤: test_duplicate_id_rejected
    层级: 集成
  假设 ID=X 的 shadow client 已注册
  当 另一个 shadow client 用相同 ID=X 发起注册
  那么 relay 拒绝注册并关闭连接，原隧道不受影响

场景: 注册超时
  测试:
    过滤: test_register_timeout
    层级: 集成
  假设 shadow client 连上 relay 后 30 秒内未发送注册消息
  当 超时触发
  那么 relay 主动断开连接

场景: 注册成功后隧道保持打开
  测试:
    过滤: test_tunnel_persistent_after_register
    层级: 集成
  假设 shadow client 已完成注册
  当 无浏览器流量时
  那么 隧道保持打开，等待 relay 转发数据

<!-- 来源: shadow-235-daemon-mode -->

### Rule: shadow-client-key — shadow client 密钥管理

场景: 首次启动生成持久化密钥对
  测试:
    过滤: test_first_run_generates_keypair
    层级: 单元
  假设 <项目目录>/.shadow/daemon/key.pem 不存在
  当 shadow daemon client 首次启动
  那么 生成 ed25519 密钥对并写入 key.pem（0600 权限），终端输出公钥和指纹，等待运营者加入许可名单

场景: 重启后 ID 不变
  测试:
    过滤: test_restart_preserves_id
    层级: 单元
  假设 shadow daemon client 已注册且 key.pem 存在
  当 shadow daemon client 重启
  那么 用同一个密钥对重新注册，ID 不变，浏览器书签不需要更新

场景: 私钥权限校验
  测试:
    过滤: test_private_key_permissions
    层级: 单元
  当 shadow daemon client 读取 key.pem
  那么 文件权限必须是 0600，否则拒绝启动并报错

场景: 私钥文件损坏
  测试:
    过滤: test_corrupt_key_file_rejected
    层级: 单元
  假设 key.pem 内容不是有效的 ed25519 私钥
  当 shadow daemon client 读取
  那么 拒绝启动并报出明确错误，不静默生成新密钥

场景: 项目级密钥隔离
  测试:
    过滤: test_project_level_key_isolation
    层级: 单元
  假设 项目 A 和项目 B 各自运行 shadow daemon client
  当 检查密钥文件路径
  那么 项目 A 的密钥在 <项目A>/.shadow/daemon/key.pem，项目 B 的密钥在 <项目B>/.shadow/daemon/key.pem，互不共享，删除项目目录即删除密钥

<!-- 来源: shadow-235-daemon-mode -->

### Rule: tunnel-lifecycle — 隧道生命周期

场景: shadow client 断线后自动重连
  测试:
    过滤: test_client_auto_reconnects
    层级: 集成
  假设 shadow client 已注册，隧道因网络原因断开
  当 shadow client 检测到断开
  那么 自动重新连接 relay 并重新注册，无需人工干预

场景: 重连后浏览器自动恢复
  测试:
    过滤: test_browser_recovers_after_reconnect
    层级: 集成
  假设 shadow client 断线后自动重连成功
  当 浏览器刷新页面
  那么 正常加载 WebUI，无需重新输入 URL

场景: 心跳保活
  测试:
    过滤: test_heartbeat_maintains_registration
    层级: 集成
  假设 shadow client 已注册
  当 shadow client 定期发送心跳（默认 30 秒）
  那么 relay 维持注册状态，心跳停止 60 秒后 relay 注销该条目

场景: 心跳超时注销
  测试:
    过滤: test_heartbeat_timeout_deregisters
    层级: 集成
  假设 shadow client 已注册但心跳停止超过 60 秒
  当 relay 检测到超时
  那么 从路由表删除该条目，浏览器请求返回 404

<!-- 来源: shadow-235-daemon-mode -->

### Rule: multi-shadow — 多实例

场景: 多 shadow client 同时注册
  测试:
    过滤: test_multiple_clients_register
    层级: 集成
  假设 N 个 shadow daemon client 同时连接 relay
  当 各自完成注册
  那么 relay 维护 N 条独立隧道，内存路由表有 N 个条目，互不影响

场景: 浏览器请求路由到正确实例
  测试:
    过滤: test_request_routed_to_correct_client
    层级: 集成
  假设 存在 shadow A（ID=a3f7）和 shadow B（ID=b8c1）
  当 浏览器请求 /a3f7/...
  那么 流量路由到 shadow A 的隧道，shadow B 收不到任何数据

场景: 未知 ID 返回 404
  测试:
    过滤: test_unknown_id_returns_404
    层级: 集成
  假设 内存路由表中没有 ID=deadbeef
  当 浏览器请求 /deadbeef/...
  那么 relay 返回 404，不建立隧道

场景: 一个 shadow client 支撑多浏览器连接
  测试:
    过滤: test_one_client_multiple_browsers
    层级: 集成
  假设 shadow A 已注册，三个浏览器同时请求 /a3f7/...
  当 relay 处理请求
  那么 三条连接各自独立，shadow A 同时服务所有浏览器，互不影响

<!-- 来源: shadow-235-daemon-mode -->

### Rule: local-forward — 本地端口转发

场景: 隧道流量转发到本地 shadow-server
  测试:
    过滤: test_tunnel_forwards_to_local_server
    层级: 集成
  假设 shadow daemon client 已注册，本地 shadow-server 监听 127.0.0.1:8081
  当 浏览器经 relay 发送 HTTP 请求到 shadow client 的隧道
  那么 shadow client 把请求转发到 127.0.0.1:8081，响应经原路返回浏览器

场景: shadow-server 不需要改动
  测试:
    过滤: test_shadow_server_unchanged
    层级: 守卫
  当 检查 shadow-server 的源码
  那么 shadow-server 没有任何与 daemon/隧道相关的改动，daemon 对 shadow-server 完全透明

场景: WebSocket 流量透传
  测试:
    过滤: test_websocket_passthrough
    层级: 集成
  假设 浏览器通过隧道发起 WebSocket 连接到 shadow-server 的 /ws 端点
  当 双向数据流动
  那么 WebSocket 帧完整透传，shadow-server 正常处理，隧道层不理解 WS 协议

场景: 本地 shadow-server 不可用时明确报错
  测试:
    过滤: test_local_server_down_reports_error
    层级: 集成
  假设 shadow daemon client 已注册但本地 shadow-server 未运行
  当 浏览器请求到达
  那么 shadow client 返回 502 Bad Gateway，浏览器收到明确错误而不是连接挂起

<!-- 来源: shadow-235-daemon-mode -->

### Rule: relay-bind — 端口绑定

场景: 两端口绑定成功
  测试:
    过滤: test_two_ports_bound
    层级: 集成
  假设 relay 启动参数为 --bind 0.0.0.0:7000,0.0.0.0:8080
  当 relay 启动
  那么 7000 和 8080 都处于监听状态

场景: 端口被占用时报错
  测试:
    过滤: test_port_conflict_reports_error
    层级: 单元
  假设 7000 端口已被其他进程占用
  当 relay 启动
  那么 返回明确的绑定错误并拒绝启动

场景: 非双端口绑定被拒绝
  测试:
    过滤: test_bind_requires_exactly_two_ports
    层级: 单元
  假设 --bind 只指定一个端口或三个端口
  当 relay 解析参数
  那么 返回显式错误，拒绝启动

<!-- 来源: shadow-235-daemon-mode -->

### Rule: relay-concurrency — 并发上限

场景: 注册连接数上限
  测试:
    过滤: test_max_registrations_enforced
    层级: 集成
  假设 relay 配置了最大注册数（默认 100）
  当 第 101 个 shadow client 尝试注册
  那么 relay 拒绝注册并返回明确错误

场景: 单 shadow 浏览器连接数上限
  测试:
    过滤: test_max_browsers_per_client_enforced
    层级: 集成
  假设 relay 配置了单 shadow 最大浏览器连接数（默认 10）
  当 第 11 个浏览器请求同一 ID
  那么 relay 返回 503 Service Unavailable

<!-- 来源: shadow-235-daemon-mode -->

### Rule: cli-face — CLI 面

场景: daemon 子命令注册
  测试:
    过滤: test_daemon_subcommand_registered
    层级: 单元
  当 运行 `shadow daemon --help`
  那么 输出包含 client 和 relay 两个子命令

场景: client 参数解析
  测试:
    过滤: test_client_args_parsed
    层级: 单元
  当 运行 `shadow daemon client --relay 1.2.3.4:7000 --local-port 8081`
  那么 参数被正确解析，relay 地址和本地端口生效

场景: relay 参数解析
  测试:
    过滤: test_relay_args_parsed
    层级: 单元
  当 运行 `shadow daemon relay --bind 0.0.0.0:7000,0.0.0.0:8080 --allow /etc/shadow/relay.allow`
  那么 参数被正确解析，绑定地址和许可名单路径生效

场景: client 缺少 relay 参数时报错
  测试:
    过滤: test_client_missing_relay_arg
    层级: 单元
  当 运行 `shadow daemon client`（无 --relay）
  那么 返回明确错误并退出

<!-- 来源: shadow-235-daemon-mode -->

### Rule: daemon-config — 配置

场景: shadow.toml [daemon] 段解析
  测试:
    过滤: test_daemon_config_section
    层级: 单元
  假设 shadow.toml 包含 [daemon] 段
  当 shadow daemon client 启动
  那么 relay_addr 和 local_port 从配置读取，CLI 参数覆盖配置值

场景: daemon 配置安全键化
  测试:
    过滤: test_daemon_config_security_key
    层级: 守卫
  当 检查 shadow-config 安全键列表
  那么 [daemon] 段全部键都在安全键列表中，项目层 shadow.toml 写 [daemon] 会被剥离

<!-- 来源: shadow-235-daemon-mode -->

### Rule: daemon-errors — 错误处理

场景: relay 地址不可达时报错
  测试:
    过滤: test_relay_unreachable_error
    层级: 集成
  假设 shadow client 配置了错误的 relay 地址
  当 shadow client 尝试连接
  那么 返回明确的连接错误，指数退避重试，不静默退出

场景: 注册被拒绝后指数退避
  测试:
    过滤: test_register_rejected_backoff
    层级: 集成
  假设 shadow client 的公钥不在 relay.allow 中
  当 relay 拒绝注册
  那么 shadow client 指数退避重试（1s, 2s, 4s, ... 最大 60s），同时终端输出提示信息告知运营者需要将公钥加入许可名单

场景: 隧道意外断开不导致进程退出
  测试:
    过滤: test_tunnel_drop_does_not_exit
    层级: 集成
  假设 shadow client 运行中隧道断开
  当 断开发生
  那么 shadow client 进程不退出，自动重连

<!-- 来源: shadow-235-daemon-mode -->
