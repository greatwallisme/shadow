spec: task
name: "shadow-032-linux-sandbox"
inherits: project
tags: [m4, sandbox, security]
depends: [shadow-007-permission-model, shadow-006-tool-system]
estimate: 6d
satisfies: [REQ-SHADOW-010]
---
## 意图

实现可配置沙箱（Linux 先行）：默认本地子进程直连，企业 / 远程场景可启用 bwrap / 容器 / seccomp 隔离。
沙箱即边界：不提供「看似安全实则依赖宿主」的半沙箱。

## 已定决策

- 可配置：默认本地子进程直连（`local_direct`，性能优先）；企业 / 远程场景可启用沙箱
- Linux 落地：`bwrap` / 容器 / `seccomp`
- 工具执行隔离路由：(a) 整个进程置于隔离环境；(b) host 进程 + 工具执行路由到隔离环境
- 沙箱即边界立场（`sandbox_boundary`）：不提供依赖宿主的部分沙箱
- `--approve` / `--no-approve` 一次性信任覆盖标志
- 沙箱初始化失败必须显式报错（`init_error`），不静默降级为不安全模式

## 边界

### 允许修改
- crates/shadow-sandbox/**

### 禁止做
- 不提供「看似安全实则依赖宿主」的部分沙箱
- 不静默降级沙箱为本地直连
- 不在启用沙箱时绕过工具执行隔离

## 完成条件

### Rule: sandbox-enforce — 强制

场景: 沙箱内越权访问被拒（critical）
  标签: critical
  测试:
    过滤: test_sandbox_escape_rejected
    层级: 集成
  假设 沙箱已启用
  当 工具进程尝试访问沙箱外路径
  那么 访问被拒绝且不越界（`sandbox_boundary` 立场）

场景: 默认本地直连
  测试:
    过滤: test_default_local_direct
    层级: 单元
  假设 未启用沙箱
  当 工具执行
  那么 走本地子进程直连（`local_direct`，性能优先）

场景: 工具路由到隔离环境
  测试:
    过滤: test_tool_routed_to_isolation
    层级: 集成
  假设 启用工具路由隔离
  当 工具执行
  那么 执行发生在隔离环境（容器 / micro-VM）

### Rule: sandbox-config — 配置

场景: 启用 / 禁用开关
  测试:
    过滤: test_sandbox_toggle
    层级: 单元
  假设 切换沙箱配置
  当 重载
  那么 启用时隔离生效，禁用时本地直连

场景: 初始化失败显式报错
  测试:
    过滤: test_sandbox_init_failure
    层级: 单元
  假设 `bwrap` 或容器不可用
  当 初始化沙箱
  那么 返回 `init_error` 显式错误且不静默降级

场景: --no-approve 强制
  测试:
    过滤: test_no_approve_flag
    层级: 单元
  假设 配置允许批准
  当 以 `--no-approve` 启动
  那么 强制无批准模式且拦截需批准的调用

## 排除范围

- macOS / Windows 沙箱强化（roadmap）
- 权限决策管线（合约 007）
