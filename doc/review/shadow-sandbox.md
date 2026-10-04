# 审核报告：shadow-sandbox（2026-10-04 复审）

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-10-04 |
| 审核方式 | 静态复审（逐行读当前源码与测试 + 旧 finding 逐条复核 + 4 入口接线核对；未跑 cargo） |
| crate 规模 | 1987 LOC / 2 rust 文件（`src/lib.rs` 755 + `tests/sandbox.rs` 1232）+ `Cargo.toml`/`CLAUDE.md` |
| 依赖位置 | 依赖 `serde`/`serde_json`/`thiserror`/`tokio`/`tracing`/`futures` + `shadow-core`（复用 `tooling::{collect_child_output,spawn_child_capped,strip_session_env,drain_deadline,reap_reserve}` 与 `tools::{SandboxGate,AdditionalDirsSlot}`）+ `shadow-protocol`（`pathing::path_within`）+ `libc`（unix，RAII 组杀）。被 `shadow-cli::sandbox_gate`（run/rpc/serve/interactive 4 入口）消费；`SandboxGate` trait 定义在 `shadow-core` |
| 参照合约 | 032（主）、126、043、122/127、128 R9、133、205、232；181 仅在子上下文继承面旁及 |
| 平台 | linux（bwrap），macOS/Windows 平台门控（`#[cfg(unix)]` 守卫、windows no-op 分支） |
| HEAD | 3cbe79e |
| 本轮重点 | 正确性复核 + 性能 / 易用性 / 稳定性优化建议 |
| 未做 | 未跑 cargo 全量门禁；未真跑 bwrap/容器；未审 232 的指令层/skills/watcher/persistence 面（超出本模块边界；仅审其沙箱扩根切片） |

## 0. 结论摘要

沙箱**核心执行面**（三模式 `wrap_command`、init 显式失败不降级、RAII 进程组守卫、capped 收集单源、`check_path` 词法归一到 protocol 单源、232 附加根共享槽与 F-5 自愈）质量仍高，逐条核对后旧报告 5 条 finding **全部仍在**（SB-1..SB-5，均为 P3/P4，属死面/文档/样例问题）。本轮**新发现一条 P1**：232 的附加根挂载注入只落在 `exec_with_mounts` 面，而生产 bash 走的是 `SandboxGate::exec`（`tooling/mod.rs:2910`）——`CoreSandboxGate::exec` 经 `run_with_timeout → wrap_command`（空 extras）执行，**附加根在隔离模式下从未挂进真实 bash 执行**，232「隔离模式 bash 可达域扩张」在主线不可达；绑定场景测试直接调 `gate.exec_with_mounts` 故看不见。另新发现子上下文不共享附加目录槽（与 232 决策「`child_context_for` 现读当前集合」+ 文档声明相悖，且绑定测试打错对象）等 6 条 P2~P4。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| SB-6（新） | P1 | 232 附加根只注入 `exec_with_mounts`，生产 bash 走 `exec`（不含附加根），隔离模式 `/add-dir` 的可达扩张在主线失效 | `shadow-core/src/tooling/mod.rs:2910-2912`；`shadow-sandbox/src/lib.rs:656-681,184-186,354-356` |
| SB-7（新） | P2 | `child_context_for` 用 `ToolContext::new` 造全新槽，未共享父附加目录槽；绑定测试 `test_child_context_sees_additional_dirs` 测的是 `context.clone()` 非该 API | `shadow-core/src/subagent/mod.rs:529-531`；`tools/mod.rs:694-700`；`agent/mod.rs:9838-9849` |
| SB-8（新） | P3 | 配置挂载（writable/readonly）无存在性自愈，与附加根 F-5 `is_dir` 过滤不对称；配置根中途被删毒杀每次执行 | `shadow-sandbox/src/lib.rs:217-226` vs `711-713` |
| SB-9（新） | P3 | Container 模式 init 不校验挂载绝对性；`--volume` 只读用 `:ro` 无 `:Z`（SELinux 标签不一致） | `shadow-sandbox/src/lib.rs:139-162,247-256` |
| SB-10（新） | P3 | Windows + `sandbox.enabled`(local_direct) 时 bash 经 sandbox 直接 spawn `sh`，丢失 core 的「requires a POSIX shell」清晰诊断 | `shadow-sandbox/src/lib.rs:422-427`；`shadow-core/src/tooling/mod.rs:3037-3048` |
| SB-1（旧仍存） | P3 | `sandbox.force` 安全键零消费者，「强制沙箱」语义未落地 | `shadow-config/src/lib.rs:371-375`；`shadow-cli/src/lib.rs:764-810` |
| SB-2（旧仍存） | P3 | `SandboxConfig.no_approve` + `apply_no_approve(bool,bool)` 死副本，与 execpolicy 真源双实现 | `shadow-sandbox/src/lib.rs:51,61,609-616`；`shadow-cli/src/lib.rs:798` |
| SB-3（旧仍存） | P3 | 按样例启用 bubblewrap 得到工具二进制不可达的 jail（无默认系统目录挂载/提示） | `shadow-sandbox/src/lib.rs:205-237`；`shadow.toml.example:111-125` |
| SB-4（旧仍存） | P4 | `CLAUDE.md` 称 SDK `gated_context` 附 SandboxGate，与实现不符 | `shadow-sandbox/CLAUDE.md`；`shadow-sdk/src/lib.rs:37-45,62-68` |
| SB-5（旧仍存） | P4 | 测试 fallback `SandboxForTest::check` 裸 `starts_with`，弱于生产 `check_path` | `shadow-sandbox/tests/sandbox.rs:171-186` |
| SB-11（新） | P4 | `render()` 用 `to_string_lossy`，非 UTF-8 挂载路径静默变 U+FFFD | `shadow-sandbox/src/lib.rs:567-569` |
| SB-12（新） | P4 | `shadow-core/memory` 保有第二份同名 `path_within`（canonicalize 版），与 protocol 单源并存存漂移风险 | `shadow-core/src/memory/mod.rs:374` vs `shadow-protocol/src/pathing.rs:39` |

