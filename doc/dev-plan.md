# shadow 开发计划（Development Plan）

| 字段 | 内容 |
| --- | --- |
| 文档版本 | v0.1 |
| 作者 | greatwallisme |
| 创建日期 | 2026-08-13 |
| 依据 | `doc/prd.md`（§15 路线图 + REQ-SHADOW-001..026） |
| 合约目录 | `specs/`（文件命名 `shadow-<全局序号>-<slug>.spec.md`） |
| 需求目录 | `knowledge/requirements/req-*.md` |

> 本计划将 PRD §15 的里程碑路线图展开为 **34 个开发合约**，全局序号即合约文件名中的编号。
> 里程碑顺序：M1 核心循环 → M2 扩展层 → M3 智能层 → M4 远程与企业。
> 合约之间的依赖通过 frontmatter `depends` 表达，`agent-spec graph --spec-dir specs` 可绘制依赖 DAG 与关键路径。

## 里程碑与合约编号

| 全局序号 | 合约文件 | 里程碑 | 满足需求 | 说明 |
| --- | --- | --- | --- | --- |
| 001 | `shadow-001-workspace.spec.md` | M1 | REQ-SHADOW-003, REQ-SHADOW-005 | Rust workspace + crate 划分 + 单二进制骨架（含空闲内存基线） |
| 002 | `shadow-002-core-loop.spec.md` | M1 | REQ-SHADOW-001, REQ-SHADOW-002 | core 主循环 + 类型化事件流 + 控制面 |
| 003 | `shadow-003-session-persistence.spec.md` | M1 | REQ-SHADOW-011 | JSONL 事件日志 + 会话树 + resume + 版本迁移 |
| 004 | `shadow-004-provider-deepseek.spec.md` | M1 | REQ-SHADOW-007, REQ-SHADOW-021 | provider 能力模型 + DeepSeek 适配器（API-key 基线/凭据解析两源；〔2026-09-25 修订〕keyring 腿/模型目录随评审 PR-1/PR-3 退役） |
| 005 | `shadow-005-cache-discipline.spec.md` | M1 | REQ-SHADOW-008, REQ-SHADOW-006 | 前缀稳定纪律 + 上下文预算 |
| 006 | `shadow-006-tool-system.spec.md` | M1 | REQ-SHADOW-019 | 内建工具集 + schema + 编排 + 并行准入 + 结果预算 |
| 007 | `shadow-007-permission-model.spec.md` | M1 | REQ-SHADOW-010 | 三层权限 + 危险命令启发式 + 审批 |
| 008 | `shadow-008-config-layer.spec.md` | M1 | REQ-SHADOW-010, REQ-SHADOW-018 | shadow.toml + 5 层配置 + 安全键白名单（含零遥测；〔2026-09-25 修订〕keyring 随评审 PR-1 退役） |
| 009 | `shadow-009-cli-modes.spec.md` | M1 | REQ-SHADOW-002 | CLI 三模式 + headless run --json |
| 010 | `shadow-010-tui-framework.spec.md` | M1 | REQ-SHADOW-009, REQ-SHADOW-004 | ratatui TUI 框架 + 流式 + 工具卡片 + diff（含冷启动首帧） |
| 011 | `shadow-011-tui-env-adaptation.spec.md` | M1 | REQ-SHADOW-009 | TUI 环境适配（TTY/TERM/SSH/tmux/退出清理） |
| 012 | `shadow-012-mcp-client.spec.md` | M2 | REQ-SHADOW-013 | MCP 客户端（stdio + streamable HTTP + SSE） |
| 013 | `shadow-013-hooks-system.spec.md` | M2 | REQ-SHADOW-020 | Hooks（28 事件 + 四类命令 + 决策/失败语义） |
| 014 | `shadow-014-slash-commands.spec.md` | M2 | REQ-SHADOW-012 | Slash commands（内建 + 自定义） |
| 015 | `shadow-015-lua-runtime.spec.md` | M2 | REQ-SHADOW-012 | Lua 5.4 + mlua 沙箱 + shadow.* 白名单 |
| 016 | `shadow-016-lua-stdlib.spec.md` | M2 | REQ-SHADOW-012 | 跨平台 stdlib（14 模块） |
| 017 | `shadow-017-skills.spec.md` | M2 | REQ-SHADOW-012 | Agent Skills 规范 + skill_listing 增量注入 |
| 018 | `shadow-018-agents.spec.md` | M2 | REQ-SHADOW-012, REQ-SHADOW-015 | 自定义 agent 定义 + 优先级 |
| 019 | `shadow-019-config-hot-reload.spec.md` | M2 | REQ-SHADOW-012 | 配置热加载（watch + /reload 双触发 + 缓存联动） |
| 020 | `shadow-020-cache-diagnostics.spec.md` | M2 | REQ-SHADOW-006, REQ-SHADOW-008 | 命中率度量 + 破缓存诊断 + CI 守卫 |
| 021 | `shadow-021-provider-openai.spec.md` | M2 | REQ-SHADOW-007, REQ-SHADOW-021, REQ-SHADOW-025 | OpenAI/兼容适配器（Chat Completions + API-key）+ 推理控制 |
| 022 | `shadow-022-sdk.spec.md` | M2 | REQ-SHADOW-017 | SDK（协议规范 + Rust 客户端 + conformance 套件） |
| 023 | `shadow-023-project-instruction-files.spec.md` | M2 | REQ-SHADOW-024 | 项目指令文件覆盖层（AGENTS.md/CLAUDE.md） |
| 024 | `shadow-024-feature-flags.spec.md` | M2 | REQ-SHADOW-026 | Feature Flags（构建期 + 运行期两级门控） |
| 025 | `shadow-025-auto-memory.spec.md` | M3 | REQ-SHADOW-014 | 跨会话记忆（MEMORY.md + 主题文件 + auto-dream） |
| 026 | `shadow-026-subagents.spec.md` | M3 | REQ-SHADOW-015 | 子代理（task 工具 + 结果 tool_result 注入双预算；2026-09-25 归真：深度默认 1 见 187；〔2026-09-26 修订〕内建 spec 描述单源 / 空注册表诊断+identity 空硬失败两态化 / 前缀日期同源父快照） |
| 027 | `shadow-027-compaction.spec.md` | M3 | REQ-SHADOW-008 | 上下文压缩（fork 共享 + 微压缩） |
| 028 | `shadow-028-provider-anthropic.spec.md` | M3 | REQ-SHADOW-007 | Anthropic 适配器（显式断点 + 预热） |
| 029 | `shadow-029-remote-server.spec.md` | M4 | REQ-SHADOW-016 | serve + WS + 内建 Web UI |
| 030 | `shadow-030-ssh-remote.spec.md` | M4 | REQ-SHADOW-016 | SSH 远程环境操作 |
| 031 | `shadow-031-auth-audit.spec.md` | M4 | REQ-SHADOW-016 | token 认证 + 审计日志 |
| 032 | `shadow-032-linux-sandbox.spec.md` | M4 | REQ-SHADOW-010 | Linux 沙箱（bwrap/容器/seccomp） |
| 033 | `shadow-033-prompt-injection-defense.spec.md` | M4 | REQ-SHADOW-022 | 提示注入防御（Unicode 清洗 + 边界隔离） |
| 034 | `shadow-034-contract-stability.spec.md` | M4 | REQ-SHADOW-023 | 契约稳定性 + 上游兼容 + 版本化迁移 |

## 合约依赖（关键路径）

- 001 → 002 →（003 会话 / 004 provider / 006 工具 / 008 配置）→ 009 CLI → 010 TUI → 011 环境适配
- 004 → 005 缓存纪律 → 020 缓存诊断 / 021 OpenAI / 028 Anthropic
- 006 → 012 MCP / 015 Lua → 016 stdlib / 017 skills / 018 agents
- 007 权限 + 006 工具 → 032 沙箱 / 033 注入防御
- 008 配置 → 013 hooks → 014 slash / 019 热加载 / 023 指令文件 / 024 flags
- 026 子代理 → 025 记忆 / 027 压缩
- 009 + 002 → 022 SDK；029 远程 → 031 认证审计
- 003 + 022 + 008 → 034 契约稳定性

**实测关键路径**（`agent-spec graph --spec-dir specs` 红色粗边，共 8 条边 9 节点）：
`001-workspace → 002-core-loop → 007-permission-model → 006-tool-system → 015-lua-runtime → 017-skills → 018-agents → 026-subagents → 025-auto-memory`

依赖图共 62 条边，可通过 `agent-spec graph --spec-dir specs` 生成 DOT。

## 合约评审记录

| 里程碑 | 状态 | 日期 | 备注 |
| --- | --- | --- | --- |
| M1 核心循环（001-011） | **通过（锁定为实现基线）** | 2026-08-13 | 11 合约 86 验收场景全量评审通过，lint 零警告；待定实现 |
| M2 扩展层（012-024） | **通过（锁定为实现基线）** | 2026-08-13 | 13 合约全量评审通过 |
| M3 智能层（025-028） | **通过（锁定为实现基线）** | 2026-08-13 | 4 合约全量评审通过 |
| M4 远程与企业（029-034） | **通过（锁定为实现基线）** | 2026-08-13 | 6 合约全量评审通过 |

> **v1 全部 34 合约评审通过，已锁定为实现基线。** 实现阶段按里程碑推进，每合约实现后绑定 `测试:` 选择器并跑 `lifecycle` 验证。

### M1 代码评审修复轮次（R3–R7，合约 035–071）

| 轮次 | 日期 | 处置 | 修复合约 |
| --- | --- | --- | --- |
| R3 | 2026-08-16 | 20 findings 全处置 | 035–041（七合约） |
| R4 | 2026-08-16 | 10 findings 全处置 | 042–051 |
| R5 | 2026-08-16 | 9 findings 全处置 | 052–060 |
| R6 | 2026-08-17 | 4 findings 全处置（已提交 0698d3a，061+062 两合约） | 061–062 |
| R7 | 2026-08-17 | 13 findings（3 HIGH 正确性/安全 + 2 接线 + 8 效率）→ 10 修复合约 063–072 **全部实现闭环**（76 场景 10/10 lifecycle PASS，740 tests 零警告） | 063–072 |
| R8 | 2026-08-17 | 6 findings（1 HIGH + 1 MEDIUM + 4 LOW）→ 4 修复合约 073–076 **全部实现闭环**（37 场景 4/4 lifecycle PASS，779 tests 零警告） | 073–076 |

### M2 代码评审修复轮次（R2，合约 087 前序 = shadow-077–086）

