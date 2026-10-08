spec: task
name: "shadow-032-linux-sandbox"
inherits: project
tags: [m4, sandbox, security, done]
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
- **exec 挂载注入面（2026-09-24 评审修订新增，用户定夺 D-1=a）**：SandboxGate
  增按次声明额外挂载的执行入口（`exec_with_mounts`：调用方传入额外 rw/ro
  目录清单），三实现统一支持——`local_direct` 直通 no-op、`bwrap` 追加
  `--bind`/`--ro-bind`、容器模式追加对应挂载参数；路径必须绝对（沿用既有
  校验）。消费者 = core 的记忆子代理沙箱包装（StoreExemptSandbox）：以该
  入口注入 store(rw) + 转写目录(ro)，使 gate 放行的 bash 面（只读管线 +
  store 内 `.md` rm，合约 160）在沙箱开启时与直连面同形可达——原「exec
  因子代理无 bash 而不可达故不豁免」的前提随 160 的 2026-09-23 bash 入表
  修订退役
<!-- lint-ack: decision-coverage — 由 exec 挂载注入面三场景（按次注入/无额外挂载不变/相对路径拒绝）覆盖 -->
- **bwrap 默认系统目录只读挂载（2026-10-07 批4d 修订，第三方复审 SB-3，用户定夺=实现+样例双修）**：
  bwrap 组装在配置挂载之外恒定追加最小系统目录集的 `--ro-bind`（/usr /bin /sbin /lib
  及 /lib64 存在者，存在性过滤与配置挂载同纪律）——原组装只挂 workspace/config，按样例
  启用 bubblewrap 后工具二进制在 jail 内不可达（`bwrap: execvp ls: No such file or
  directory` 形），样例与实现互相矛盾；容器模式不在此列（镜像自带用户空间）。只读：
  宿主系统目录在 jail 内不可变写，不放宽 sandbox_boundary 立场。样例文件 bwrap 段
  随本修订补「为何需要默认挂载」说明。由判别测试钉定（关掉默认挂载臂则系统目录不可达）。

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

## 排除范围

- macOS / Windows 沙箱强化（roadmap）
- 权限决策管线（合约 007）