## 1. 旧 finding 复核

| 旧编号 | 旧结论 | 当前状态 | 证据（file:line） |
| --- | --- | --- | --- |
| SB-1 | `sandbox.force` 访问器全仓零消费者 | **仍存在** | 全仓 `grep -rn sandbox_force crates/` 仍仅 `shadow-config/src/lib.rs:372` 一处定义；`sandbox_gate`（`shadow-cli/src/lib.rs:764-810`）只读 `enabled`/`mode`/`writable`/`readonly`/`image`。配置样例仍把 `sandbox.force` 列为安全键（`crates/shadow-cli/src/lib.rs:928`、`shadow.toml.example:109`） |
| SB-2 | `no_approve` 字段与 `apply_no_approve(bool,bool)` 死副本 | **仍存在** | 字段 `shadow-sandbox/src/lib.rs:51`、默认 `:61`；函数 `:609-616`；`shadow-cli/src/lib.rs:798` 仍恒传 `bool::default()`；测试仍只打沙箱死副本 `tests/sandbox.rs:352-360`；真源为 `shadow-execpolicy/src/model.rs:60`（被 `:204` 消费）。全仓无任何生产点读 `SandboxConfig::no_approve` |
| SB-3 | 样例配置下 bwrap jail 工具二进制不可达 | **仍存在** | `wrap_command_with_mounts` Bubblewrap 分支仅挂 `--proc/--dev/--tmpfs` + 配置/附加挂载（`shadow-sandbox/src/lib.rs:205-237`），无系统目录默认挂载；`shadow.toml.example:111-125` 仍只列 `writable`/`readonly` 示例、无「需挂 /usr」提示；测试仍自用 `system_readonly_mounts()`（`tests/sandbox.rs:16-19`）兜底 |
| SB-4 | CLAUDE.md「SDK gated_context 附 SandboxGate」与实现不符 | **仍存在** | `crates/shadow-sandbox/CLAUDE.md` 边界段仍写「全入口接线：CLI、SDK（`gated_context` 附 SandboxGate）」；`shadow-sdk/src/lib.rs:43-56` 只挂 `PolicyGate`+read_state，doc（`:39-41`）自认「Sandbox routing is attached by the embedder through `with_sandbox`」，`gated_context`（`:62-68`）同样不挂 |
| SB-5 | 测试 fallback 边界镜像弱于生产 | **仍存在** | `tests/sandbox.rs:173-186` `SandboxForTest::check` 仍为裸 `path.starts_with(root)`，未走 `lexically_normalize`；仅在无 bwrap 宿主触发 |

