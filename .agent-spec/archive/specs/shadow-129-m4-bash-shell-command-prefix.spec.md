spec: task
name: "shadow-129-m4-bash-shell-command-prefix"
inherits: project
tags: [m4, feature, pending, tools, bash, config, security-key, done]
depends:
  - shadow-006-tool-system
  - shadow-007-permission-model
  - shadow-008-config-layer
satisfies: [REQ-SHADOW-019]
estimate: 1d
---

## 意图

补齐 PRD §6.7 bash `shell_command_prefix` 遗留功能（根 CLAUDE.md「遗留 pending」项之一）。bash 工具
执行某条命令时，把配置的前缀与该命令以换行拼接为**同一 `sh -c` 输入**，从而保留 shell 环境
（aliases/env），对齐 pi `createBashTool` 的 `BashToolOptions.commandPrefix`（pi bash.ts:37,63：
`${options.commandPrefix}\n${command}`）。

现状：`BashTool` / `local_shell` 直接 `sh -c <command>`（tooling/mod.rs:837,908），无前缀机制；
`shell_command_prefix` 在 `crates/` 中零实现（PRD 遗留）。

## 已定决策

- **拼接语义（对齐 pi）**：`prefix` 与命令以 `"{prefix}\n{command}"` 拼接为 `sh -c` 的输入；`prefix`
  **原样进入 shell，不做 shell 转义、不加引号包裹**（转义会让 operator 写的 shell 语法失效，与 pi
  一致）。`prefix` 默认空字符串——无配置时行为与现状完全一致（零回归）。
- **配置来源**：`shadow.toml` 新增引擎配置段（对表 [ssh] 段手法；键形如 `tools.bash.command_prefix`，
  具体键名在实现时定形并于文档/守卫单源）。**配置文件是注入面（contract 033）**：命令前缀是可执行
  shell 代码，项目层（仓库内 shadow.toml）若可设置等于向 bash 工具注入任意 shell——故
  `tools.bash.command_prefix` 必须列为安全敏感键。
- **安全键（防半完成）**：`SecurityKeyPolicy` 新增 variant（`BashCommandPrefix`）并把该键分类为安全
  敏感——仅 global/env/信任层可设，项目层覆盖被拒（对齐 `sandbox.force`/`permissions.mode` 手法）。
  （覆盖：`test_bash_command_prefix_security_key`）
- **注入点（单点装配）**：前缀在 bash 工具执行路径、命令经 `sh -c` 提交**之前**拼接；装配点落在
  `builtin_registry` 构造链或等价单点（121 装配纪律：不可每调用重读/多份互不一致的拼接代码）。
  只影响 bash 工具，read/edit/write 等其他工具不受影响。
- **权限/启发式边界**：execpolicy 危险命令启发式（§12.1）与审批**只对模型提交的 `command`
  （拼接前）**生效并展示；`prefix` 是 operator 受信任配置，不参与启发式分类、不逐条审批——
  启发式不被 prefix 污染，权限决策针对模型实际提交的命令。拼接发生在权限门之后。
  （覆盖：`test_bash_command_prefix_permission_scope`）
- **沙箱一致**：拼接后的整体命令仍受沙箱（contract 032）约束——沙箱内执行的就是拼接后的 shell
  输入；prefix 内想做的事（如读 `~/.bashrc`）在沙箱边界内同样受限，**不绕过沙箱**。
  （覆盖：`test_bash_command_prefix_sandbox_boundary`）
- **输出面不变**：`local_shell` 既有的输出收集（capped collector）、sanitize 与退出语义对拼接后
  命令原样适用——本合约只改输入拼接，不改输出管道（122/126/127 家族行为不变）。
- **测试形状纪律**：前缀拼接必须经**真实 shell 执行**实证（prefix 设 env/alias → 命令 echo 该值
  断言输出），而非仅字符串 grep 断言拼接结果（测试形状≠生产形状：拼接要跑出来才算数）。

## 边界

