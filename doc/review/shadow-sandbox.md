# 审核报告：shadow-sandbox

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-09-29 |
| 审核方式 | 静态审查（逐行读 `src/lib.rs` 737 行 + `tests/sandbox.rs` 1091 行；全仓 grep 接线点与配置面；与合约 032 及 043/122/126/127/128/133/160/205 对照；**未跑编译/测试**——遵守只读约定） |
| crate 规模 | 1828 LOC（`src/lib.rs` 737〔生产 ~700 + 内联测试〕+ `tests/sandbox.rs` 1091） |
| 依赖位置 | `serde`/`serde_json`/`thiserror`/`tokio`/`tracing`/`futures` + `shadow-core`（复用 `tooling::{collect_child_output, spawn_child_capped, strip_session_env, drain_deadline, reap_reserve}` 与 `tools::SandboxGate` 抽象）+ `libc`（unix，RAII 组杀）。被 `shadow-cli`（`sandbox_gate`，4 入口）消费；`SandboxGate` trait 定义在 `shadow-core` |
| 合约 | 主：`specs/shadow-032-linux-sandbox.spec.md`；关联 043/122/126/127/128/133/205 |
| 审核范围 | `crates/shadow-sandbox/**`、`shadow-cli/src/lib.rs::sandbox_gate` 与 4 入口接线（`run`/`rpc`/`serve`/`interactive`）、`shadow-core/src/tooling`（`checked_path`/`resolve_for_boundary`/`local_shell` 共享面）、`shadow-core/src/subagent`（沙箱继承） |

## 结论

沙箱**核心执行路径**质量高：三模式（`LocalDirect`/`Bubblewrap`/`Container`）的 `wrap_command` 构造正确；`init` 失败显式、**绝不静默降级**（`Error::Init`）；`check_path` 先 `lexically_normalize` 再判 `starts_with`（`../` 逃逸被拒，043）；RAII `ProcessGroupGuard` 用 `libc::kill(-pgid)` 组杀进程树（126/128 F8，无 subprocess、可在 executor drop）、且 `disarm` 只在自然结束；`exec_with_mounts` 的绝对路径前置校验与构造期同规；复用 core 的 capped collector / strip 单源而非自建。测试是**真实执行**（bwrap 真起 jail 读 `/etc/hostname` 断言失败、容器真查 runtime），按宿主能力分支、非纯构造断言。

问题集中在**几个死面/文档与配置落地**：

- `sandbox.force` 安全键的访问器 `Config::sandbox_force()` **全仓零消费者**——「强制沙箱」语义未实现。
- `SandboxConfig.no_approve` 字段与 `shadow_sandbox::apply_no_approve(bool, bool)` **全仓零消费者**，且与 `shadow-execpolicy` 的带类型 `apply_no_approve(PermissionVerdict, NoApprove)` 是同一语义的**第二份实现**；032 的「`--no-approve` 强制」场景只测了这个死副本。
- 按 `shadow.toml.example` 启用 `bubblewrap`（只列 workspace）会得到一个**连 `sh`/`ls` 都不存在的 jail**（bwrap 不默认挂 `/usr` 等），产品无系统目录默认挂载、无提示；测试用 `system_readonly_mounts()` 自行兜底，掩盖了文档配置的不可用性。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| SB-1 | P3 | `sandbox.force` 安全键无消费者：`Config::sandbox_force()` 全仓仅定义，无任何读取点，「强制沙箱」语义未落地 | `shadow-config/src/lib.rs:372-376`；全仓 `rg sandbox_force` 仅 1 命中 |
| SB-2 | P3 | `no_approve` 字段与 `apply_no_approve(bool,bool)` 零消费者，且与 `shadow-execpolicy::apply_no_approve` 双实现；032 的 `--no-approve` 场景测的是死副本 | `src/lib.rs:50,60,650-657`；`shadow-execpolicy/src/model.rs:60` |
| SB-3 | P3 | 按示例配置启用 bubblewrap 得到「工具二进制不可达」的 jail（不默认挂 `/usr`/`/lib`）；无默认系统只读挂载、无文档提示，测试用 `system_readonly_mounts()` 兜底 | `src/lib.rs:196-231`；`shadow.toml.example:111-124`；`tests/sandbox.rs:17-25` |
| SB-4 | P4 | `CLAUDE.md` 称「全入口接线：… SDK（`gated_context` 附 SandboxGate）」与实现不符——SDK 的 `gated_context` 不挂沙箱（自认由嵌入方 `with_sandbox`） | `crates/shadow-sandbox/CLAUDE.md` vs `shadow-sdk/src/lib.rs:37-45`（另见 `shadow-sdk.md` SD-9） |
| SB-5 | P4 | 测试 fallback `SandboxForTest::check` 用裸 `path.starts_with(root)`，未走生产的 `lexically_normalize`——bwrap 缺失时该分支测不出 `..` 逃逸 | `tests/sandbox.rs:172-186` |