## 2. 本轮新发现

### P1

#### SB-6 附加根未注入生产 bash 执行面（232 隔离扩根在主线上不可达）
- **位置**：`crates/shadow-core/src/tooling/mod.rs:2910-2912`（BashTool）、`crates/shadow-sandbox/src/lib.rs:656-681`（`CoreSandboxGate::exec`）、`:184-186`（`wrap_command`）、`:354-356`（`run_with_timeout`）、`:686-724`（`exec_with_mounts`）。
- **详细分析**：生产 bash 工具执行时调 `sandbox.exec(&input, &ctx.cwd.get(), per_call_timeout)`（`tooling/mod.rs:2910-2912`）；`CoreSandboxGate::exec` 走 `self.sandbox.run_with_timeout(...)`（`lib.rs:676-679`），而 `run_with_timeout` 只 `self.wrap_command(&argv[0])`（`lib.rs:355-357`），`wrap_command` 又委托 `wrap_command_with_mounts(argv0, &[], &[])`（`lib.rs:184-186`）——**空 extras**。因此配置里 `writable/readonly` 之外的「附加根」永远不会进入 bwrap/container 的挂载列表。232 的附加根只在 `exec_with_mounts` 面注入（`lib.rs:699-713`），而该 trait 方法在生产里**只有** `StoreExemptSandbox`（记忆子代理）转发（`shadow-core/src/memory/mod.rs:2804`），主会话 BashTool 从不调用它。结果：隔离模式下 `/add-dir B` 后，`read/edit/write` 走 `check_path`（已含附加根）可达 B，但 bash 内 `cat B/f` 得到「No such file or directory」——同一个边界两个判决，恰是 F-14 想消除的形态换了个面复现。绑定场景 `test_sandbox_exec_declares_additional_root_mounts`（`tests/sandbox.rs:1130-1165`）与 `test_exec_skips_additional_root_deleted_mid_session`（`:1166-1211`）都直接调 `gate.exec_with_mounts`，故 CI 全程绿。
- **建议修法**：让 `CoreSandboxGate::exec` 与 `exec_with_mounts` 共用同一条注入路径——二选一：(a) `BashTool` 改调 `exec_with_mounts(&input, cwd, timeout, &[], &[])`（最小改动，与 232「每次执行并入」字面一致）；(b) `CoreSandboxGate::exec` 内部改走 `Sandbox::exec_with_mounts` 并把 `additional_roots()` 作为 writable 传入。并补一条**走 `exec`（非 `exec_with_mounts`）**的隔离模式测试，钉死「生产入口」这条链。

### P2

#### SB-7 `child_context_for` 不共享附加目录槽，且绑定测试打错对象
- **位置**：`crates/shadow-core/src/subagent/mod.rs:529-531`（`ToolContext::new`，全文无 `additional_dirs` 赋值——`grep -n additional_dirs subagent/mod.rs` 零命中）；doc 声明 `crates/shadow-core/src/tools/mod.rs:694-700`；绑定测试 `crates/shadow-core/src/agent/mod.rs:9838-9849`。
- **详细分析**：`child_context_for` 以 `ToolContext::new(...)` 造全新上下文（新 `AdditionalDirsSlot::default()`），随后只逐字段 clone `permission/approval/sandbox/ssh/...`，**不含** `additional_dirs`（也不含 `additional_context`）。因此子上下文自身的附加目录槽为空，与 232 决策「子代理 `child_context_for` 现读当前集合」及 `ToolContext::additional_dirs` 文档「the subagent context builder … read the CURRENT set at call time」直接矛盾。影响面被两点掩盖：`child_context.sandbox` 是父门 Arc 克隆（`mod.rs:537`），其内持共享槽，故边界判定不受影响；`compose_child_prefix` 读的是 runtime 的 base context（`wire_runtime_capabilities_tuned` 的 `let base = (**context).clone()`，`mod.rs:2350` 附近，`AdditionalDirsSlot` 为 Arc 克隆即共享），故子前缀指令层也不缺。但子上下文槽本身为空这一事实仍与合约/文档不符，且被 bound 的 `test_child_context_sees_additional_dirs` 实际只断言 `context.clone()` 共享（`:9841-9849`），**没有**调 `child_context_for`——测试名与断言对象不符，属「测试没打在声称的 API 上」。
- **建议修法**：`child_context_for` 增 `child_context.additional_dirs = self.context.additional_dirs.clone();` 与 `child_context.additional_context = self.context.additional_context.clone();`（Arc 共享语义，与 sandbox 同款继承），并把 `test_child_context_sees_additional_dirs` 改为经 `child_context_for` 断言子槽含父加入的根；或（若确不需要子上下文持槽）显式修订 232 决策 + `ToolContext` 文档，去掉「subagent context builder 现读」措辞并给该测试正名。