| 轮次 | 日期 | 处置 | 修复合约 |
| --- | --- | --- | --- |
| R1 | 2026-08-17 | M2 全量 max 评审（2 finder + 主循环内联全验证）：16 CONFIRMED（3 HIGH lua 信任边界 + 12 MEDIUM 信任/tier 不对称 + 1 Reuse）→ 5 份类级修复合约已起草（lint 100% 零警告，**待实现**）；3 项「零消费者」判定为合约边界内延迟接线（REFUTED，非缺陷） | 077–081 |
| R1-fix | 2026-08-17 | 5 份修复合约**全部实现闭环**：52 场景 5/5 lifecycle PASS（077 11/11、078 10/10、079 11/11、080 12/12、081 8/8），全 workspace 821 tests / clippy / fmt 零警告（新增 42 tests） | 077–081 |
| R2 | 2026-08-17 | M2 二轮 max 评审（1 finder agent + 主循环内联全验证，靶标=ad9952c R1 修复代码自身 + M2 全量 scope）：10 findings（6 正确性 + 4 cleanup）上报；finder agent 7 候选经内联实证 4 REFUTED / 3 存活低阶合并入 10 项；主题=**R1 修复自身回归**（081 单源三缺陷：chunked 溢出 panic/TE 大小写/Host 端口；078 SSE 重连无上限；079 rewake 阻塞化；080 OpenAI 漏 idle timeout——anthropic 同病同修）；顺手清零 shadow-050 历史遗留 2 WARN → 5 份类级修复合约起草（lint 100% 零警告，**待实现**） | 082–086 |
| R2-fix | 2026-08-17 | 5 份修复合约**全部实现闭环**：32 场景 5/5 lifecycle PASS（082 7/7、083 6/6、084 4/4、085 5/5、086 8/8），全 workspace 841 tests / clippy / fmt 零警告（新增 20 tests） | 082–086 |
| R3 | 2026-08-18 | M2 三轮（六轮总）max 评审（agent≤1，靶标=5f9ff36 R2 修复 diff 逐行 + M2 全量 scope）：4 CONFIRMED 上报——①`reconnect_and_await` 的 `connect_unbounded` 在 2s 重投窗口之外（服务器静默接受 TCP 不发 endpoint → 请求永久悬挂，绕过 083「永不重投则报错」承诺）；②HttpTransport POST 响应只解析首事件且不校验 id（notification 先到 → 假错 `response carried no result`，stdio/SSE 双传输均已按 id 过滤）；③085 修复自身回归：`AsyncTask::run` 尾部 `Some(0) \| None => Ok(())` 把信号死亡记 rewake outcome="ok"（与 sync `interpret` None=Failed 矛盾）；④SSE 手写 GET `Host: {host}` 丢端口 + `parse_http_url` 本地重实现 URL 解析（082 authority-verbatim 与 081/086 单源纪律在本路径残留，IPv6 拼畸形 URL）；F5 驳回（STREAM_IDLE_TIMEOUT 真实消费）、五 crate 零接线归档既往裁决 → 2 份类级修复合约起草（lint 100% 零警告，**待实现**） | 087–088 |
| R3-fix | 2026-08-18 | 2 份修复合约**全部实现闭环**：16 场景 2/2 lifecycle PASS（087 10/10、088 6/6），全 workspace 850 tests / clippy / fmt 零警告（新增 9 tests）；087=HttpTransport 逐事件按 id 匹配（删 `extract_result`）+ 重连全程单窗口有界（connect+重投共用 2s deadline）+ authority verbatim 进 Host 与 message_url + `parse_url` pub 化单源消费（删本地 `parse_http_url`）+ 守卫封死重定义；088=`exit_failure_message` 单源分类（sync interpret 与 AsyncTask::run 共享）+ `None` 信号死亡归 `failed:` 族 + 四态家族测试 + `Some(0) \| None` 模式守卫 | 087–088 |
| R4 | 2026-08-18 | M2 四轮（七轮总）max 评审（agent≤1，靶标=f3c5464 R3 修复 diff 逐行 + M2 全量 scope，主循环内联验证 + 5 个 /tmp 探针 crate 实证 + codex 参考对照）：6 CONFIRMED 上报——①HttpTransport 用 `starts_with("data:")` 首行嗅探判 SSE 分支（`event:`/注释/`id:` 行前导的合规 SSE 体 → `malformed response` 假错，探针实证 + codex 参考 mock 同形态）；②SSE 消费端把 `Protocol{code}` 经 `to_string()` 重包成 `Transport`（code 与 `mcp_protocol` 事件分类丢失，stdio/http 均透传）；③frames 循环首帧解析失败即报错（`data: ping` 心跳先到杀死请求，与家族范本 read_sse_loop 的 skip 语义不一致）；④id-only 匹配不查 `method` 字段（撞号 server→client 请求帧被误判「无 result 响应」，三传输家族同病，探针实证）；⑤全量收集后才开始扫描（持流服务器扣押响应到关流/30s，探针实证）；⑥`sse_events` 物化放大（efficiency）。前 4 项为 087 修复半完成形态；⑤⑥ 归效率项排除 → 1 份类级修复合约起草（lint 100% 零警告，**待实现**） | 089 |
| R4-fix | 2026-08-18 | 修复合约**实现闭环**：15 场景 lifecycle PASS，全 workspace 863 tests / clippy / fmt 零警告（新增 13 tests）；089=`RpcResponse.method` 字段捕获 + 体检测去首行嗅探（`response_frames`：SSE 域行任意位置判定）+ 不可解析帧 skip（HTTP frames 循环 + stdio 行协议对齐）+ method-skip 三传输统一（stdio/HttpTransport/read_sse_loop）+ SSE 错误管道保真（`fill_server` 只回填 server 名，变体与 code 不变）+ mock argv 开关（`--prefix-server-request`/`--prefix-non-json-line`，无开关逐字节等同）+ 守卫封死 `starts_with("data:")` 与 `error.to_string()` 重包两模式；姊妹合约 012/078/081/082/083/085/086/087/088 全 PASS 零回归 | 089 |

M2 R1 修复合约全部为**类级约束**（沿 M1 R6-R8 纪律）：077 lua 插件信任硬化（3 HIGH：`env.get` 凭证外泄 → 白名单 + `SecurityKeyPolicy` 单源反向排除；`run_with_timeout(-1)` 零钳位挂死 VM → 超时下限回退沙箱上限；Lua 工具撞名劫持内建 → `register_extension` 冲突守卫单源，mcp 内联判重迁入）；078 MCP 传输生命周期（`notifications/initialized` 缺失 → `RpcNotification` 协议面；stdio 子进程孤儿 → kill_on_drop+Drop；手写 HTTP 无状态码/chunked/上限 → `parse_http_response` 单源 + 16MB 封顶；SSE 断流永久失效 → 单次重连）；079 hooks 决策语义（http hook 决策不可达 → status 与 body 分离；`stop` 可被否决 → `allowed_decisions` 事件×决策表驱动单源；asyncRewake 折叠 → rewake 记录上浮；env_clear 无 PATH → PATH/SYSTEMROOT 种子；超时 kill 不达孙进程 → 进程组 kill 对齐 lua）；080 config/provider 可靠性（Config derive(Debug) 泄明文密钥 → 手写 Debug 经 `redact_security` 三面同源；OpenAI 零重试零熔断 → `backoff.rs` 提升共享；`/reload` 自比空转 → `.shadow/reload-fingerprints.json` 持久化基线；skills 信任门硬编码 true → `project_trusted()` 真实消费；effort max→"max" 400 → 饱和映射 high）；081 跨 crate HTTP 单源（mcp/hooks/lua 三份手写最小 HTTP 客户端 → `shadow-protocol/src/http.rs` 单源 + 结构守卫封死第四份，reqwest 不引入三 crate）。

R8 修复合约全部为**类级约束**（沿 R6/R7 纪律）：073 `/compact` fork 孤儿（HIGH）→ 压缩命令返回 child id、event_loop 指针切换、孤儿化类级守卫（fork 返回值消费扫描）；074 重定向敏感目标（MEDIUM，`echo >> ~/.ssh/authorized_keys` 曾 Allow）→ `redirect_targets` 单遍提取器 + `is_sensitive_redirect_target` 单源家族表（31 族：系统/认证/shell 启动/工具链/定时任务），删六前缀正则，instance-list 第三次复发封死（R6 `$()` → R7 `<()` → R8 重定向前缀）；075 算术豁免单源（`is_control_byte` 与 `is_command_substitution_byte` 共用 `is_arithmetic_expansion`）+ Compaction 专用 `compact-*` turn id（audit 投影可区分压缩与真实 turn，resume last_turn 不回退）；076 request_cache 前缀改 `Arc<[ChatMessage]>`（命中路径借用前缀 + 仅尾部拷贝）+ `submit_prompt` 单点入口（类型级不变量取代 inject+persist grep 约定）。

### M3 代码评审修复轮次（R1–R6，合约 090–103）