## 详细发现

### SB-1（P3）`sandbox.force` 安全键无消费者

`shadow-execpolicy` 把 `sandbox.force` 列为安全键（`SecurityKey::SandboxForce`，项目层不可设置），`shadow-config` 也提供访问器：

```rust
/// The `sandbox.force` flag (RCE-risk key, never set by the project layer).
#[must_use]
pub fn sandbox_force(&self) -> bool { self.get_bool("sandbox.force").unwrap_or_default() }
```

但全仓 `rg sandbox_force` **只有这一处定义**，无任何读取点：`sandbox_gate`（`shadow-cli/src/lib.rs:646-687`）只读 `sandbox_enabled`/`mode`/`writable`/`readonly`/`image`，从不读 `force`。「强制沙箱」的预期语义（例如 remote/企业场景强制隔离、禁止 local_direct）**未实现**，键只被当作「项目层不可覆盖」的占位。

**建议**：要么在 `sandbox_gate`（或入口）消费 `sandbox_force()`——例如 `force=true` 时即便 `enabled=false` 也拒绝 local_direct / 拒绝运行，要么把该键与访问器如实从安全键清单与配置样例中撤下，不留「安全键但无作用」。

### SB-2（P3）`no_approve` 字段与 `apply_no_approve` 死副本

`SandboxConfig` 带 `no_approve: bool`（`lib.rs:50`，默认 `bool::default()`），`shadow-cli::sandbox_gate` 构造时**恒传 `bool::default()`（即 false）**（`shadow-cli/src/lib.rs:679`），且沙箱内部**从不解引用该字段**。配套的

```rust
pub fn apply_no_approve(ask_decision: bool, no_approve: bool) -> bool { … }
```

（`lib.rs:650-657`）在全仓也**零消费者**。真正的 `--no-approve` 覆盖在 `shadow-execpolicy::model::apply_no_approve(verdict, NoApprove)`（`model.rs:60`）实现，并被 `PermissionModel::decide`（`model.rs:204`）消费——两处是**同一语义的双实现**，符合仓库「单源纪律」的反面。

而 spec 032 的 Rule sandbox-config 场景「`--no-approve` 强制」绑定的 `test_no_approve_flag`（`tests/sandbox.rs:334-343`）恰恰只断言这个**沙箱侧死副本**，与生产实际生效的 execpolicy 覆盖无关。

**建议**：删除 `SandboxConfig.no_approve` 与 `shadow_sandbox::apply_no_approve`（或标注预留），把 032 该场景的绑定改到 execpolicy 的真实覆盖测试；如确需沙箱层感知 no-approve，则改为消费 execpolicy 的单源结果。

### SB-3（P3）bubblewrap 按示例配置不可用（工具二进制不可达）

`wrap_command_with_mounts` 的 Bubblewrap 分支（`lib.rs:196-231`）只挂：`--proc /proc`、`--dev /dev`、`--tmpfs /tmp`，加上配置的 `writable`/`readonly` 与按次 extra。**不提供任何系统目录默认挂载**（`/usr`、`/lib`、`/lib64`…），也不 bind `/`。bwrap 在这种命名空间里根是空的，于是连被托管的命令自身（`sh`/`ls`/`cargo`，位于 `/usr/bin`）在内都不存在——jail 内一切命令都会「command not found」。

`shadow.toml.example:111-124` 的引导只写：

```
# mode = "bubblewrap"
# writable = ["/home/me/code/my-project"]
# readonly = ["/opt/datasets"]
```

**没有**提示必须再挂系统目录，也没有产品侧默认。测试自己承认这一点：`system_readonly_mounts()`（`tests/sandbox.rs:17-25`）显式把 `/usr`、`/lib`、`/lib64` 只读挂进 jail，「so the jailed command itself resolves」；即**文档路径下的配置无法跑通测试里的真实执行**。

这不算「半沙箱」（内核命名空间边界是真的），但使 bubblewrap 模式在文档指引下**事实上不可用**，操作者需靠 bwrap 经验自行补挂。

**建议**：为隔离模式提供一组默认只读系统挂载（或由 CLI 在 `bubblewrap` 模式下自动补齐 `/usr`/`/lib`/`/lib64` 等），并在 `shadow.toml.example` 明确写出「工具二进制所在目录也要挂载」；至少当 `readonly` 为空时给一条启动告警。