### P3

#### SB-8 配置挂载缺存在性自愈，与附加根 F-5 不对称
- **位置**：`crates/shadow-sandbox/src/lib.rs:217-226`（配置 writable/readonly 无条件 push `--bind`/`--ro-bind`）vs `:711-713`（附加根 `is_dir` 过滤）。
- **详细分析**：232 评审 F-5 专门给附加根加了「执行前 `is_dir` 过滤 → 缺失降级未挂载」，注释亦承认「`--bind` with a missing source fails every launch outright」。但**配置期**的 writable/readonly 完全没有这层保护，init（`:120-137`）也只校验绝对性、不校验存在性。于是配置里某挂载根中途被删（网络卷卸载、tmp 清理）时，附加根能自愈而配置根会毒杀**每一次**执行，且报错是 bwrap 的通用 bind 失败。同一类失败两套待遇。
- **建议修法**：把 `is_dir()` 过滤提升到 `wrap_command_with_mounts` 内对配置挂载同样生效（或在 `run_wrapped`/`exec_with_mounts` 统一过滤后再构造 argv），并在 init 对不存在的挂载根给启动告警（不是硬失败，保持可自愈）。

#### SB-9 Container 模式挂载校验与 SELinux 标签不一致
- **位置**：`crates/shadow-sandbox/src/lib.rs:139-162`（Container init 无绝对性校验）、`:247-256`（writable `:Z`、readonly `:ro`）。
- **详细分析**：Bubblewrap 分支在 init 校验挂载绝对性（`:121-127`），Container 分支没有；相对路径会被 podman/docker 解释成 named volume（`--volume rel:rel:Z`）而非 bind，既不拒绝也不报边界错，静默产出与配置意图不同的挂载。另 writable 带 `:Z`（SELinux 重标签），readonly 只 `:ro`，在启 SELinux 的宿主上只读卷可能因标签不可读——同类挂载两种标签策略。
- **建议修法**：init 对三模式统一做绝对性校验（抽出共享 `validate_mount_paths`）；readonly 统一为 `:ro,Z`（或按运行时能力探测加 `:z`）。

#### SB-10 Windows + sandbox 丢失 POSIX 诊断
- **位置**：`crates/shadow-sandbox/src/lib.rs:422-427`（`Command::new(&wrapped[0])` 无条件 spawn）；`crates/shadow-core/src/tooling/mod.rs:3037-3048`（core 的 windows 分支返回清晰错误）。
- **详细分析**：`sandbox.enabled=true` 且 `mode=local_direct` 时（样例明确说「只开 enabled 不够隔离，不写 mode 等价 local_direct」），若在 Windows 上 bash 经 sandbox 路径执行，会直接 spawn `sh` 并以 `sandbox exec error: ...` 浮出；而非沙箱路径（`local_shell` windows 臂）返回的是「bash tool requires a POSIX shell and is not supported on this platform」。同平台两种诊断质量。虽 032 声明 v1 仅 Linux，但 sandbox_gate 无平台门控。
- **建议修法**：在 `sandbox_gate`（或 `run_wrapped`）加平台门控——非 unix 且 LocalDirect 时直接沿用 core 的 unsupported 错误；或让 `run_wrapped` 复用 core 的平台分支。

### P4