| 轮次 | 日期 | 处置 | 修复合约 |
| --- | --- | --- | --- |
| R1 | 2026-08-18 | M3 首轮 max 评审：16 项处置（13 修复 + frontmatter 四 crate 统一） | 草案 |
| R2 | 2026-08-18 | M3 二轮复评 14 findings 处置（usage 帧方向纠正） | 8a1eb28 |
| R3 | 2026-08-18 | M3 三轮 14 findings 处置（12 修复 + 2 驳回，tail_start 复发 / dream 锁 TOCTOU / ToolCall 截断） | 5ee6d24 |
| R4 | 2026-08-18 | M3 四轮 14 findings 处置（090–093：CacheTtl 枚举 / 删顶层 cache_control / 多前导 system 全量保真 / 可靠性对称 / memory 替换循环安全 / 常量语义死面，41 场景 4/4 lifecycle PASS，891 tests 零警告） | 090–093（已提交 92dc9c1） |
| R5 | 2026-08-18 | M3 五轮（agent=0 内联，7 findings）+ 起草期发现 warm-up stream 互斥全灭级缺陷：8 findings 全处置（094–095：warm-up wire 合规 + idle 消息单源 + retry 循环双 return，21 场景 lifecycle PASS，904 tests 零警告） | 094–095（已提交 ae5ed2b） |
| R6 | 2026-08-18 | M3 六轮 max 评审（agent≤1 + 1 sweep agent，不设上限）：14 findings 上报（9 CONFIRMED + 3 PLAUSIBLE + 2 潜在/清理）；最重=anthropic 工具 wire 格式不翻译 + subagent 结果预算双计费 + task 工具生产零接线 | 096–103（8 份类级修复合约，**已实现，8/8 lifecycle 零 skip**） |
| R7 | 2026-08-19 | M3 七轮 max 评审（agent≤1 内联十角度 + 唯一 1 sweep agent，不设上限）：15 findings 上报（13 CONFIRMED + 2 PLAUSIBLE）；最重=auto-compaction 吞掉新注入 user prompt→Anthropic 空 messages 硬 400（102 驱动半完成，sweep 补漏）+ subagent 回落分支双计费 ~1800 token + compaction_events seq:1 与 TurnStarted 必撞；反思五层（合约射程=评审射程/测试钉轮不崩/时钟注入不贯穿组合体/起草前未 git show 实证/家族表缺修复触碰机制维） | 104–111（8 份类级修复合约，**已实现，8/8 lifecycle 零 skip**） |
| R8 | 2026-08-19 | M3 八轮 max 评审（靶标 8432f7d 修复 diff 096~111）：11 findings → 修复合约 112–114 | 112–114（3 份，**已实现，3×4/4 lifecycle 零 skip**，996 tests） |
| R9 | 2026-08-19 | M3 九轮复评（112~114 实现自身）：2 CONFIRMED + 1 PLAUSIBLE（R8 同族 to_vec 复发 / [assistant] 3+ 连续 run 不收敛 / F3·F5 记录不修改） | 内联修复（a42b6fe，998 tests） |
| R10 | 2026-08-19 | M3 十轮 + 复评：修复合约 115–116 | 115–116（2 份，**已实现，2×3/3 lifecycle 零 skip**，1002 tests） |
| R11 | 2026-08-19 | M3 十一轮复评（115~116 实现自身）：1 CONFIRMED + 1 PLAUSIBLE | 内联修复（72c7489，1002 tests） |
| R12 | 2026-08-19 | M3 十二轮：7 findings 全处置 → 修复合约 117–118 | 117–118（2 份，**已实现，117 4/4 + 118 5/5 lifecycle 零 skip**，1011 tests） |
| R13 | 2026-08-19 | M3 十三轮复评（117~118 实现自身）：2 CONFIRMED + 1 PLAUSIBLE（compact counter 种子化测试坑 / wire 元组 5 调用点连锁 / DreamPass 校验顺序） | 内联修复（ea3c8a3，1011 tests） |

### M4 代码评审修复轮次（R4–R9 + TUI/收尾，合约 119–145）

