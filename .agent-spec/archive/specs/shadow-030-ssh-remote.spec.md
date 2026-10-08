spec: task
name: "shadow-030-ssh-remote"
inherits: project
tags: [m4, ssh, remote, done]
depends: [shadow-002-core-loop]
estimate: 5d
satisfies: [REQ-SHADOW-016]
---
## 意图

实现内建 SSH 客户端：远端零安装执行命令与读写文件。SSH 使用系统密钥 / agent 转发，不落盘口令。

## 已定决策

- 内建 SSH 客户端，连远端主机执行命令 / 读写文件，远端零安装
- 认证：系统密钥 / agent 转发，不落盘口令
- 命令经工具系统执行并复用结果预算与审计管线（`tool_result`）
- 错误（连接失败 / 认证失败 / 超时）进入会话事件流

## 边界

### 允许修改
- crates/shadow-ssh/**

### 禁止做
- 不在磁盘落盘 SSH 口令
- 不把远端命令绕过权限审批
- 不硬编码平台特定 SSH 实现
- [2026-10-05 批3修订 ssh SS-6/SS-N3] `write_file` 全调用（stdin 写+远端排水）受
  单一 deadline 界定（WRITE_DEADLINE，现值同 exec 2min）：写任务同跑该 deadline、
  join 后无条件 abort，且写任务经 abort-on-drop guard 包裹——调用方 future 被丢弃
  （orchestrator 超时/会话取消）时写任务同样被摘除，最坏耗时<=1×deadline 且写任务
  任何退出路径都不越界存活；判别测试=短 deadline 注入下 Stalling mock 携 deadline
  错误面在秒级内返回（<2s 断言，旧无界 join 需 2min）

- [2026-10-05 批3c修订 ssh SS-N4/SS-N8（第三方复审）] exec/read/write 内层期限可配置：
  `SshSession::exec_bounded/read_file_bounded/write_file_bounded` 携 per-call `deadline`（缺省仍为
  2min EXEC_TIMEOUT/WRITE_DEADLINE），trait 面同步携参、ssh 工具装配点以 `ctx.timeout` 注入（原内层恒
  2min 常量使大于 2min 的合法工具超时被静默截断）；连接面补 keepalive 配置（`[ssh] keepalive_secs`
  配置键→`SshEndpoint`/`SshConnectOptions` keepalive interval，缺省不启用=现状）——长空闲会话不再被
  中间设备静默断

## 完成条件

### Rule: ssh-exec — 执行

场景: 远端零安装执行（critical）
  标签: critical
  测试:
    过滤: test_remote_zero_install_exec
    层级: 集成
  假设 一台可 SSH 且未安装 shadow 的主机
  当 执行远端命令
  那么 命令成功执行且返回输出（复用 `tool_result` 预算与审计管线）

场景: 远端读写
  测试:
    过滤: test_remote_read_write
    层级: 集成
  假设 已连接远端
  当 读一个远端文件并写文件回传
  那么 内容一致

场景: 连接选项 keepalive 接线
  测试:
    过滤: test_ssh_connect_options_keepalive_plumbed
    层级: 集成
  假设 SshConnectOptions 携带 keepalive interval/max
  当 构建客户端连接配置
  那么 keepalive 字段落进底层配置（缺省选项不启用，行为同现状）

### Rule: ssh-safe — 安全

场景: 密钥与 agent 转发
  测试:
    过滤: test_key_agent_forwarding
    层级: 集成
  假设 配置系统密钥 / agent
  当 连接远端
  那么 认证成功且无需口令

场景: 连接失败错误
  测试:
    过滤: test_ssh_connect_failure
    层级: 单元
  假设 主机不可达或认证失败
  当 连接
  那么 返回明确错误且错误进入会话事件流

场景: 口令不落盘
  测试:
    过滤: test_password_not_persisted
    层级: 单元
  假设 一次 SSH 会话
  当 检查磁盘与会话日志
  那么 不存在口令明文