#### SB-11 `render()` 对非 UTF-8 挂载路径有损
- **位置**：`crates/shadow-sandbox/src/lib.rs:567-569`。
- **详细分析**：`path.to_string_lossy().into_owned()` 把非 UTF-8 字节替换为 U+FFFD 后拼进 bwrap/podman argv。232 已在 `/add-dir` 面加了 `AddDirError::NotUtf8` 门（见合约 232 场景），但配置期挂载仍可能写入非 UTF-8 路径（TOML 解析后为 String，理论不可达；若未来走 OsString 装配则可达）。当前 argv 全是 `String`，故为**潜在/低概率**问题，登记为卫生项。
- **建议修法**：`render` 改为在非 UTF-8 时明确报错（`Error::Init`/`Error::Boundary`），不静默 lossy。

#### SB-12 `shadow-core/memory` 第二份 `path_within`
- **位置**：`crates/shadow-core/src/memory/mod.rs:374`（canonicalize 版，签名 `(&str, &Path)`）vs `crates/shadow-protocol/src/pathing.rs:39`（lexical 版，单源）。
- **详细分析**：F-14 收编了「sandbox 本地副本与 cli 手写串前缀」到 protocol，但 memory 模块保留同名不同语义（filesystem canonicalize）的实现。语义确有差异（记忆 store 的 159 纪律需解析符号链接与不存在尾部），故不必然是缺陷，但同名易误用/漂移，属单源观察项。
- **建议修法**：改名为 `resolves_within` 之类以消歧，或在注释中显式标注「与 `shadow_protocol::pathing::path_within` 语义不同（filesystem-resolving）」。**待定夺**。

## 3. 性能优化建议（挂载构造、路径判定、每执行开销）

1. **预构造静态挂载前缀**：`wrap_command_with_mounts`（`shadow-sandbox/src/lib.rs:203-237`）每次执行都重新 `Vec<String>` 拼出完整 bwrap/runtime argv（每挂载 `render` 调用两次、每次 exec 几十次堆分配）。`SandboxConfig` 构造后冻结（`:623-635` 注释明言「frozen」），可在 `Sandbox::init` 时预渲染「配置挂载前缀」，执行时只追加 extras + argv0，热路径分配减半以上。
2. **`render` 去重**：同一路径在 `--bind <p> <p>` 两处各算一次（`:218-219` 等），预构造缓存后自然消失。
3. **路径判定缓存归一结果**：`check_path`（`:290-302`）对每个配置根每次调用都跑 `path_within → lexically_normalize(root)`（`pathing.rs:39-45`）。根集不可变，可预存归一后的根；附加根在 `AdditionalDirsSlot::insert` 时已 canonicalize，可一并存归一形态。文件工具每次调用都会走这里（`tooling/mod.rs:180` / `:282`）。
4. **附加根快照克隆**：`additional_roots()`（`:650-651`）每 exec 全量 clone；F-19 已给 `check_path` 加了借用读（`:745-746`），exec 面可改为「读锁内构造 owned 子集（仅需 is_dir 过滤后的根）」或缓存 `Vec` 的 `Arc` 快照，避免每次全量复制。
5. **探测一次性化**：`bwrap_available`/`detect_container_runtime`（`:572,586`）每次 init 起子进程；run/resume 多次装配时重复探测。可在进程内缓存探测结果（进程生命周期内宿主能力不变）。

## 4. 易用性优化建议（拒绝信息、配置、引导）

1. **拒绝信息不指路**：`check_path` 的 `Error::Boundary` 文案是「path X is outside the sandbox mounts」（`:300-303`），未提示「可用 `/add-dir` 扩根」或「该路径不在 writable/readonly 内」。隔离模式下模型/用户被拒时无从下手。
2. **`enabled=true` 但缺 `mode` 无运行时告警**：`sandbox_gate` 对 `mode` 缺省取 `local_direct`（`shadow-cli/src/lib.rs:774`），即「开了却完全没隔离」；样例有中文警示（`shadow.toml.example:112-114`）但运行时不发 warning，操作者易误以为已隔离。建议 `sandbox.enabled=true && mode 缺省/为 local_direct` 时启动告警。
3. **系统只读目录默认挂载缺失（SB-3）**：建议为 bubblewrap 提供内置系统目录默认只读挂载（`/usr`,`/lib`,`/lib64`,`/bin`,`/sbin` 等，存在才挂），或至少在 `readonly` 为空时告警；并在 `shadow.toml.example` 明确写「工具二进制所在目录也要挂」。
4. **`sandbox.force` 误导（SB-1）**：作为安全键被文档宣示却无任何执行语义，操作者会以为「强制沙箱」已生效。要么实现，要么从安全键清单/样例撤下。
5. **Windows 文案降级（SB-10）**：至少保持与 core 同质量的 unsupported 文案。