| 轮次 | 日期 | 处置 | 修复合约 |
| --- | --- | --- | --- |
| R4+R5 | 2026-08-20 | M4 四、五轮评审 11 findings 全处置 | 119–120（2 份，**已实现**，119 9/9 + 120 10/10 lifecycle 零 skip，1031 tests） |
| R6 | 2026-08-20 | M4 六轮评审：SSH 生产接线 / 子进程输出 cap 类级 / WS seq 会话级 | 121–123（3 份，**已实现**，14 场景零 skip，1044 tests） |
| R7 | 2026-08-20 | M4 七轮评审 14 findings（ssh 工具门禁类级 / 配置解析三分类 / SDK 注入点+dial 工厂单缝）；随后 124/125/128 原地修订吸收 14 findings（连接中断缓存失效/subagent 复制 ssh/注入点完整装配/exec 评估前缀/单行化/main_config_dir 存在性/键类型语义校验/裸 ~ 展开/缝守卫覆盖缓存逻辑） | 124、125、128（**已实现**，124 14/14 + 125 15/15 + 128 7/7 + 121 5/5 零 skip） |
| R8 | 2026-08-20 | M4 八轮评审 8 findings：126/127 原地修订（期限权威收割储备/收割 timeout_at/gate exec 期限接线/lua 入家族/守卫三向四面/Windows 零警告/cap 两形状定形） | 126、127（**已实现**，127 13/13 + 126 7/7 + 122 5/5 + 032 6/6 + 016 5/5 零 skip，1093 tests） |
| R9 | 2026-08-20 | M4 九轮评审 10 findings：128 原地修订（post-cap 排空宽限/沙箱 cwd 接线/守卫切分孔/lua marker 真值/储备有界缩放/期限消息精度/探针 token 唯一化/libc 组杀非阻塞/teardown 对称） | 128（**已实现**，18/18 零 skip，1100 tests） |
| 遗留闭环 | 2026-08-20 | PRD §6.7 bash `shell_command_prefix` + §6.8 keyboard-protocol 全实现（ToolContext 注入点+SecurityKey::BashCommandPrefix+CLI gated_context 单点装配+subagent 继承；CSI-u 探测纯函数+TerminalControl/TerminalGuard 协商对称恢复+KeyEventKind::Press 精确键消费） | 129、130（**已实现**，各 6/6 零 skip，1115 tests） |
| TUI 重构 | 2026-08-20/21 | TUI 视觉重构 + 输入修复（IME/粘贴/probe 残留线程/光标/多行自适应/probe 后置 raw mode）+ 排空 deadline 锚定提前到 spawn 之前 | 131–133（**已实现**，131 30/30 + 132 17/17 零 skip，1148 tests） |
| config/effort/reasoning | 2026-08-21 | config --init 样例生成 + effort.default 思考深度三适配器接线 + DeepSeek reasoning_content 捕获回放 + 持久化（会话 v2）+ Anthropic budget 钳制 + CLI/config 批量小修 + TUI 思考内容上屏（137 原地修订，reasoning_row_texts 单源） | 134–139（**已实现**，137 11/11 + 010 7/7 + 131 30/30 + 132 17/17 零 skip，1204 tests） |
| 渲染/输入收尾 | 2026-08-22/23 | wrapped_height 换行估算与渲染同源（word_wrap_rows 复刻 ratatui WordWrapper）+ bang-shell 执行 + 输入补全 + 样例注释使用者视角重写 + shadow.toml.example 字节镜像入库 | 140–142（**已实现**，140 4/4 零 skip，1207 tests） |
| 回合边界/模型参数/终端挂断 | 2026-08-23 | 删除工具迭代硬帽机制整体（143）+ 模型上下文窗口/最大输出可设置（144，解析链单源）+ 终端挂断生命周期双根因修复（145，94 孤儿进程，select! 并联 shutdown watch + libc::poll 直查 tty + pty_e2e 进程组 killpg） | 143–145（**已实现**，九 lifecycle 零 skip，1269 tests，HEAD debda5f） |
| 143–145 评审 | 2026-08-23 | debda5f max 评审（2 finder 分担 B+C/A+D 角度 + 主循环内联其余角度与全部验证，不设问题上限）：14 findings 上报；主题=治理半完成形态——正常退出臂漏翻转 watch（每次 q 退出遗留僵尸进程，tokio drop 死等读取器）/ 解析链单源在 wire_runtime_capabilities 缝隙破裂（auto-compactor 钉死 128K→阈值恒 95K，run/interactive/rpc/sdk 四入口全中招）/ 读取器旁路 crossterm 多 fd 源（resize 永不重绘 + 批量按键队列搁置 + STDIN_FILENO 与 tty_fd 分裂误判挂断）/ 子代理成边界真空（child 裸构造无 compactor 无超时不继承 limits + 软完成丢 break 继续驱动 + 零产物 EmptyResponse 改判成功）；点状项=SDK 三键零接线、share-window 守卫绕过生产装配、守卫扫描面漏 subagent、pty_e2e boot 门被 script 自身 argv 击穿且无平台门控（Windows 编译破坏）、spec 099 决策残留耗尽断言、session_limits 重复 default_provider、.gitignore 忽略已跟踪文件；4 项证伪剔除（SA_RESTART 实证 EINTR 无源等）→ 3 份类级修复合约起草并全部实现闭环（146 9/9 + 147 7/7 + 148 8/8 lifecycle 零 skip，1292+ tests / clippy --workspace 零警告）；用户定夺：anthropic 家族级 max_output_tokens=128K 采纳方案 B（样例注释提示小上限模型须显式设置，随字节镜像同步）；shadow.toml 已 git rm --cached 转本地私有（.gitignore 同步生效） | 146–148 |
| provider 评审十项 | 2026-09-25 | provider crate 专项评审 PR-1~PR-10 全清偿（keyring 凭据腿退役 + `provider_warmup` 预热诊断面 + `model_catalog` 死面退役 + 三守卫目录扫描化 + 熔断锁中毒三家统一失败关闭 + anthropic idle 常量 re-export + retention 一律发送 + SSE 错误帧单入口 + spec 084 四处 Network→Upstream + `warmup_status()` 生产接线）+ 需求层 A 档收敛（req-018/021 + PRD 八处归真）；门禁 3097 tests 零警告 + lifecycle 八份零 skip | a4aca28（004/021/028/036/084/207 契约修订同车） |
| a4aca28 复审 | 2026-09-25 | 修复提交复审 16 findings 全处置：F-1 预热零派发降级改携带原因 Err（PR-2「不静默」闭环到无前缀臂）+ F-2 熔断写路径入家族守卫 + F-3 `model.catalog_url` 死键退役（`Outbound::ModelCatalog`+触发臂+样例块+守卫例键）+ F-4~F-12/F-16 文档归真（HLD 三处、dev-plan 两行+本记录、008/056/205/206/047/207 name、028/045/108/116 修订注）+ F-13 keyring 文案去「this build」+ F-14 守卫成员判定引号字面量化 + F-15 pty 注释 | 内联修复（028/045/056/008/047/108/116/205/206/207 文本同车） |
| core-agent 面评审 | 2026-09-25 | doc/review/shadow-core-agent.md 12 findings（3 P1+3 P2+4 P3+2 P4）全清偿：AG-1 子代理 base context 白名单改父上下文整体副本（ssh/web_search/bash 前缀/file_history/lsp_edit/approval 五入口可达，生产装配守卫 `test_wire_assembly_child_context_carries_inherited_faces`）+ AG-2 relay 仅对无 origin 记录贴子身份 + 账本插入即判改记录身份指纹键（`subagent_record_key` protocol 单源）+回合起点清账本（端到端唯一性守卫）+ AG-3 手动 /compact 漏清 store 归真（`finish_store_replacement` 单点收尾 + 投影越界跳过带诊断）+ AG-5 坐标协议补全（`remap_after_rebuild`/`shift_after_removals`，prune 返回删除下标）+ AG-4 staging 重叠候选过滤 + AG-6 026 user 注入措辞归真为 tool_result 双预算 + `result_message` 死 API 退役 + AG-7 去重键归真 + AG-8/9/12 陈旧 doc/时钟同源/标题正序 + AG-10 受信通道清洗单源 `sanitize_trusted_content`（hook stdout/懒正文接线，033「清洗不包裹」条款）+ AG-11 `ControlCommand` 死枚举退役 + D9 用户定夺孙代理默认不可达（`DEFAULT_MAX_DEPTH` 2→1，机制保留 config 可复活，spec 187 depth-guard 重写）；12 份合约修订同车（002/026/033/101/124/156/169/172/184/187/193/200）；门禁 fmt 净 + clippy 0 + 全量 3105 tests 零失败 + 221 spec lint 零 WARN + 12 份 lifecycle 全 pass 零 skip | a562233 |
| core-agent 复审（a562233，13 findings） | 2026-09-26 | 评审全清偿：F1 spec187 去重键文本与 protocol 实现同车互斥归真指纹键（`subagent_record_key`=fnv1a(subagent_id+ts+kind)，seq 不可入键理由入约；同刻度同载荷不可分辨为已接受余量入 doc）+ F2 `collapse_drain` 补头边界失效与锚丢弃（陈旧长度 ≤ 收缩后长度被微压缩 filter 接受错分 drain 后形状 / 超长则退化词法弃 173 保护，两态皆害）+ F3 204 LSP 诊断条目行接受信清洗单源（渲染缝条目级切面——`<new-diagnostics>` 包络为自有框架 TUI 折叠键不破，不清洗包络；033 通道清单同车补全）+ F4 `finish_store_replacement` 两臂化（Some=重建臂 mark_sent+记头长 / None=清场臂头边界失效）收编 `clear_session`/`restore_messages`，spec 200 点名文本兑现 + F5 relay 任务级身份键集合消「安静窗每 tick 重发同 ts 尾记录」（游标严格 `<` 只作前缀扫描界，通道每身份 ≤2=relay+re-offer 设计上限）+ F6/F13 指纹键余量与三面重复序列化成本诚实化入 protocol doc + F7 `live_forwarded` 字段 doc 两条反真陈述归真 + F8 188/设计文档 D6 默认深度归真 1 + F9 受信清洗组合收编单源（`sanitize_memory_text`/`display_safe_path` 改调 `sanitize_trusted_content`）+ F10 越界防御臂单源 `clamp_span_range`（drain/投影同 helper，文案统一）+ F11 `runtime()` 收窄 cfg(test)+pub(crate) + F12 `orig_to_new` 条件构建（零 span 会话免 O(n)）；新守卫 `test_collapse_drain_invalidates_rebuild_head_bound`/`test_relay_quiet_window_does_not_resend_tail_record`/`test_lsp_diagnostics_entry_lines_sanitized_before_injection` + 187/188/200/033/204 合约修订同车；证伪记录=remap 回扫越界候选（`orig_to_new[start]` 已验 Some 保证 new_last≥new_start）与 live channel 跨回合滞留（segment 重臂+三退出臂全量 drain）均不成立；门禁=fmt 净 + clippy --workspace --all-targets 0 + 全量 cargo test 零失败 + 全目录 spec lint 零 WARN + lifecycle --code . 触约零 skip | 本轮内联（工作树待提交） |
| prompt 面评审（shadow-core prompt 面，13 findings） | 2026-09-26 | doc/review/shadow-core-prompt.md 13 findings（2 P2+4 P3+7 P4）全清偿 + 报告外新事实 4 条：PR-1/D1 组合器咽喉点卫生变换（五内容层过 `sanitize_trusted_content`——层标记伪造/`<system-reminder>`/`# Environment` 仿冒禁绝，标记唯一守卫；158「逐字节保真」收窄为标记结构精确+层内容可卫生变换）+ PR-2/D2 `{{TOOLS}}` 渲染面尖括号中和+换行单行化+50 行帽+MCP 工具名 `[A-Za-z0-9_-]{1,64}` 注册校验拒绝（取证：工具名无 server 前缀直透 wire，改写即断调用名，拒绝为唯一自洽臂）+ PR-3/D3 提示词尾行日期改装配时**本地日历日**入 `SessionPromptContext` 快照（`AgentLoop::date_memo` 单源冻结；`ContextManager` UTC wire_prefix 面不动，两日期源分离入 005/158）+ PR-5/D4 内建 general-purpose spec 描述单源（`builtin_default_spec` pub(crate)）+渲染器空描述省略 ": "+整行断言 + PR-6/D5 SDK 空注册表 panic 文案归真（指对空清单失败面+doc Panics，签名不动 034 不涉）；子代理空注册表 warn 诊断（可断言迷你 subscriber）+identity 空才 `SubagentError` 硬失败（纯推理形态放行，`compose_child_prefix` 返回 Result）+ PR-4 agents 截断文案独立常量 `AGENTS_LISTING_TRUNCATION_NOTE` + PR-7 层序图补 `<available_agents>`+SDK 第四装配点 + PR-8/D6 baseline 能力句去枚举留 web_fetch/web_search 条件句（双资产+golden 同步重生成）+ PR-9 CJK 守卫跨行字面量修复（in_string 跨行延续+raw string/块注释/字符字面量三态处理+续行负例守卫）+ PR-10/D7 SELECT_MEMORIES 与召回请求模板收编 texts.rs（字节不变，`recall_selection_request` 单源）+ PR-11/D8 `render_tool_listing` 单切片+收私有（zip 静默截断禁绝）+ PR-12 minimal 先判剖面再收集（环境收集零调用，省 git walk+which 探针）+ PR-13 层尾 trim 归一（消闭合标记前空行）/去 `PromptLayers::Default` 派生/序号首句边界（「数字+.」不作句尾）/资产 CJK+emoji 守卫扩全量七份/两处「eager prefix 经 neutralize」doc 归真 + N-4 "fixed eleven" 注释归真；新守卫 19 项；9 份合约修订同车（158/026/164/012/206/005/033/023/160）；门禁=fmt 净 + clippy --workspace --all-targets 0 + 全量 cargo test 零失败 + 全目录 spec lint 零 WARN | 本轮内联（工作树待提交） |
| 9696ba2 复审（20 findings 全成立全清偿） | 2026-09-26 | /code-review high（2 finder agent+主会话实读裁决，0 REFUTED）全清偿：日期单源结构化（父 `AgentLoop` 日期槽经装配单点装进 runtime，`with_session_date` 生产零调用证实原「同源」声明失真，跨午夜装配序分歧禁绝）+ 基线句真值化（「exact tool set」去 exact，与 50 帽共存；三副本+fixture 字节镜像）+ 工具名校验单源化（`shadow_core::tools::is_valid_extension_tool_name`：lua 桥接面接门、MCP 双入口共消费、`McpToolSkipReason` 分流接线告警假话）+ compose doc/`compose_child_prefix` doc/tool.rs rustdoc 错挂三处归真 + 组合拒绝臂补 `FailedWithRecords` 终末 stop 记录（`failure_stop_records` 与队列臂同源）+ 纯空白层空缺判定读卫生后文本 + 首句序号豁免收敛列表模式（红测打回串首-only 方案）+ CJK 守卫 raw string 体扫描+前缀边界硬化 + PR-12 守卫扩展与 spec 206 诚实化 + Full 臂借用化消二次深拷贝 + memo date 写一次 + 帽家族 `push_truncation_note` 单源 + `collapse_whitespace` 单源（`has_cjk_char` 同）+ sdk 测试临时目录泄漏消；新守卫 5 项；5 份合约修订同车（158/026/012/206/164） | 本轮内联（工作树待提交） |
| context 面评审（shadow-core context 面，9 findings+邻接） | 2026-09-26 | doc/review/shadow-core-context.md 9 findings（1 P2+3 P3+5 P4）全清偿，邻接项已被 a562233 AG-8 顺手清偿：CTX-1/D1 prune「部分回填」形态三臂改写（hook 拒绝已回填+批量被超时丢掉时公告 `tool_calls` 改写为已回填子集、保正文，仅 backfilled==0 维持删/清——store 恒满足 064 配对不变量，与 resume「保留已解析调用」全形状同语义，unsent-only 不动）+ CTX-3/D2 005 critical 场景改绑真实请求面（ScriptedProvider/CapturingProvider 跨轮捕获断言 system+tools 逐字节，重建场景绑 `toolset_changed_rebuild`→schema_bytes/指纹节；`wire_prefix` doc 降级 introspection helper，005 不再背书）+ CTX-4/D3 用户定夺修正转写走样（`ContextBudget::new` 收 resolved (window, max_output) 对，reservedForSummary=min(resolvedMaxOutput,20k)=CC `contextWindowManager.ts:31-34` 真语义——原实现误写 min(20k,window) 使 ≤20k 窗模型整窗被吞；deepseek/anthropic 触 20k 帽行为不变，openai 16_384 threshold 95k→98.616k）+ 动态最低窗口硬下限 `ensure_supported_window`（window ≤ min(output,20k)+13k 启动拒绝，报错含实际值与下界；run/interactive/sdk 三装配点接门，SDK `new_with_limits` expect+doc Panics）+ 装配序全链修正（output override 先于 window rebuild：CLI 胶水/harness/subagent build_child_loop_with/wire_runtime 主装配/memory 两子代理）+ CTX-2/D4 门闩重置范围注释归真（模块头/`Latch::reset`「/clear or /compact」→「/clear 重置、/compact 保留」，prd.md:153 收口，文本守卫 `test_latch_reset_docs_match_contract` 防复发）+ CTX-5 死分支删除 + CTX-6 `mark_prefix_sent` doc 单调语义+debug_assert + CTX-7 `values_hash` expect 响亮失败 + CTX-8 schema 双层缓存 doc 职责分清（真单源=`AgentLoop.schema_memo`）+ CTX-9 Latch/revision doc 限定作用域；新守卫 7 项；4 份合约修订同车（005/064/144/190）；门禁=fmt 净 + clippy --workspace --all-targets 0 + 全量 cargo test 3139 passed 零失败 exit 0 + 全目录 spec lint 零 WARN 零 ERROR + lifecycle --code . 四约全 pass + **实机验证（用户指令后补）**：根目录 shadow.toml 真实配置链（deepseek-flash，`context_window=1024000`，密钥走 .shadow.local）——`shadow config`/`doctor` 解析绿、下限门通过；headless `shadow run` 真实回合通；tmux 交互实机两回合（footer ctx 1.0% 解析正确；/status 首轮 n/a 排除语义正确、次轮 cache hit rate 98.43% 前缀稳定实机成立）；/quit 干净退出 session_closed+dream 落盘零残留进程 | 本轮内联（工作树待提交） |

### M3 R6 修复合约（096–103，沿 M3 R4/R5 类级纪律，已实现）

R6 八份合约全部为**类级约束**（完整缺陷族 + 表驱动 + 单源守卫，杜绝半完成形态）：

