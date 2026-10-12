spec: capability
name: "shadow-ssh"
tags: [capability]
satisfies: [REQ-SHADOW-016-SSH, REQ-SHADOW-040-SSH]
---

## 意图

内置 SSH 客户端的长寿命行为真相库（M2 手工迁移，由 001-034 能力规则逐字搬运积累）。

## 完成条件

<!-- 来源: shadow-030-ssh-remote -->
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

<!-- 来源: shadow-030-ssh-remote -->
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

<!-- 来源: REQ-SHADOW-040-SSH -->
### Rule: ssh-hosts-profile — 端点段与 password 认证的 vault 引用

场景: 端点段解析三键
  测试:
    过滤: test_ssh_hosts_profile_parses
    层级: 单元
    包: shadow-cli
  假设 `[ssh]` 段配置 host/user/port
  当 解析端点档
  Then 三键就位且缺 host 以分类错误拒绝（输出：解析面两态可观测）

场景: password 引用认证连接
  测试:
    过滤: test_ssh_password_auth_via_vault_reference
    层级: 单元
    包: shadow-ssh
  假设 本地 mock sshd 接受口令 P 且端点 password 为指向存 P 条目的引用
  当 发起连接
  Then 认证成功且连接可执行命令（输出：认证成功面可观测）

场景: 明文 password 装载期双面拒绝
  测试:
    过滤: test_ssh_password_plaintext_rejected_at_parse
    层级: 单元
    包: shadow-cli
  假设 端点 password 配置为明文字符串
  当 项目层与受信层分别装载
  Then 项目层安全键剥除且 violation 记档零值装载、受信层解析面分类错误拒绝，两臂文案均不含该明文（输出：剥除面与错误类两态可观测）

场景: 认证失败观测面零材料
  测试:
    过滤: test_ssh_auth_failure_surfaces_no_material
    层级: 单元
    包: shadow-ssh
  假设 mock sshd 拒绝该口令
  当 连接失败
  Then 错误消息不含 password 值与引用解析值（输出：错误行可扫描）