## 5. 稳定性优化建议（路径逃逸、符号链接、附加根自愈、平台差异）

1. **SB-6 修复优先级最高**：这不仅是能力缺失，更是「准入与执行两判决」的边界一致性缺陷，与 F-14 的单源目标直接冲突。
2. **配置根自愈（SB-8）**：与附加根 F-5 对齐，避免配置根被删毒杀全部执行。
3. **附加根挂载的 TOCTOU 窗口**：`exec_with_mounts` 在 `is_dir` 过滤（`:711-713`）与 bwrap 实际 `--bind` 之间存在窗口，根在窗口内被删仍会让单次执行失败。bwrap 无「mount 可选」语义，属内核/工具边界；可接受，但建议失败时把该根从槽中剔除并重新尝试一次（或在错误信息中指明具体缺失源），避免每次执行都撞同一缺失根。
4. **符号链接逃逸**：文件工具面已有 `resolve_for_boundary`（`tooling/mod.rs:208-277`）在 `checked_path_in_bounds`（`:280-293`）里解析后复检，符号链接/dangling link 逃逸被双层兜住；附加根的准入是 lexical（`lib.rs:741-748`），配合 `resolve_for_boundary` 后仍安全（解析后越出附加根即被拒）。**注意**：该双层保护只在文件工具面，bash 面依赖挂载本身——一旦 SB-6 修好，需确认 bash 面不因附加根整目录挂载而绕过「解析后复检」（整目录挂载会让目录内符号链接指向宿主其它路径吗？bwrap 内符号链接按 jail 内解析，指向未挂载路径即不可达，安全）。**待核实**（未真跑 bwrap）。
5. **bwrap cwd 语义待核实**：`run_wrapped` 仅对 bwrap 进程设 `current_dir(cwd)`（`:429-430`），未追加 `--chdir`。bwrap 默认工作目录行为需实机确认：若 jail 内默认落到 `/` 或宿主不可达目录，相对路径命令会失败。进程内测试 `test_sandbox_gate_honors_cwd`（`tests/sandbox.rs`，见 `test_sandbox_gate_honors_cwd`）走的是 LocalDirect，**未覆盖 bwrap cwd**。**待核实**。
6. **平台差异**：`ProcessGroupGuard` 的 unix/非 unix 分叉结构清晰（`lib.rs:492-562`），windows no-op 分支无构造器以避 `dead_code`（符合 126 R8）；但 sandbox 整体未做平台门控（见 SB-10）。

## 6. 通过的检查项（红线核对）