- **096 anthropic 工具 wire 翻译**（F1 HIGH）：`ToolRegistry::schema()` 产出 OpenAI
  `{type:function,function:{...}}` 形状被 anthropic `build_body` 逐字透传到
  `body["tools"]`，Messages API 要求 `{name,description,input_schema}` → 生产请求
  必 400；测试夹具用手写 Anthropic 形状掩盖。→ `translate_tools` 单源 + 测试夹具改
  生产形状 + ToolRegistry→build_request→build_body 端到端 wire 守卫 + 畸形条目跳过降级。
- **097 subagent 结果预算**（F2+F6）：`ResultBudget` 对同一份文本（TextDelta 事件 +
  final 注入）双计费 → >900 token 输出注入父会话为空；且按字符直减无 CJK 加权 →
  上限 4× 欠收。→ final 从已计数事件流派生（非重复计费）+ 空事件流独立回退预算 +
  `estimate_tokens` CJK 加权计费（复用 compaction 单源）+ 字符边界截断。
- **098 压缩摘要上限执法**（F5+F7）：`truncate_tokens` 固定 `cap*CHARS_PER_TOKEN`
  对 CJK 4× 超帽（80k 字符=80k token 进上下文）；session-memory 策略不施加 cap、
  与 full 分支不一致。→ truncate 按 `estimate_tokens` 加权口径（复用 is_cjk 单源）
  + session-memory 施加 `SUMMARY_CAP_TOKENS` + 两策略 cap 一致性守卫 + cap 单源。
- **099 失败轮次角色交替**（F4）：provider 失败后 `drive_turn` 只 push Error 事件、
  不注入 assistant 消息 → 下轮 user 后 `[user,user]` 相邻（参考 claude code
  `createAssistantAPIErrorMessage` 注入）。→ drive_turn 失败路径注入 sent 的
  assistant 错误占位 + Cancelled/TimedOut 不注入守卫 + 去重。
- **100 anthropic 韧性**（F9+F10+F11）：warm-up `truncate(1)` 丢消息级 marker → 只
  预热 system+tools 前缀 + tool-优先会话 warm-up 400；缺 CircuitBreaker 集成；
  并发首请求双发 warm-up。→ warm-up 保留 marker 前缀且 wire 合法降级 + breaker
  集成（成功/永久客户端错误不记 failure）+ 单 critical section 并发互斥
  （WarmupState::Warming 中间态）。
- **101 subagent 生产接线**（F3+F13）：`task` 工具生产零接线恒 SubagentUnavailable；
  `TaskRunner` 裸 prompt 若是合法 JSON 字面量（`"hello"`/`"42"`/`["a"]`）被误剥离。
  → CLI build_agent 单点附件 context.subagent（默认 general-purpose spec）+ 非
  对象 JSON 原样透传 + 三模式共享接线守卫。
- **102 压缩生产触发**（F8）：`micro_compact`/`should_compact` 全无生产调用方，
  TIME_BASED_IDLE 与 AUTOCOMPACT_GUARD 架空。→ run_turn 起始驱动（微压缩先行短路
  → 自动压缩 → provider 请求）+ CLI build_agent 单点装配 Compactor + 压缩失败
  尽力而为不中止轮 + 单轮一次压缩上限。
- **103 memory 硬化 + 死面收敛**（F12+F14）：MemoryStore 条目名未清洗 → 路径穿越
  面；anthropic 独立 `SUMMARY_TOKEN_CAP` 与 core 的 SUMMARY_CAP_TOKENS 双 20k 漂移；
  `is_warmed_up`/`latch_snapshot` 零消费者。→ `safe_topic_name` 消毒单源（append/dream
  同源，拼接前拦截）+ 跨 crate 摘要 cap 单源收敛 + 死 API 逐项 grep 确认后删除 +
  守卫防回潮。

所有 8 份合约已通过 `agent-spec lint --min-score 0.7`（7 份 100%、102 为 96%，
零错误），**已实现**（8/8 lifecycle 零 skip，见 R6 行）。实现顺序：096→097→098→099→100→101→102→103（依赖链）；
每份绑定 `测试:` 选择器后跑 `agent-spec lifecycle --code <crate> specs/shadow-NNN-*.spec.md`
验证再提交，跨 crate 用 `--code .`。

R7 修复合约全部为**类级约束**（非实例绑定）：每份完成条件约束整个缺陷类并表驱动枚举 + 结构守卫，兄弟路径在同一份合约内封死而非等下一轮。R7 最高危：进程替换 `<(...)`/`>(...)` 绕过 execpolicy（063，完整 shell 执行形态表：裸/双引号 `$()`、反引号、`<()`、`>()`、`2>()`、参数展开内嵌、heredoc + 负例算术/引号惰性）；
resume 悬挂 ToolCall 永久报废会话（064，重建 well-formedness 不变量 + 生产内建断言）；交互模式从不持久化用户提示（065，全 CLI 注入模式持久化对称性，run/interactive 对称、rpc 无存储显式豁免）。接线断层：compaction/fork 零生产调用者（066，机制可达性守卫）；
`InterruptBehavior::Block` 零消费（067，ToolDefinition 全字段消费守卫）。效率存量：core（068：spill 计数携带免读盘/build_request 增量/last_events 错误专用/诊断有界）、execpolicy（069：单次拆词 + 判定路径不二次拆词）、
cli（070：resume 单次加载）、tui（071：渲染缓存 + 失效完备）。**072 工作区不变量守卫**：四类跨合约类级守卫（零生产调用者 / resume 重建配对不变量 / CLI 提示持久化对称 / ToolDefinition 字段消费）提升为 CI 常驻，不绑定单一修复合约，任何新代码违反即 `cargo test --workspace` 失败。

## 校验状态（2026-08-13）

| 检查 | 结果 |
| --- | --- |
| 34 个合约 `agent-spec lint --min-score 0.7` | 全部通过，Quality 100%，零警告零错误 |
| `agent-spec lint-knowledge --knowledge knowledge --gate` | 26 docs，0 findings，exit 0 |
| `agent-spec requirements graph --gate` | exit 0 |
| `agent-spec requirements plan --gate` | exit 0 |
| `agent-spec guard --spec-dir specs` | lint 全过；测试验证为 skip（尚未实现代码绑定测试，属预期） |

> 合约当前为**实现前评审产物**（draft）：`lifecycle` / `guard` 的测试验证会显示 skip，
> 直到实现阶段把 `测试:` 选择器绑定到真实测试函数（`agent-spec` 标准流程：草稿 → 评审 → 实现绑定 → lifecycle 通过）。

## 排期

| 里程碑 | 合约 | 相对周期（参考，PRD §15） |
| --- | --- | --- |
| M1 核心循环 | 001-011 | 0-6 周 |
| M2 扩展层 | 012-024 | 6-14 周 |
| M3 智能层 | 025-028 | 14-20 周 |
| M4 远程与企业 | 029-034 | 20-26 周 |

## 实现进度

