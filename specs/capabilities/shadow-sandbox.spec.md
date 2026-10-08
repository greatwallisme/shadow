spec: capability
name: "shadow-sandbox"
tags: [capability]
---

## 意图

Linux 沙箱的长寿命行为真相库（M2 手工迁移，由 001-034 能力规则逐字搬运积累）。

## 完成条件

<!-- 来源: shadow-032-linux-sandbox -->
### Rule: sandbox-enforce — 强制

场景: 沙箱内越权访问被拒（critical）
  标签: critical
  测试:
    过滤: test_sandbox_escape_rejected
    层级: 集成
  假设 沙箱已启用
  当 工具进程尝试读写沙箱外路径
  那么 调用被拒绝且不越界（`sandbox_boundary` 立场）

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

场景: exec 挂载注入面——按次声明额外挂载（2026-09-24 评审修订新增）
  测试:
    过滤: test_sandbox_exec_with_extra_mounts
    层级: 单元
  当 以 `exec_with_mounts` 声明额外 rw 与 ro 目录后执行命令
  那么 生效命令参数包含对应挂载项（bwrap --bind/--ro-bind、容器挂载参数
  同形），声明目录在沙箱内按声明读写性可达

场景: 无额外挂载时执行形状不变（2026-09-24 评审修订新增）
  测试:
    过滤: test_sandbox_exec_without_extra_mounts_unchanged
    层级: 单元
  当 不声明任何额外目录调用 exec_with_mounts
  那么 生效命令参数与既有 exec 完全一致（no-op 语义，三实现同判）

场景: 相对路径额外挂载被拒绝（2026-09-24 评审修订新增）
  测试:
    过滤: test_sandbox_extra_mount_rejects_relative_path
    层级: 单元
  当 exec_with_mounts 声明含相对路径的额外目录
  那么 返回显式错误且不执行命令（绝对性校验与构造期同规）

<!-- 来源: shadow-032-linux-sandbox -->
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
    过滤: test_no_approve_intercepts_ask
    层级: 单元
  假设 配置允许批准
  当 以 `--no-approve` 启动
  那么 强制无批准模式且拦截需批准的调用

- [032 修订 2026-10-06 批4a SB-2] `--no-approve` 判定单源归真：sandbox 侧
  `SandboxConfig.no_approve` 字段与 bool 版 `apply_no_approve` 副本退役（生产
  零消费），判定唯一真源=shadow-execpolicy typed 面（`apply_no_approve` over
  `PermissionVerdict`，`evaluate` 经 `set_no_approve` 施加）；场景改绑 execpolicy
  真源测试 `test_no_approve_intercepts_ask`。