- **LocalDirect 直通语义不变**：`Sandbox::check_path` 首句 `if !self.is_isolated() { return Ok(()) }`（`lib.rs:290-293`）；`CoreSandboxGate::check_path` 在 boot `Ok` 时短路、根本不读附加集（`:736-737`）；测试 `test_local_direct_boundary_unchanged_by_additional_dirs`（`tests/sandbox.rs:1212`）钉定加根前后都直通。
- **附加根单源纪律（F-8）**：`CoreSandboxGate` 持 `AdditionalDirsSlot` 克隆（`lib.rs:632,640-644`），装配入口创建唯一槽并**编译器强制**分发给 sandbox_gate 与 ToolContext——run `run.rs:3670-3672/1581`、interactive `interactive.rs:567-568`、serve `serve.rs:359-360`、rpc `rpc.rs:272-273` 四处同型；`grep` 确认门自有 RwLock 与 `add_working_root` 已退役。
- **pathing 单源**：sandbox `check_path`（`lib.rs:299`）与 gate 附加判定（`:746`）、CLI `/add-dir` 域判定（`shadow-cli/src/add_dir.rs:63-66`）统一 `shadow_protocol::pathing::path_within`；该函数自带 `..` 逃逸与 `root-twin` 前缀碰撞测试（`shadow-protocol/src/pathing.rs:50-94`）。
- **平台门控**：`process_group(0)`、`libc::kill(-pgid)` 全 `#[cfg(unix)]`（`lib.rs:433-441,492-562`）；非 unix 走 `kill_on_drop` 兜底且 no-op 守卫不产生 dead_code。
- **无 unwrap/todo!/unimplemented!**：`grep` 全 `src/lib.rs` 零命中；唯一 `unsafe` 在 `ProcessGroupGuard::drop` 且带完整 SAFETY 说明（`:545-557`）。
- **无 lint 放宽**：`Cargo.toml` 用 `[lints] workspace = true`（`Cargo.toml:32-33`）；`src/lib.rs` 与 `tests/sandbox.rs` 无 `#[allow/expect]`/`#![allow/expect]`。
- **不静默降级**：init 对 bwrap 缺失/相对挂载、container 缺 image/空 image/无 runtime 一律 `Error::Init`（`lib.rs:120-162`），`sandbox_gate` 透传为入口错误（`shadow-cli/src/lib.rs:801-803`）。
- **exec 额外挂载绝对性**：`validate_extra_mounts` 在任何模式执行前拒绝相对路径（`lib.rs:395-407`），测试 `test_sandbox_extra_mount_rejects_relative_path` 携 marker 证明「拒绝即未执行」。
- **超时/组杀契约**：`drain_deadline` spawn 前锚定（`lib.rs:447-452`），guard 覆盖 drain/reap 两触发点并 `disarm` 仅自然结束；容器模式错误文本不宣称清树（`test_sandbox_container_timeout_honest`）。
- **env 剥离单源**：`strip_session_env`（`lib.rs:436-437`）与 core `local_shell`（`tooling/mod.rs:2961-2963`）共用同一函数，测试 `test_sandbox_child_env_strips_shadow_minimal` 实机验证。
- **输出上限单源**：`collect_child_output`（`tooling/mod.rs:464`）cap 采集期生效（122/127），未自建 collector。

## 7. 建议优先级

1. **SB-6**（P1）— 修 `CoreSandboxGate::exec` 注入附加根 + 补走 `exec` 的隔离测试；这是合约能力实际不可达，且破坏「一个边界一个判决」。
2. **SB-7**（P2）— `child_context_for` 共享附加槽（或显式修订合约/文档并给测试正名）。
3. **SB-3 / 易用性 2/3**（P3）— bubblewrap 系统目录默认挂载 + `enabled` 无 `mode` 启动告警 + 样例提示；直接决定隔离模式能否被操作者跑通。
4. **SB-8**（P3）— 配置挂载存在性自愈，与附加根 F-5 对齐。
5. **SB-1 / SB-2**（P3）— `sandbox.force` 与 `no_approve` 死面二选一（实现或撤下）；SB-2 建议删除沙箱侧双实现、把 032 场景绑到 execpolicy。
6. **SB-9 / SB-10**（P3）— 统一挂载绝对性校验与容器标签；Windows sandbox 诊断门控。
7. **性能 1-4**（P3，建议）— 预构造挂载前缀、缓存归一路径、减少每 exec 分配，长会话/高频 bash 收益明显。
8. **SB-11 / SB-12 / SB-4 / SB-5**（P4）— 卫生项：lossy render 报错、memory `path_within` 消歧、CLAUDE.md SDK 归真、测试 fallback 与生产同强。
9. **待核实**（无严重度）— bwrap cwd 语义、附加根整目录挂载下的符号链接行为；需实机一轮 bwrap 复现。

## 8. 设计与实现差距（2026-10-04 补审）

**一句话结论**：032 声称的 Linux 三路线（`bwrap` / 容器 / `seccomp`）中 **seccomp 面零实现**，permission-model-redesign P0 的 landlock+seccomp 内嵌路线整体未落地（沙箱只有外挂 `bwrap`/运行时两模式，无内核 LSM 路线）；`sandbox.force` 安全键在文档中被宣示为「强制沙箱」却全仓零消费者；232 的附加根挂载注入面在生产 bash 路径不可达（设计假设 bash 走 `exec_with_mounts`，实际走 `exec`）；macOS/Windows 强化为 032 明示 roadmap（非差距）。

### 2) 设计要求 vs 现状