| 里程碑 | 状态 | 日期 | 验证 |
| --- | --- | --- | --- |
| M1 核心循环（001-011） | 完成 | 2026-08-14 | 11/11 lifecycle pass，143 tests |
| M2 扩展层（012-024） | 完成（三轮评审修复闭环） | 2026-08-14 | 13/13 lifecycle pass，291 tests |
| M3 智能层（025-028） | 完成 | 2026-08-15 | 4/4 lifecycle pass（026: 6/6、028: 9/9、027: 9/9、025: 8/8），workspace 336 tests，clippy/fmt/doc 零警告 |
| M4 远程与企业（029-034） | 完成 | 2026-08-15 | 6/6 lifecycle pass（029: 6/6、030: 5/5、031: 7/7、032: 6/6、033: 7/7、034: 6/6），workspace 405 tests，clippy/fmt/doc 零警告 |
| 评审修复收敛（035–145 + PRD 遗留 129/130） | **完成（全部闭环）** | 2026-08-23 | 111 份修复合约全部 lifecycle 零 skip（M1 R3–R8 / M2 R1–R4 / M3 R1–R13 / M4 R4–R9 + TUI/收尾），HEAD debda5f：workspace 1269 tests / clippy / fmt 零警告 |
| 027 修订 + 178（/compact 对齐 CC + LLM 摘要根治 + /clear） | 完成 | 2026-09-01 | 027 原地修订（LLM 摘要生成器 `LlmSummaryGenerator` 兑现已定决策 + `Compaction.summary` 落盘 session v7 + `/compact [instructions]` + spinner/清屏 CC 对齐）+ 066 修订（fork_at=0：child 首事件即压缩边界，父文件可 resume，根治 resume 重放被压缩历史）+ 173 词汇表措辞精确化（variant 冻结≠字段冻结，summary 字段唯一例外）+ 新建 178（/clear + /reset + /new：fork-at-zero 新会话文件 + TUI 折叠 + 计数归零）；lifecycle 027:12:12 / 066:9:9 / 173:19:19 / 178:5:5 零 skip；workspace 1812+ tests / clippy --workspace 零警告 / tmux 实机验证 /clear |
| 180（记忆质量重设计：实现闭环） | 完成 | 2026-09-02 | 用户对 CC 2.1.212 取证（doc/reference/memory-mechanisms-comparison.md）定夺四环重设计：A 提取提示词四件套（160 修订）/ B 主代理记忆素养段（160 修订）/ C dream 升级 LLM 反思 + 纯代码 pass 替换删除 + grep_recall 死面删除（025 修订；092 废除=日期归 LLM 用户定夺；103/118 注记不变量迁移）/ D 索引读时截断检测+WARNING（160 修订）/ E 每回合预取召回（160 修订）/ TUI 黄色 dreaming... 随起随灭 + 类型化事件 DreamStarted/DreamFinished/MemoryRecallInjected + settle 后置步 + [memory] dream_max_turns/dream_timeout_secs 两键（180 新建）；全部用户逐项定夺；实现闭环：protocol 三事件变体（DreamStarted/DreamFinished/MemoryRecallInjected + injected_reminder_text 单源）/config 八键（+dream_max_turns=30、dream_timeout_secs=120）/提取提示词 CC 四件套逐字重建 + dream 反思 prompt 资产（两副本守卫）/纯代码 DreamPass+grep_recall 退役删除（settle 后置步承接 103/118 不变量）/每回合预取召回（多词触发+小模型选 ≤5+零等待消费+64KiB 会话帽+surfaced 去重）/索引读时双帽截断+WARNING+时间线 notice/主代理记忆素养段/TUI 黄色 dreaming... 事件投影随起随灭/退出臂 drain→LLM dream（dream_timeout_secs 上限）；lifecycle --code . 025=12:12、160=37:37、180=11:11 零 skip；workspace 1859 tests / clippy --workspace --all-targets 零警告 / fmt 通过；lint 七 spec 100%（103 的 7 条 WARN 为 HEAD 既有）|
| 202/203/204（LSP 客户端底座 / 管理器·工具·配置 / 诊断注入·Edit-Write 挂钩·全系统装配） | 完成 | 2026-09-16 | 三提交 8263e08/8d2319b/d209d30；lifecycle 202=26、203=23、204=19 零 skip；tmux 实机三链路（真 rust-analyzer documentSymbol / write→诊断注入 / 退出足迹归零）；wire v17 |
| 202/203/204 评审修复轮（/code-review high 53 findings，两期收口） | 完成 | 2026-09-16 | 期 1 e0f5b50：正确性 34 项（传输健壮性/协议语义/诊断管线/装配回收，含 3 critical）；期 2：P2+测试 19 项（C13-C17/C20 路由与可观测面收口+溢出精确计数+恒等函数退役；D3 rpc 回收臂+D6 装配单源 attach_lsp_faces；E1-E7 测试质量七项+mock 触发面方法化+fall-through 语义修正）；spec 204 两处显式修订留痕（溢出标注/可观测语义改陈旧丢弃计数）；lifecycle 七合约 97 verdicts 全 pass 零 skip；workspace 2603 tests / clippy --all-targets 零警告；tmux 冒烟三链路复验（诊断注入/resume/退出回收）+ C1 信任门实机负例 |
| 202/203/204 修复复审轮（/code-review high 复审两 fix commit，24 findings 两期清偿） | 完成 | 2026-09-17 | 2 finder agent 27 候选 → 主循环逐条验证 24 定谳（18 CONFIRMED + 6 PLAUSIBLE）/ 3 REFUTED；任务书 .planning/2026-09-17-lsp-review2-fixes/（五要素自包含）；期 1 正确性 13 项（#1 诊断 emitted==0 整轮吞回归根修+零交付不变量 / #2 bounded(256)+Semaphore(64) 背压恢复 / #3 尺寸门 presence-probe 化 / #4 git 过滤 canonical 喂入+仓库内 symlink fatal 二层根因 / #5 parse_args bounded_str / #6 溢出精确计数 54 / #7 崩溃立即判死 / #8 注释如实化 / #9 幻觉路径存在性 / #10 扩展名归一化单源 / #11 D1 守卫函数体切片）；期 2 质量 11 项（#12 spec 203 四条修订留痕 / #13 connect_with 单源握手 / #14 reap_lsp 单点+结构守卫 / #15 门下沉 request/notify / #16 open_on_client / #17 mock exit 词汇退役 / #18 gate 助手 / #20 墙钟窗退役 / #22 死 tempdir / #23 forgotten LRU(4096) / #24 check-ignore 先行）；单提交 3c46750（#4+#24 与 #3+#16 同函数群融合，期 1 中间态物理不存在不做 hunk 拆分；行原载 2d98608 为 amend 前哈希，dev-plan 行随提交 amend 后为 3c46750）；lifecycle 七合约 104 verdicts 零 skip；workspace 2615 tests / clippy --workspace 零警告；tmux 冒烟三链路复验 + C1 信任门双路径（实机事实修正：全局层=<HOME>/.shadow/shadow.toml、lsp.servers 属安全键 project 层恒剥） |
| 204 修订轮+修订提交复审修复轮（6269df1 评审 15 findings，两期清偿） | 完成 | 2026-09-17 | 6269df1 原地修订（D2 cache 归因证伪修正：drain 加密为每次 provider 请求组装 CC parity + TUI 诊断详情 + wire v17→v18 additive 字段；2626/0+lifecycle 30:30）→ /code-review high 15 findings（14 CONFIRMED+1 PLAUSIBLE 0 REFUTED，任务书 .planning/2026-09-17-review-6269df1-fixes/）→ 期 1 633dc6b 正确性/文档/测试质量 11 项（#1 TUI 明细行测量漏 2 格缩进 185 类根修+守卫双断言 / #2 versioning 注释谎称 min 18 门改如实 / #3 severity-less 兜底 diagnostic(s) 计数空 summary 判据消歧 / #5#12#14 preview 单行化+零重复分配 / #6 文档夹具分号改逗号 / #7 空置断言换夹具内 token / #11 severity_bucket 单源 / #13 count_phrase 入 shadow-protocol text.rs 三站迁移 / #4 spec 选择器补洞四测试）+ 期 2 6dbefed 结构 3 项（#8 DrainedRound 退役 drain_block 直产透传类型 / #10 emit_tail_injection 单源四站迁移 lazy 次序归一 / #15 arm 委托）；双向证伪四连红证（#1/#7/#3/#5 摘除即红复原则绿）；spec 204 决策条留痕三则+新场景 7（30→37）；workspace 2630 tests / clippy --workspace --all-targets 零警告 / fmt 净；lifecycle --code . 204=37、002=7、160=46、172=22、174=20、010=7、034=6 全零 skip；wire v18 |
| 205/206/207（极简模式：启动剖面 / prompt 与工具面 / 发现面闸门） | 立约完成（待实现） | 2026-09-17 | 研究真源 doc/reference/cc-minimal-mode-research.md（D1-D5 已定夺 + 09-17 四定夺：三合约拆分 / 不新设显式放行旗标——shadow 无 CC 式承载物 / fork-at-zero 与子代理继承剖面不阻断 / 四模式 interactive·run·rpc·serve 全接受含 serve）；205 剖面骨架（`--minimal`+`SHADOW_MINIMAL=1` OR→dispatch 收口折叠 `StartupProfile`（**类型定义于 shadow-protocol 与会话头字段同源，core 反向依赖 cli 红线规避**）穿层、会话头 `startup_profile` 字段 + wire bump、resume 按标记还原、bash 子进程 env 剥除、**极简无子代理派生（fork-at-zero/rewind 继承剖面，无子代理继承面）**、**剖面可见性=TUI 状态栏紧邻 mode 段 + WebUI 会话头显示 minimal 标记（Full 零标记；CC bare 无指示，shadow 反其道显示）**、Full 逐字节不变守卫，16 场景）；206 prompt 与工具面（baseline-minimal.md 资产、组合点四发现层置空 + 发现器零调用、`search_hint()` 单行全工具守卫、**六核心件收窄 bash/read/edit/write/glob/grep——无 task 即极简无子代理派生（09-17 用户定夺，对齐 CC bare 默认清单；排除 task/ls/apply_patch/ssh/todo/web_search/web_fetch，todo 排除与注入器旁路互洽）**、注入器旁路（LSP 零产出归 207 不重复断言）、**三许可模式 ask/allow/never 语义与状态栏 label 照常（极简不放权）**，12 场景）；207 发现面闸门（指令/记忆+dream/skills/agents/hooks disable_all/MCP/LSP/Lua/keyring/预取全关于装配层、领域 crate 零改动、压缩族 027/198-201/173 保留且重组沿用剖面、keyring-only 凭据显式报错、**命令面按剖面过滤（09-17 用户定夺：被禁功能域斜杠命令视同未注册——/dream /remember /mcp 不进补全菜单硬敲报未知命令，偏离 CC 零闸语义；保留集 status/help/compact/effort/rewind/clear/reset/new/resume/exit），18 场景）；三合约 lint Quality 100% 零警告零错误，全库 lint No issues found，graph + requirements 门禁过；依赖 205→{206,207}，估算 1d+2d+2d |
| 205 实现闭环 + 评审修复轮（/code-review high 12 findings 全清偿） | 完成 | 2026-09-17 | 实现闭环 8aee168（剖面骨架：wire v19 additive 头字段、四入口穿层、fork 继承、bash env 剥除、TUI/WebUI 可见性、16 场景）→ /code-review high 双源评审（主循环 8 角度内联 + 1 fresh-eyes agent 并行，12 findings = 8 CONFIRMED + 4 PLAUSIBLE，agent 候选 1 项驳回）→ 修复轮全清偿：F1 装配序恢复（组装装载 lazy 去重集先于 resume 种子，run+interactive 双脸，AgentLoop 增 `lazy_injected_count` 只读查询+零调用者 allowlist 带理由钉回归）/ F2 SHADOW_MINIMAL 剥除收口 `strip_session_env` 单源（local_shell+沙箱 run_with_timeout 双脸，沙箱真执行测试）/ F3 会话解析回校验之后（分类启动失败零会话文件，集成测试钉定）/ F4 resume_into_session 重注入剖面标记 / F5 状态栏 minimal 标记按实测定价先于 131 硬地板与 182 effort 让位（30/32/40 三宽测试）/ F6 help 文本如实化（骨架实况+206/207 指向）/ F7+F8 空置穿层参数链拔除+spec 修订二/三留痕（组装层消费随 206/207 同批）/ F9 非会话五子命令拒绝 --minimal（NO_FLAGS 扩+serve 清单不含，单元+集成双测试）/ F10 fork 头解析单源 parse_header（坏词响报 Corrupt+缺键读 Full，inherited_parent_profile 部分解析器退役）/ F11 测试 SAFETY 注释按 std unsafe 契约如实化（对齐 mcp/ssh/lua 先例）/ F12 `as_str` 词汇锁步测试钉 serde 线词+TUI 标记改 as_str() 单源；spec 205 修订留痕三则+新场景 6（16→22，rpc 场景改述 `test_minimal_rpc_folds_with_zero_persistence`）；lifecycle --code . 205=22:22 零 skip；workspace 2661 tests / clippy --workspace --all-targets 零警告 / fmt 净 |
| 206 实现闭环（极简 prompt 与工具面，12 场景） | 完成 | 2026-09-17 | d2cefb1（7 文件 +985/−22）：baseline-minimal.md 资产（include_str! 单源、身份句+安全策略+精简 Harness、零 emoji）+`BaselineSource::BundledMinimal`；**search_hint 落地为 tooling/search_hint.rs 独立 `SearchHint` trait（D2 机制修正：原「Tool trait 必需方法」与 206 Allowed 冲突——trait 在 tools/mod.rs、37 impl 站点含 mcp/lua/lsp/sandbox 测试替身在 Allowed 外；独立 trait 无默认实现+14 内建 impl 同 crate 孤儿规则全落 Allowed 内+`hinted<T: Tool+SearchHint>` 泛型约束=六件编译期穷尽+守卫测试穷举与注册表名单相等断言，spec 本体零改动）**；`SearchHintTool` 装配期包装器（只换 schema description，执行层零感知、编排属性 clone 保留）；`minimal_core_registry()` 恰六件 bash/read/edit/write/glob/grep；run() 按剖面收窄+web 注册面 Full-only；`apply_memory_instructions_for_profile`（Minimal 零调用 memory resolver；interactive.rs/serve.rs 调用面保持 Full 委托签名不动归 207）；`apply_project_instructions_with_globals` Minimal 分支（早退零发现器零 lazy）+`SessionPromptLayers.startup_profile` 穿 late-toolset 重建；turn.rs:313 todo 提醒注册面守卫一行（Allowed 唯一改动点）；权限管线 5 组合矩阵测试（npm install lodash=Ask 分类/echo=启发式 Allow/never 只拦 would-ask）；Full 三面逐字节守卫（prompt golden+工具清单 golden+wire description=pinned pair）；spec 修订：Allowed 条目改纯路径行+HTML 注释（**行内中文括号破 glob 解析，16-phase1/193 先例三度复发，205 spec 同款潜伏待 docs 批次**；207 同款预防修订）；lifecycle --code . 206=13:13 零 skip（--change-scope staged 边界实测首启）；workspace 2673 tests / clippy --workspace --all-targets 零警告 / fmt 净 / 205 lifecycle 无回归；开放=207 未实现（serve/rpc 组合缺口已记 findings，207 立约时按 6b3566a 前例处置） |
| 206 评审修复轮（/code-review high 4 findings 全清偿，4 CONFIRMED 0 REFUTED） | 完成 | 2026-09-18 | d2cefb1+156ebbd 评审（8 角度主循环内联 + 唯一 1 个 rust-expert agent 批量 verify 双源一致，用户约束「最多 1 agent」；范围基线 rev-parse 实证 docs 行与代码提交分判）→ 修复轮全清偿：F1 头条=run 模式 resume 装配吃旗标剖面非会话头剖面（registry 收窄/web 闸/prompt 组装三面全消费 lib.rs 旗标折叠参数、resolve_session 后置且不回绑，破 036 byte-parity+缓存前缀第一法则，与 run.rs:404/2143 权威 doc 矛盾而 interactive.rs:521 已消费——修=resume 目标解析前移装配之前（--continue 空库/坏 id 错误文案与退出码逐字不变仅时机前移对齐 184 F5 fail-fast）+`effective_startup_profile` 可测折叠 helper（resume 折叠头剖面双向/fresh 折叠 launch/header 不可读静默延后种子失败面）+四消费点改吃 `effective_profile`，205 F1 装配先于种子次序与 F3 零会话文件纪律不动）/ F2=turn.rs 守卫从名字在场改内建身份 `ToolRegistry::is_builtin`（新访问器：extension_tiers 无读面+Tool trait 无 as_any；测试实证 register_extension_replacing 对内建占名 `RefusedByBuiltIn` 内建不可替换——is_builtin 语义更稳；扩展同名 todo 不再安装 174 边界）/ F3=`test_run_resume_effective_profile_follows_header` 四断言补 oracle（旧测试只断言 LoadedSession 数据在场、注释宣称行为零覆盖=F1 在 2673 绿下存活的结构原因）/ F4=`std::mem::forget(guard)` 退役改 `_guard` 绑定（TempDir Drop 恢复，文件内唯一 forget）；rollout 增 `SessionStore::header` 只读 API（typed 解析单源 parse_header 复用、纯只读零格式变更）+直测 3 断言；spec 206 修订：Allowed 增 rollout/store.rs+tools/mod.rs 两纯路径行（注释承载注记）+决策条二则+场景 2（12→14，修复轮两测试名逐字对齐；决策条首 token 须为场景题子串的 lint 教训再证）；lifecycle --code . 206=14:14、205=22:22 全零 skip；workspace 2677 tests / clippy --workspace --all-targets 零警告 / fmt 净 / lint 双净 No issues found |
| 207 实现闭环（极简发现面闸门全集，18 场景） | 完成 | 2026-09-18 | 闸门全收束装配层、领域 crate 零改动：指令/记忆/skills/agents 沿 206 分支与 `_for_profile` 变体（记忆 Minimal 早退于 `open_memory_store` 之前——store 目录零创建/设置零解析/索引零读，recaller 得 `(None,None)` 自然零抽取零 dream 零 recall）/ hooks=组装后 `disable_all(true)` 零执行等效面（章节误配仍 fail-startup）/ MCP=`wire_mcp_into_registry` 调用点闸+`mcp_background_wiring_for_profile` 包装器（Minimal 零声明读零握手 spawn 零保留位零重组合）/ LSP=`wire_lsp_into_registry`+`attach_lsp_faces` 双调用点闸（零路由零编辑钩零诊断源零 spawn）/ Lua=experimental_lua 视同关闭 / keyring=CLI 实证从未安装 keyring store（`with_keyring` 零调用），Minimal 于 keyring 源臂与无源回退臂显式报「不回落 OS keyring」凭据错误、env/auth-file/配置键链照常 / 预取=title 走 `maybe_auto_title_for_profile`（run+interactive 双点）、watcher 走 `spawn_config_reload_debug_watcher_for_profile`（--debug 也不启）/ **命令面三点一线**：`dispatcher_for_profile`（Full=stock 原样、Minimal=default+register 保留集五 builtin）+`completion_slash_entries`/`host_args_notice` profile 参数化+Mcp/Dream/Remember 三臂 Minimal 下落 `dispatcher.dispatch` 同形未知命令（route_submit 签名零动）/ interactive `build_agent` 前移 `effective_startup_profile` 折叠（205 会话头语义贯穿装配闸门，Full 折叠=launch 逐字节等效）/ 压缩族照常：`compact_session` 在 Minimal 会话完整工作、压缩后系统提示词逐字节保持 baseline-minimal 三段式 / serve.rs `assemble_driver` 全闸（205 已收 profile 参数的 206 决策行预告缺口）；**wrapper idiom 零 ripple**：`build_provider/resolve_provider_key/apply_hooks/discover_agent_specs/spawn_config_reload_debug_watcher` 五件走 `*_for_profile`+Full 委托，rpc 五调用点与 doctor(lib.rs) 原样（rpc::run 无 profile 参数=205 修订既定，排除范围含传输面）；shadow-commands 仅 `Builtin` 重导出可见性；结构守卫 needle 三处同步（invariant_guards 二处+shadow-server/serve.rs 一处，意图不变）；205 pty e2e 补 hermetic 全局层内联键（keyring 闸使无凭据装配 fail-fast）；18 测试全落 run.rs(14)+interactive.rs(4)；spec Allowed 纯路径行+HTML 注释承载注记；lifecycle --code . --change-scope staged 207=19:19、205=22:22、206=14:14 全零 skip；workspace 2695 tests / clippy --workspace --all-targets 零警告 / fmt 净 / lint Quality 100%；开放=无（205/206/207 三合约全部实现闭环） |
| 207 评审修复轮（/code-review high 4 findings 全清偿，4 CONFIRMED 0 REFUTED） | 完成 | 2026-09-18 | 56657ca 评审（8 角度主循环内联 + 唯一 1 个 rust-expert agent 批量 verify 双源一致；范围基线 rev-parse 实证）→ 修复轮全清偿：F1 头条=会话内 `/resume` 把 `model.startup_profile` 重指目标会话头剖面（205 F4 显示面）而命令面冻结于 loop 启动——Dream/Remember/Mcp 三臂+host_args_notice 读活 marker、dispatcher/菜单却吃 boot 值，Full 启动→resume Minimal 头会话后 /dream /remember 走 Minimal 守卫臂却经冻结 Full dispatcher 渲染成功形 builtin 回执（"…triggered"）且真实动体被跳过=假确认零写入，/mcp 报未知而 servers 实际已接线（守卫读活值×能力冻结 boot 的根耦合）——修=event_loop 冻结 `command_profile` 单值构建 dispatcher+completion 并穿参 submit_route（新增参数），四消费点改吃冻结值，三臂守卫注释载 205 F4 互作用（resume_into_session 零动，test_resume_switch_repoints_profile_marker 保持绿）/ F2=`spawn_config_reload_debug_watcher_for_profile` 生产零调用死 wrapper（interactive 内联闸+Full wrapper，207 提交消息宣称「watcher 走 _for_profile」与机制不符）——interactive 改走 _for_profile wrapper（wrapper idiom 归一），invariant_guards needle 同步 / F3=`dispatcher_for_profile` 循环内不可达守卫（denylist 仅 dream/remember×手列五件 allowlist 极性错位，stock 新增 builtin 会被 Minimal 静默缺席且测试只钉子集）——枚举镜像 stock 全表由谓词过滤（谓词回归生产过滤位零死代码）+`test_minimal_command_surface_filtered` 全集等价断言（stock 名单−过滤集==Minimal 名单，新 builtin 未入枚举即红）/ F4=Minimal 下三入口 flags 死算仍可 fail-startup（`flags_from_config` 非布尔/未知名 Err+过期旗标 stderr 警告照发，唯一消费者 wire_lua 已闸，对照 hooks 保留校验有明文意图 flags 无）——计算随 wire_lua 一并收入剖面闸（「experimental channel 视同关闭」贯通到 flag 态），assert_call_gated_207 三针钉 flag_state_from 调用点于三文件；驳回 1=pty fixture 全局键「污染所有 pty 测试」误判（`spawn_shadow_with_args_in` 仅 1 调用点=--minimal 测试专用，hermetic_root SEQ 唯一目录零跨测试泄漏）；教训=候选影响面陈述（「影响所有 X」）落笔前先 grep 调用点数量；新测试 `test_resume_swap_keeps_command_face_on_boot_profile`（submit_route 全参 harness、命令面×marker 双向分歧 oracle：Minimal 面报未知/Full 面跑真实臂 None recaller 报禁用文本）；spec 207 修订：决策条「命令面冻结与 Lua flag 态」+场景（18→19）；lifecycle --code . --change-scope staged 207=19:19、205=22:22、206=14:14 全零 skip；workspace 2696 tests / clippy --workspace --all-targets 零警告 / fmt 净；开放=无 |
| 208 实现闭环（子代理预算/收割/结果三缺陷修复，21 场景） | 完成 | 2026-09-18 | 三缺陷实机取证（会话 01a0aecc 两次委派：119s 超时 rounds:0 现场全丢；7270 token 报告被抹成 21 字符开场白 ok:true 无标记）+ 用户两轮纠偏定案（否决 600s 固定默认——重活必不够，固定默认只是挪悬崖；自查轮撤回「CLI 死旋钮」误判——child_boundary_from run.rs:1968 五调用点全入口已接线，陷阱真身=orchestrator 外层 120s 掉 task future 连 SubagentStop 都丢=188-F1 丢失形态后门重演）→ **D1 预算解耦**：admission_from_context（exec_timeout−1s）改仅排队限时（快失败带记录，188-F3 原样），运行预算只来自 ChildBoundary.turn_timeout 默认 None=无界（逐步有界=STREAM_IDLE_TIMEOUT 30s+每命令 exec 超时，失控面与父会话同构 config lib.rs:1370 无界拼法同源）；新键 `[agent] subagent_turn_timeout_secs`（0=显式无界）进 SessionLimits，child_boundary_from 与 SDK harness 换源，`[agent] turn_timeout_secs` 回归父循环专用；ToolDefinition 增 `self_bounded` 旗标（def() 助手默认 false、TaskTool true，23 处字面站点机械补字段含 mcp/lua/lsp adapter 与测试），orchestrator 豁免臂与 block/ask_gated/parks 同构、守卫纪律 declaration-not-name-match / **D2 收割统一**：内部超时（LoopError::TimedOut，display 恰为日志所见 "turn timed out"）与通用 Err 臂均收割 child.last_events（cap→attribute→renumber→live_send→extend，不滤 Error——失败原因 live 面可见且 subagent origin 本就落盘），finish_gated 聚合的 SubagentUsage rounds/tokens 真实化；turn 2..N deadline 弃外部 tokio::timeout（掉 run_turn future 跳过终局化段，last_events 只在 loop 收尾留存 turn.rs:407-413=上一轮残影）改 with_turn_timeout 内部重装绝对余量，超时走子循环终局化路径，188-F4 防 N×预算逃逸动机由绝对锚等价保留 / **D3 结果预算分账**：TailBudgets 两遍计费——文本先（SUBAGENT_TEXT_TOKEN_CAP=8000，实测 7270 token 报告全量存活）、载荷后（ToolResult::Inline/ToolCall args/Error 共用 RESULT_TOKEN_CAP=1000 不变），截断标记 TEXT_TRUNCATION_MARKER 追加最后文本事件→capped 流派生的注入面与事件面逐字节同源（105 两条禁止做原样保留：不许被抹文本新预算回落、不许双面漂移）；105 修订条=计费序修订+常量保留；187 修订条=收割保证从 cancel/empty 扩展到 timeout/error/deadline，摘要落盘策略不动；测试 21 选择器（收割三路径/预算分账与独立性/标记双面/7000 token 长报告/豁免双控制/新键解析与 0 值/队列独立快失败含 1.6x 确定性 slack 分析）+105 五回归+187 回归；教训=外部包裹 vs 内部重装的可观测性差异（收割前必须先让超时走有终局化的路径）；lifecycle --code . 208=21:21 零 skip、187=25:25 零 skip、105/026 无回归；workspace 2708 tests / clippy --workspace --all-targets 零警告 / fmt 净 / lint Quality 100%；开放=无 |
| 209 评审修复轮（253a7b5 /code-review high 5 findings 全清偿，4 CONFIRMED + 1 前史遗留机制确认，1 候选驳回） | 完成 | 2026-09-18 | 253a7b5（208 实现）评审（8 角度内联 + 唯一 1 个 rust-expert agent 批量 verify 双源一致）→ 修复轮全清偿：F1 头条=队列预算下溢回退无界——admission_from_context 的 `checked_sub(1s)` 在 ctx timeout ≤ 宽限时返回 None 使并发闸排队完全无界（188-F2/F3 形态倒置；且证伪其 doc「None 仅当 embedder 剥掉默认」——ToolContext.timeout 是非 Option Duration，不存在无超时上下文；可达路径=exec_timeout_secs=1 或亚秒 Duration）——修=签名改返回恒正 Duration、下溢钳 MIN_QUEUE_BUDGET=1ms 走常规带记录快失败，run_at_depth 死 None 臂删除 / F2=四处陈旧权威注释（run_at_depth 门禁「排队计入边界预算」/admission doc「boundary 无超时时」/run_child doc「queue-adjusted」/expect reason 同措辞）随 F1/F3 同 hunk 重写单源 / F3=截断标记逐 slice 追加无去重，多轮长报告注入面双标记——TailBudgets 增 marker_placed 旗标每委派至多一次（首截断点标记，后续丢弃文本静默），test_event_text_capped_to_result_budget 原「后续 delta 仅标记」钉死双标记语义按新约修订 / F4=收割尾分类 Error message 被载荷预算清空（前轮工具结果耗尽 900 token 后 "turn timed out" 成空串，与 D2 注释主张矛盾）——take 抽 take_within 原语 + take_with_floor（ERROR_MESSAGE_FLOOR_TOKENS=100 保底，计费 saturating 零透支），充足预算时原语义原样 / F5=ReasoningDelta/ReasoningText 绕过全部预算（streamed_text_mut 只盖 TextDelta/AssistantText；旧 cap_events 同洞=前史遗留非 208 回归）——protocol 增 streamed_reasoning_mut（与 text 同构双形态）+ TailBudgets 第三独立预算 SUBAGENT_REASONING_TOKEN_CAP=2000（报告 8000 > reasoning 2000 > 载荷 1000），observability 面截断不加标记不注入；新测试 5 选择器（队列下溢有界含 join! 轮询序确定性分析/标记唯一/错误保底双断言/reasoning 封顶/reasoning 三类独立）+1 修订；驳回 1=TailBudgets::cap 返回 bool 全调用点忽略（纯死 API 面零可观察效果）；核对无问题面=50k spill 限容纳 8000 token 报告/ChildBoundary 两构造点全接线/with_turn_timeout(ZERO) 走终局化 188-F4 无逃逸/last_events 仅失败轮留存无重复收割；spec 209 新约 16 场景（替身元数据须入结构化 Test 块，独立行不识别的教训再证）；lifecycle --code . --change-scope worktree 209=17:17（16 场景+boundaries）、208=21:21、187=25:25、105=5:5、026=6:6 全零 skip；workspace 2713 tests / clippy --workspace --all-targets 零警告 / fmt 净 / lint No issues found；开放=无 |
| 211 实现闭环（子代理运行日志持久化：append_batch 单点分流 + 会话子目录自包含日志族，14 场景） | 完成 | 2026-09-18 | 取证定谳=子代理逐轮明细零落盘（父文件每委派仅 start/usage/stop 三行摘要；白名单 persists_mid_turn protocol/event.rs:1019 过滤于四传输共用单点 append_batch rollout/store.rs:497，而 TUI live channel 经手全部子代理事件=只丢在写边界）；用户两硬原则（不扩主 agent 日志 P1 / 子代理日志与主日志可关联 P2）+ 三定夺（会话子目录布局/全量自包含/仅落盘无查看面；CC sessionPaths.ts:87-89 `agent-<agentId>.jsonl` 同构基线）；实现=protocol/subagent_log.rs 新文件 `SubagentLogHeader`（format="shadow-subagent-log" v1 独立文件族，不复用 SessionHeader 防冒充 fork 会话，wire 零 bump）+ append_batch 单点分流：origin.is_some 且非 DebugTrace 按 subagent_id 分组写 `sessions/<parent>/subagents/<sub>.jsonl`，contract 155 同源 consolidate 整并、子文件稠密重编号（write_batch start_seq）、count 缓存复用 counts map 以 `session/sub` 复合键（`/` 不在会话 id 字符集防撞）、flock 同律、懒创建（无子代理零目录，session_ids 顶层 is_file 扫描天然零回归）、失败按 write_facts（194 sidecar）先例静默让路父文件照常落盘；父文件持久化路径逐字节不变；测试 14 选择器 store.rs（自包含/父面零污染/header 绑定/v19 显式 null/白名单双面/并行各归各文件/孙代归属自身文件/跨批稠密/零子代理零目录/会话列表零污染/debug 排除/失败保底/resume 无扰/默认开启）+2 路径单元+2 protocol header roundtrip（v19 null 线词钉定）；实链验证=cli e2e test_production_task_tool_invokes_subagent 扩展磁盘断言（真二进制+fixture 委派 → .shadow/sessions/<id>/subagents/<child>.jsonl 含 transcript 全文与三摘要行）；lifecycle --code . 211=14:14 零 skip；workspace 2736 tests / clippy --workspace --all-targets 零警告 / fmt 净 / lint Quality 100%；开放=查看面（CLI 查询/TUI 面板）另立约 |
| 212 实现闭环（状态栏窄屏多行折行：footer 丢弃式降档废除，16 场景） | 完成 | 2026-09-19 | 用户裁定窄屏「只显示部分内容」为缺陷：现状单行 footer 按阶梯整段丢弃（turn/hit/tokens/branch 仅 ≥80、effort+provider 全名仅 ≥40、mode 仅 ≥25、hint 三级降档 full→`!`→无，131/154/182/205 四代叠加）→ 两定夺（贪心折行：分段原子、连同前导分隔符整体换行，宽屏单行逐字节不变；降档全废除：删 STANDARD/NARROW/MODE_FLOOR 三常量与全部分支，所有宽度统一全格式 provider 全名/一位小数 ctx%/`·` 分隔/hint 全文/mode·effort·minimal 常驻）+ 自行定夺退化面（单段超宽独占行被终端裁剪、极端矮终端低位行物理裁剪，均声明不硬切）；实现=footer_line→footer_lines 产 Vec<Line>（固定分段序 mode·[minimal]·effort·hint·3 空格 face gap·[dreaming]·model·ctx·turn·hit·tokens·branch，stats_start 面界=首统计段行中带 gap、行首弃之，贪心 packing 单源）+ stats_spans→stats_segments（format_ctx_percent_compact 删除、154 单一小数源与 permille 色阈保留）+ draw chrome 计 footer 实际行数（Constraint::Length(N)，content `.max(1)` 兜底不变）；测试=既有 18 footer 测试迁移（lines.last()→footer_rows/footer_joined 区域断言，自适应帧高防 Layout 压缩）+ 两个让位/降档测试反转（minimal 标记常驻、hint 全文窄屏）+ 11 新场景（宽屏逐字节/全段可见/原子性/无悬挂分隔/行宽上限/顺序保持/三断点下不再丢/增行收缩 content/极矮不 panic/空分段无空行/dreaming 黄色）+ golden 帧 40 列修订（footer 2 行、content 让 1 行）；tmux 实机=40 列 3 行全段可见、20 列 4 行全段可见（26 列 model 段独占行被裁=声明退化面）、resize 强制重绘后逐字节干净；甄别=启动期 shell 回显污染类（l/b/g 字符源于命令行文本，bottom-bar-fixes 在案污染类）非 212 回归；lifecycle --code crates/shadow-tui 212=16:16 零 skip；workspace 2752 tests / clippy --workspace --all-targets 零警告 / fmt 净 / lint Quality 100%；开放=无 |