### 允许修改
- crates/shadow-core/src/tooling/mod.rs（BashTool / `local_shell` 前缀拼接点 + 测试）
- crates/shadow-core/src/tools/mod.rs（装配点/`ToolContext`，仅当注入点落于此；保持 008 单源）
- crates/shadow-execpolicy/src/security.rs（`SecurityKey::BashCommandPrefix` 分类，单源白名单）
- crates/shadow-config/*（若键解析/信任门禁接线在此；不变更 config 安全键单源）
- knowledge/requirements/req-shadow-019.md、specs/shadow-129-*.spec.md（本合约自身）
- 相应测试文件（tooling 内联 `mod tests` 或集成测试 crate）

### 禁止做
- 不允许 `prefix` 默认非空——无配置必须与现状行为一致（零回归纪律）
- 不允许对 `prefix` 做 shell 转义或引号包裹（原样拼接，转义使 operator shell 语法失效）
- 不允许在权限门/启发式**之前**拼接——启发式与审批必须只针对模型 command
- 不允许 `tools.bash.command_prefix` 被项目层覆盖（安全敏感键；项目仓库不得注入 shell 代码）
- 不允许前缀只经字符串 grep 验证（必须真实执行实证——测试形状≠生产形状）
- 不允许 `prefix` 绕过沙箱边界（拼接后整体仍受 contract 032 约束）
- 不允许影响除 bash 外的任何工具（read/edit/write 等行为不变）

## 完成条件

### Rule: prefix-prepended — 配置前缀后命令拼接执行
场景: 前缀保留 shell 环境（真实执行实证）
  测试:
    过滤: test_bash_command_prefix_sources_env
    层级: 单元
  假设 `tools.bash.command_prefix` = `. /tmp/prefix_rc && export SHADOW_PREFIX=1`（prefix_rc 含 alias/env）
  当 bash 工具执行 `echo "$SHADOW_PREFIX"` 且 sandbox 为 LocalDirect
  那么 输出含 `1`（prefix 真实进入 shell 执行——非拼接字符串断言，是 shell 内环境实证）
  并且 拼接形态为 `{prefix}\n{command}` 同一 `sh -c` 输入（无转义包裹）

场景: 无配置零回归
  测试:
    过滤: test_bash_no_prefix_default
    层级: 单元
  假设 未配置 `tools.bash.command_prefix`
  当 bash 工具执行命令
  那么 命令原样执行（prefix 默认空；既有 bash 场景原样通过）

### Rule: prefix-trusted-not-classified — 前缀不参与用户命令启发式分类
场景: 启发式仅对模型命令
  测试:
    过滤: test_bash_command_prefix_permission_scope
    层级: 单元
  假设 模型 command 含危险关键词、prefix 为普通环境加载语句
  当 权限门评估该次 bash 调用
  那么 判定（allow/deny/ask）仅基于模型 command——prefix 不放大也不掩盖 command 的分类
      （启发式输入 = 拼接前的 command）

### Rule: security-key — 前缀键安全敏感（项目层不可覆盖）
场景: 项目层覆盖被拒
  测试:
    过滤: test_bash_command_prefix_is_security_key
    层级: 单元
  假设 项目层 shadow.toml 设置 `tools.bash.command_prefix`
  当 合并配置层
  那么 该覆盖被拒（`SecurityKey::BashCommandPrefix` 分类生效；仓库内 shadow.toml 不得向
      bash 工具注入 shell 代码，contract 033 注入面）

### Rule: sandbox-consistent — 拼接后整体受沙箱约束
场景: 沙箱内前缀受限
  测试:
    过滤: test_bash_command_prefix_sandbox_boundary
    层级: 集成
  假设 沙箱启用（Bubblewrap）且前缀尝试读取沙箱外路径（如 `/etc/shadow`）
  当 bash 工具执行
  那么 该读取失败（prefix 不绕过 contract 032 边界；沙箱执行拼接后整体命令）

### Rule: output-surface-unchanged — 拼接不改输出管道
场景: 拼接后输出面回归护栏
  测试:
    过滤: test_bash_command_prefix_output_surface
    层级: 单元
  假设 配置前缀使 bash 工具输出超 cap（或含未清洗的外部内容）
  当 bash 工具执行
  那么 截断 marker / sanitize / 退出码语义与无前缀完全一致（contract 122/126/127/033 输出
      家族行为不变——本合约只改输入拼接，不改输出管道）