| 设计出处 | 设计要求 | 现状 | 差距类型 | 证据(file:line) |
| --- | --- | --- | --- | --- |
| `specs/shadow-032-linux-sandbox.spec.md:17`（已定决策） | Linux 落地 `bwrap` / 容器 / `seccomp` | `Mode` 仅 `LocalDirect` / `Bubblewrap` / `Container`；`seccomp` 全仓零实现（grep 仅命中该 spec 文本） | 未实现 | `specs/shadow-032-linux-sandbox.spec.md:17`；`crates/shadow-sandbox/src/lib.rs:28-35`；`crates/shadow-sandbox/src/lib.rs:203-256` |
| `doc/permission-model-redesign.md:102`（§4.4 P0） | Linux landlock+seccomp 内嵌（`sys_landlock_*`，kernel≥5.13 探测），不依赖外部二进制 | 无 landlock/seccomp 代码；隔离依赖外部 `bwrap` 或容器运行时 | 未实现 | `doc/permission-model-redesign.md:102`；`crates/shadow-sandbox/src/lib.rs:120-162,205-237` |
| `doc/hld.md:165`（§3.3 安全键白名单）；`crates/shadow-sandbox/CLAUDE.md:15` | `sandbox.force` 为 RCE 风险安全键，「强制沙箱」语义 | 仅白名单分类 + `Config::sandbox_force()` 访问器；全仓零消费者，「强制沙箱」执行语义未落地 | 未实现 | `doc/hld.md:165`；`crates/shadow-config/src/lib.rs:371-375`；`crates/shadow-cli/src/lib.rs:764-810`；`crates/shadow-sandbox/CLAUDE.md:15` |
| `specs/shadow-232-additional-working-dirs.spec.md:51-52` | 隔离模式 bash **每次执行**把附加根并入 writable 挂载（`exec_with_mounts` 转发纪律），使 bash 面与 `check_path` 判定集同形可达 | 附加根只在 `exec_with_mounts` 注入；生产 bash 走 `SandboxGate::exec` → `run_with_timeout` → `wrap_command`（空 extras），附加根从未进入真实 bash 执行的挂载列表；绑定测试直接调 `exec_with_mounts` 故看不见 | 偏离 | `specs/shadow-232-additional-working-dirs.spec.md:51-52`；`crates/shadow-core/src/tooling/mod.rs:2910-2912`；`crates/shadow-sandbox/src/lib.rs:669-681,354-356,184-186`；对照 `crates/shadow-sandbox/src/lib.rs:699-713` |
| `specs/shadow-032-linux-sandbox.spec.md:23-29`（2026-09-24 修订） | `exec_with_mounts` 三实现统一支持额外挂载（落 `exec`/`exec_with_mounts` 两 trait 面） | `exec` 与 `exec_with_mounts` 注入路径分裂：前者不含附加根，与「同一执行面」意图不符 | 部分实现 | `specs/shadow-032-linux-sandbox.spec.md:23-29`；`crates/shadow-sandbox/src/lib.rs:656-681,686-724` |
| `specs/shadow-032-linux-sandbox.spec.md:16` | 默认本地子进程直连（`local_direct`，性能优先），企业/远程才启用沙箱 | 已落地（默认 `LocalDirect`） | 一致 | `crates/shadow-sandbox/src/lib.rs:31,57` |

### 3) 明确 deferred / excluded（非差距）

| 项 | 设计出处 | 性质 |
| --- | --- | --- |
| macOS / Windows 沙箱强化（seatbelt 等） | `specs/shadow-032-linux-sandbox.spec.md:122`；`doc/prd-non-v1-inventory.md:25` | 032 排除范围与 PRD roadmap 双重明示，非缺陷 |
| Linux landlock+seccomp 内嵌（P0） | `doc/permission-model-redesign.md:102` | 该调研文档状态为「待定夺后立约」，D2（沙箱默认开/关）为立约前置 |
| 容器内进程树清理（残余由运行时策略管理） | `specs/shadow-126-m4-sandbox-process-tree-kill.spec.md`（Container 模式） | v1 显式排除并诚实声明，非半完成 |
| `--no-approve` 强制 | `specs/shadow-032-linux-sandbox.spec.md`（`test_no_approve_flag`） | 语义真源在 `shadow-execpolicy`（`model.rs:60`）；沙箱侧 `apply_no_approve` 为死副本，已在本报告 SB-2 登记，不属设计差距 |