### SB-4（P4）CLAUDE.md 的「SDK 入口附 SandboxGate」与实现不符

`crates/shadow-sandbox/CLAUDE.md` 边界段写「全入口接线：CLI、SDK（`gated_context` 附 SandboxGate）、subagent（继承父会话沙箱配置）」。实测：

- CLI 4 入口（`run`/`rpc`/`serve`/`interactive`）经 `sandbox_gate` 接线 ✔；
- subagent 继承 ✔（`shadow-core/src/subagent/mod.rs:517` `child_context.sandbox.clone_from(&self.context.sandbox)`）；
- **SDK ✘**：`shadow-sdk::gated_context_with_model` / `gated_context`（`shadow-sdk/src/lib.rs:37-45`）只挂 `PolicyGate`，`ToolContext.sandbox` 保持 `None`，其 doc 自认「Sandbox routing is attached by the embedder through `with_sandbox`」。

即该行把「权限管道」与「沙箱门」混为一谈。与 `shadow-sdk.md` SD-9 同源，此处登记为 sandbox 侧文档归真项。

### SB-5（P4）测试 fallback 的边界镜像弱于生产

`test_sandbox_escape_rejected` 在宿主无 bwrap 时走 `sandbox_boundary_without_init` → `SandboxForTest::check`（`tests/sandbox.rs:172-186`），其判定是裸 `path.starts_with(root)`，**没有**生产 `check_path` 的 `lexically_normalize`。因此该 fallback 分支无法证伪 `sub/../../etc` 一类词法逃逸——它是生产的**弱镜像**，会让「无 bwrap 环境」下的逃逸断言名不副实（本机有 bwrap 时不会走到这里，掩盖了镜像偏差）。

**建议**：让 `SandboxForTest` 复用 `Sandbox::check_path`（或将 `lexically_normalize` 的语义镜像进去），使 fallback 与生产同强。

## 无问题面（审读确认）

- **不静默降级**：`init` 对 `Bubblewrap`（bwrap 缺失 / 相对挂载）与 `Container`（缺 image / 空 image / 无 runtime）一律返回 `Error::Init`，`sandbox_gate` 把错误透传为入口 `String` 错误，不做 `local_direct` 回落。
- **词法逃逸防护**：`check_path` 先 `lexically_normalize`（`..` 不越过根、`.` 消除）再比对 mount 根，`test_lexically_normalize_rejects_escape` 钉定；写入/创建面在 core 侧另有 `resolve_for_boundary`（canonicalize 后再复检），符号链接逃逸由 core + 内核命名空间双层兜住。
- **进程树 kill（unix）**：`LocalDirect`/`Bubblewrap` 设 `process_group(0)` + `ProcessGroupGuard`（`libc::kill(-pgid, SIGKILL)`，drop 时若 `armed`）；自然结束 `disarm`；容器模式**如实**只杀 runtime 子进程（文档化限制，不谎称清树）。
- **cwd 与 env 单源**：`run_wrapped` 以 `builder.current_dir(cwd)` 尊重工具上下文 cwd（128 R9 F2），`strip_session_env` 走 core 的单一 spawn 面 strip（205），未自建 `env_remove`。
- **exec 挂载注入面**：`exec_with_mounts` 相对路径在任何模式都先拒（`Error::Boundary`，执行前），三模式挂载形状与配置挂载同形；`wrap_command` 委托 `wrap_command_with_mounts(…, &[], &[])`，no-op 不变式**按构造**成立（032 2026-09-24 修订）。
- **输出上限走单源**：经 `shadow_core::tooling::collect_child_output`，cap 于采集期生效 + 截断标记，有限命令超帽仍自然完成（122/127），未自建 collector。
- **测试实机**：bwrap/container 分支真实起 jail、真实执行并断言（含 `SHADOW_MINIMAL` 真值剥离的实机验证），非纯构造断言。

## 未验证事项（诚实声明）

- 本次**只读静态审查**：未执行 `cargo build/test/clippy`，未在实机起 bwrap/容器。SB-3 的「jail 内命令不可达」为对 `wrap_command` 构造（不挂 `/usr`）与 bwrap 语义的推断 + 测试自带的 `system_readonly_mounts()` 兜底为旁证，未在本机单独复现「仅挂 workspace 时 `sh` 失败」。
- SB-1/SB-2 的「零消费者」由全仓 `rg` 交叉确认（`sandbox_force` 1 命中、`shadow_sandbox::apply_no_approve` 0 命中）。
- 工作树 `doc/review/status.md` 有他人改动、`doc/review/{shadow-rollout,spec}.md` 未跟踪——未触碰。
