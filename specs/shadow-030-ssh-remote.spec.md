spec: task
name: "shadow-030-ssh-remote"
inherits: project
tags: [m4, ssh, remote]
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
