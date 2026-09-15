# Claude Code 极简模式（`--bare` / Minimal mode）机制研究与 shadow 实现设计

- 研究对象：Claude Code 2.1.212，bun-demincer 反编译产物
  `/root/project/reference/claude-code/bun-demincer/work/claude-code-2.1.212/decoded-organized/`。
  本文所有 CC 侧 `文件:行` 均相对该目录；所有 shadow 侧路径为仓库绝对路径下 `crates/` 相对引用。
- 结论先行：极简模式不是 UI 主题，也不是输出风格，而是一个**启动剖面（startup profile）**：
  CLI 旗标 `--bare` 在引导最早期写入环境变量 `CLAUDE_CODE_SIMPLE=1`，随后（经 safe-mode 联动）
  以一个中央特性闸门函数 + 十余处直查点，把「一切需要发现、扫描、预取、派生子进程的上下文来源」
  全部短路，只保留用户显式给出的东西（显式旗标、显式 MCP 配置、显式系统提示词、内建工具）。
  同时用三招压 token：系统提示词动态段全砍、工具描述压成单行、上下文附件裁到两条。

## 一、命名与触发链

| 项 | 值 | 出处 |
| --- | --- | --- |
| 对外名 | Minimal mode | `session/6382.js:340-345`（clap 之外的 commander `.option("--bare", …)` 帮助文本） |
| CLI 旗标 | `--bare` | 同上 |
| 环境变量 | `CLAUDE_CODE_SIMPLE=1` | 同上 |
| 内部谓词 | `isBareMode()`（反编译名 `cf`） | `session/0232.js:168-170` |
| 兄弟模式 | `--safe-mode` / `CLAUDE_CODE_SAFE_MODE=1`（排障用，禁全部自定义但保 auth/model/内建工具/policy 设置） | `session/6382.js:346-352` |

谓词定义（`session/0232.js:164-172`）：

```js
function hasCliFlag(e) {
  let t = process.argv.indexOf("--");
  return (t === -1 ? process.argv : process.argv.slice(0, t)).includes(e);
}
function cf() {                                   // isBareMode
  return qt(process.env.CLAUDE_CODE_SIMPLE) || hasCliFlag("--bare");
}
function isSafeOrBareMode() {
  return qt(process.env.CLAUDE_CODE_SAFE_MODE) || hasCliFlag("--safe-mode");
}
```

两个关键细节：

1. `hasCliFlag` 只扫描 `--` 分隔符之前的 argv —— `--` 之后是透传给 bash 工具的参数，
   用户在 bash 命令里写 `--bare` 不会误触发。
2. `isSafeOrBareMode()` 谓词本身与 bare 无关（只看 SAFE_MODE），但下一节的接线使 bare
   在运行时必然满足它 —— **谓词独立，接线含入**。

### 触发埋点：两级

1. 引导最早期（模块导入之前）：`core/6395.js:499`
   `if (argv.slice(0, indexOf("--")).includes("--bare")) process.env.CLAUDE_CODE_SIMPLE = "1"`。
   这一行先于同函数 `core/6395.js:507-511` 的 `startKeychainPrefetch()` 调用，
   使 prefetch 内部得以自检跳过。
2. commander action 兜底：`session/6382.js:775` `if (a.bare) process.env.CLAUDE_CODE_SIMPLE = "1"`。

### bare ⊃ safe-mode 联动

`session/6382.js:776-780`：

```js
if (isSafeOrBareMode())
  ((process.env.CLAUDE_CODE_SAFE_MODE = "1"),
   (process.env.CLAUDE_CODE_DISABLE_CLAUDE_MDS = "1"),
   Ae("startup_safe_mode"));                     // 遥测
```

bare 一并置位 `CLAUDE_CODE_SAFE_MODE=1` 与 `CLAUDE_CODE_DISABLE_CLAUDE_MDS=1`。
即 **bare = safe-mode 全集（去一切自定义）再叠加更激进的一层（去 hooks/LSP/后台预取/keychain/自动记忆 + auth 收紧）**。

## 二、中央特性闸门

散布检查没有各自写死，而是收束到一个函数（`platform/2720.js:20-25`）：

```js
function td(feature, opts) {
  if (isSafeOrBareMode() && !baseFeatureFlags[feature]) return true;   // safe 层
  if (cf() && !opts?.explicitlyRequested) return Ffg[feature];          // bare 层
  return false;
}
```

两张禁用表（`ui-shell/2721.js:6-44`）：

- `Ffg`（bare 层禁用）：`claudeMd, skills, plugins, hljsLanguages, hooks, mcpAgentFrontmatter, agents, lspServers`
- `baseFeatureFlags`（safe 层再禁用）：加上 `statusLine, fileSuggestion`；其中 `hooks: true`
  表示 safe 模式下 policy（管理员托管）hooks 仍运行。

`explicitlyRequested` 是**显式放行口**：`--add-dir` 使 claudeMd/skills 放行
（`platform/2720.js:36-41`，附加目录数 > 0 即视为显式请求）、`--plugin-dir` 使 plugins 放行
（`plugins/3752.js:29-34`）、`--agents` 旗标路径恒传 `explicitlyRequested: true`
（`session/6105.js:29`）。这正是帮助文本「Explicitly provide context via: …」的机制本体。

派生主谓词（`platform/2720.js:36-41`）：

```js
function isClaudeMdDisabled() {
  return Z.CLAUDE_CODE_DISABLE_CLAUDE_MDS
      || td("claudeMd", { explicitlyRequested: getAdditionalDirectoriesForClaudeMd().length > 0 });
}
```

## 三、闸门全集（按域分组）

### 3.1 上下文发现（CLAUDE.md / 记忆 / 技能 / 自定义代理）

| 机制 | 站点 | 行为 |
| --- | --- | --- |
| 父目录 CLAUDE.md 行走 | `settings/5327.js:53-55` | `loadMemoryContext` 直接返回空串 |
| managed+user 规则文件 | `settings/2741.js:286-288` | `loadUserAndManagedFiles` 返回 `[]` |
| 目录级 CLAUDE.md / `.claude/CLAUDE.md` / `CLAUDE.local.md` | `settings/2741.js:299-301` | 返回 `[]` |
| `.claude/rules` 项目规则 | `settings/2741.js:330-332` | 返回 `[]` |
| 嵌套记忆附件与触发队列 | `messages/4486.js:668-670`、`:904-913` | 返回空 / 清空触发队列 |
| 自动记忆总开关 | `shell/2240.js:27-45` | `isSafeOrBareMode()` 与 `CLAUDE_CODE_SIMPLE` 双闸返回 false |
| 组织记忆发现 | `team/3656.js:37-39` | 返回 null |
| 每回合记忆抽取 + auto-dream | `messages/3731.js:157-163` | `!cf()` 才执行 |
| 记忆文件 watcher | `task/4739.js:332-342` | `!cf()` 才启动 |
| 动态技能目录发现（Read 文件时触发） | `shell/4481.js:298`、`shell/3118.js:297` | `!CLAUDE_CODE_SIMPLE` 才调 `triggerDynamicSkillDir` |
| 技能加载 | `plugins/3751.js:40-60` | bare 走显式放行分支：仅 `--add-dir` 目录下 `.claude/skills` 仍加载，`/skill-name` 斜杠解析不受闸 |
| settings 文件自定义代理 | `task/2858.js:67-71` | 换回内建代理；`--agents` 旗标豁免（`session/6105.js:29-37`） |

### 3.2 系统 prompt 与工具层（token 经济学三大件）

1. **动态系统提示词段全砍**（`model/4475.js:736-744`，装配器 `I2`）：

   ```js
   async function I2(e, t, r, n) {
     if (isSimpleMode())
       return n?.excludeDynamicSections ? [] : [`CWD: ${Ct()}\nDate: ${U5e()}`];
     // 非 bare：~20 个 computed 段（anti_verbosity / pronouns / action_caution /
     // task_continuity / investigate_first / session_guidance / memory / env_info /
     // language / output_style / scratchpad / context_management / brief /
     // focus_mode / autonomy / …）
   ```

   bare 下整个动态栈只剩 `CWD:` + `Date:` 两行；`excludeDynamicSections`（用户提供
   `--system-prompt[-file]` 时）则连这个都为空，用户提示词即全部。静态基座
   （intro/sections/tools/tone，`model/4475.js:805-827`）保留。

2. **工具描述压成单行**（`model/3816.js:26-37`）：

   ```js
   async function getToolDescription(e, t) {
     if (!isSimpleMode()) return e.prompt(t);
     if (e.searchHint) return e.searchHint;      // 一行摘要，各 tools/*.js 均有该字段
     // 兜底：取完整 prompt 的首段
   }
   ```

   全部工具的 JSON schema description 从完整说明换成一行 `searchHint`。署名（attribution）
   指令、技能/工作流指引都只存在于完整描述里，因此被**结构性**移除 ——
   署名构建器 `model/3659.js:57-72` 本身没有任何 bare 检查，它只是永远进不了上下文。

3. **上下文附件裁到两条**（`messages/4486.js:63-66`）：
   `CLAUDE_CODE_DISABLE_ATTACHMENTS || CLAUDE_CODE_SIMPLE || options.bareFork`
   → 只保留 queued-command + agent-listing-delta；at-mentioned 文件扫描、MCP resources、
   agent mentions、嵌套记忆附件等全部异步附件计算跳过。token 倒计时附件同样移除
   （`model/4475.js:826-828`）。

工具面收窄：主循环工具清单构建器 `ui/3607.js:147-170` —— bare 下 verbose 分支
`[Bash, Edit, Write]`、非 verbose 分支 `[Bash?, PowerShell?, Read, Edit]`（coordinator 模式
追加 subagent 启停工具），再过 deny 规则；MCP resource 工具、Skill 工具等全部不进清单。
子代理 worker 工具白名单同样收窄为 Read/Edit(+Bash)（`task/2704.js:46-52`、`:81-83`）。

辨析：`CLAUDE_CODE_SIMPLE_SYSTEM_PROMPT`（`model/1638.js:24-32` 的 `OS` 谓词 +
`model/4475.js:716-736` `getSimpleSystemPrompt`）是**另一个机制** —— 按模型选短基座提示词
（env 三态强制；非 Claude 模型默认开），与 bare 正交。bare 的短路发生在 `OS()` 被求值之前
（`model/4475.js:738` 提前 return）。

### 3.3 hooks / LSP / 插件 / MCP

| 机制 | 站点 | 行为 |
| --- | --- | --- |
| 插件 hooks 注册 + 热重载 watcher + 提示词预取 | `task/4739.js:324-331` | `cf() || isSafeOrBareMode()` 全跳 |
| 非 policy hooks | `tools/2647.js:15-25`、`tools/3187.js:18-29` | 只留 policySettings.hooks（safe 语义） |
| 状态栏命令 / 文件建议 hook | `tools/4508.js:2677-2679`、`:2736-2738` | `td("statusLine"/"fileSuggestion")` 不跑 |
| LSP 管理器 | `plugins/3092.js:42-51` | `td("lspServers")` → manager 不创建，无 spawn、无 diagnostics |
| 插件安装/同步（headless 面） | `logging/6204.js:1522-1533` | `!cf()` 才 install/reconcile + sync interval |
| 自动发现的 MCP 配置 | `session/6382.js:1261,1287,1676` | bare 下 `getClaudeCodeMcpConfigs` 不跑，MCP 解析结果为空 |
| `--mcp-config` 显式服务器 | `session/6382.js:1076-1090` + `session/6100.js:5-13` | 生效，但 `filterServersByType` 只放行 `type:"sdk"`，其余以「N server(s) ignored in safe mode/bare mode」丢弃 |
| agent frontmatter 内嵌 MCP | `session/6129.js:8-16` | 不合并 |

### 3.4 认证与 keychain

- keychain prefetch（`platform/1630.js:95-99`，即 `core/6395.js:509` 引用的 `Smc` 模块）：
  `if (keychainPrefetchPromise || cf()) return;` —— bare 首行短路（本 build 中该 promise
  未被赋值，prefetch 疑似 stub，但闸门显式存在）。
- OAuth/会话凭据全禁：`platform/2237.js:109`（getPrimaryApiKey）、`:116`（getSessionData）、
  `:148`（getOAuthTokenAsync）均 `cf() → null`。OAuth 与 keychain 永不被读。
- apiKeyHelper 只从 `flagSettings`（即 `--settings` 显式传入）取：`platform/2236.js:477-480`。
  这就是帮助文本「Anthropic auth is strictly ANTHROPIC_API_KEY or apiKeyHelper via --settings」
  的代码出处。3P provider（Bedrock/Vertex/Foundry）凭据路径不受 bare 闸影响。
- 子进程环境剥离：`storage/4655.js:44-70` `ENV_VARS_TO_REMOVE` 含
  `CLAUDE_CODE_SAFE_MODE`/`CLAUDE_CODE_SIMPLE` —— 派生进程不继承 bare（bash 里再起 claude
  不会意外进入极简模式）。

### 3.5 后台预取（启动延迟面）

`cf()` 全跳的预取清单：

| 预取项 | 站点 |
| --- | --- |
| systemContext / tips / 3P 云 auth 预热 / 仓库文件计数 / registry URLs / 模型能力 / gateway 模型 / subscriptionManager | `session/6382.js:137-164`（startDeferredPrefetches） |
| 配额检查 / 登录后处理 / eligibility / fast-mode 状态 | `session/6382.js:1802-1824` |
| print/SDK 路径后台事务 | `session/6382.js:2139-2148` |
| release notes / tmux options / deprecation check | `task/4739.js:362-370`、`:417-425` |
| footer links / pin sync | `task/4739.js:308-319` |
| eager transcript flush | `messages/6183.js:362-367` |
| 子进程 RSS 遥测 | `model/2199.js:113-120` |

注意：**IDE 连接检测未被闸**（`process/3065.js:240-271` 无任何 bare/safe 检查）——
与直觉相反，`--ide` 自动连接路径在 bare 下存活。

### 3.6 会话行为

- **fork 阻断**：safe/bare 会话标记为 config-carrying（`session/4885.js:16-18,52-55`），
  fork/copy 被拒：`ui-shell/5480.js:184-190`「Cannot fork — this session was started with
  launch flags (safe or bare mode…)」。
- **进程内 bare 等价物 `bareFork`**：fork 出的子会话以 options 旗标跳过 hooks 派发
  （`shell/3479.js:9,122,266` 三个 hook 派发生成器首行 `if (e.options.bareFork) return;`）
  与附件计算（`messages/4486.js:66`）—— hooks 抑制能力被做成了会话级可组合选项。

## 四、bare 下仍保留 / 显式放行的面

- 内建工具与权限管线照常（收窄后的 Read/Edit/Write/Bash 走完整审批流）。
- `/skill-name` 斜杠解析不受闸（`model/4475.js:355-358` → fetchPrompts 仅查
  `getDisableSlashCommands()`）；`--add-dir` 目录下的技能仍加载（`plugins/3751.js:40-60`）。
- `--system-prompt[-file]` / `--append-system-prompt[-file]` 无任何 bare 检查直通
  （`session/6382.js:966-1002`）；配合 `excludeDynamicSections` 即「用户提示词即全部 prompt」。
- `--settings` 成为唯一 auth 辅助来源（apiKeyHelper）。
- policy（管理员托管）hooks/statusline 在 safe 层存活（`tools/2647.js:24-26`
  `supportsPolicy()` 恒 true；`tools/4508.js:983-987`）。

## 五、实现口径偏差与怪点（对齐时须知）

1. **help 文本宽于代码**：`--bare` 帮助宣称 `--mcp-config` 可用，实际只放行
   `type:"sdk"` 服务器（`session/6100.js:5-13`）。
2. **attribution 是结构性移除**，无显式闸 —— 若 shadow 显式实现极简模式，建议加显式闸而非依赖结构。
3. **keychain prefetch 疑似 stub**（promise 未赋值），bare 闸是给未来实现预埋的。
4. **IDE 检测未闸**，`--ide` 存活。
5. 死代码一处：`task/4739.js:155` 空体 if。
6. 谓词独立 vs 接线含入的分层（§一）：直接抄谓词会漏掉 bare⊃safe 联动。

## 六、shadow 实现设计

### 6.1 总原则：装配层收束，不散布检查

shadow 与 CC 的架构差异决定了实现形态：CC 因为闸门散布在数千个模块里，只能用
env var + 全局谓词函数（`cf()`/`td()`）做横向切面；shadow 的发现与装配本来就收束在
`shadow-cli/src/run.rs` 的共享装配点（且有结构守卫测试强制这一点）——
**极简模式应当是一个贯穿装配层的参数，而不是新的全局 env 扫描面**。

现成的收束点（全部已实证）：

| 收束点 | 位置 | 现状 |
| --- | --- | --- |
| 系统提示词单一组合点（158） | `crates/shadow-cli/src/run.rs:2343` `apply_project_instructions_with_globals` | 组合 baseline+user-instructions+project-context+memory+skills+agents 六层后 `agent.set_system_prompt` |
| 指令发现唯一生产点（159） | `crates/shadow-cli/src/run.rs:2066` `discover_project_context` | 守卫测试 `run.rs:7151-7189` 强制 InstructionLoader 只能在此构造 |
| skills 发现唯一生产点（171） | `crates/shadow-cli/src/run.rs:2432` 附近 `skills_layer_with_diagnostics` | `SkillLoader::discover` |
| 自定义代理装配（018/164） | `crates/shadow-cli/src/run.rs:1554`（AgentLoader）+ `agents_listing_layer` | 守卫测试 `run.rs:8181-8185` |
| 记忆层解析（160） | `crates/shadow-cli/src/run.rs` ~2100 起单一 resolver | store 在 `<project_root>/.shadow/memory/`，untrusted 已零暴露 |
| lazy 指令通道（172） | `apply_project_instructions_with_globals` 内 `agent.enable_lazy_instructions`（仅 trusted） | |
| hooks 装配（013/163） | `crates/shadow-cli/src/run.rs:1595-1599` `hooks_from_config` → `HookRegistry` | `crates/shadow-hooks/src/registry.rs:188` 已有 `disable_all(bool)` 硬闸 |
| MCP 后台装配（012/186） | `crate::run::start_mcp_background_wiring`（`crates/shadow-cli/src/interactive.rs:411` 调用） | 后台落定后重组合提示词 |
| CLI 旗标形态 | `crates/shadow-cli/src/lib.rs:29-59` `Cli`（`#[arg(long, global = true)]` 先例：resume/-c/no_approve/debug） | |
| keyring 凭据读取 | `crates/shadow-provider/src/credential.rs` `SecretStore` trait | env/配置键之外的 keyring 槽位 |
| Lua 工具脚本启动加载（164） | `experimental_lua` flag 通道 | trust 门控已在 |
| 子代理装配（187/188） | `crates/shadow-core/src/agent/mod.rs` 装配点 | 可承载 bareFork 等价物 |

### 6.2 领域映射表（CC 闸门 → shadow 对应物）

| CC 极简闸门 | shadow 对应 | 实现动作 |
| --- | --- | --- |
| CLAUDE.md 全家发现 | `discover_project_context` + lazy 通道 | minimal 时项目上下文层返回空串、不装 LazyTracker |
| 自动记忆（发现/抽取/watcher） | 记忆 resolver + 每回合抽取 | minimal 时解析返回 `Ok((None, _))`（禁用语义已存在），抽取不装配 |
| skills 清单 | `skills_layer_with_diagnostics` | minimal 时层文本为空；`/skill-name` 命令路由保留（shadow 斜杠命令系统独立于清单注入，014） |
| 自定义代理 | AgentLoader + agents 层 | minimal 时跳过目录源，只留内建 spec 表 |
| hooks | `hooks_from_config` 后 `registry.disable_all(true)` | 复用 013 硬闸，零新机制 |
| MCP 自动启动 | `start_mcp_background_wiring` | minimal 时跳过（显式 MCP 配置是否放行 → 决策项 D3） |
| Lua 脚本加载 | `experimental_lua` 通道 | minimal 时视同关闭 |
| keyring 凭据 | `SecretStore` 读取路径 | minimal 时只走 env/显式配置键 |
| 系统 prompt 动态层 | `compose_session_prompt` 六层 | minimal 时只保留 baseline（+CWD/Date 环境行），或换独立 `baseline-minimal.md` 资产（→ 决策项 D2） |
| 工具描述单行化 | 工具定义 `prompt()`（core 工具四层编排） | 引入 `search_hint()` 单行变体（→ 决策项 D4） |
| 工具集收窄 | 工具注册表 | minimal 时只装核心组（→ 决策项 D4 一并定） |
| 附件 | skill_listing/todo 提醒/token 提醒等 | minimal 时注入器整体旁路 |
| fork 阻断 / bareFork | 187/188 子代理装配 | 会话元数据记 minimal；子会话继承抑制位（→ 决策项 D3） |
| 子进程 env 剥离 | 工具执行 env 构造面 | shadow 无内部模式 env 可泄，仅需保证不新设 |
| 后台预取 | title 生成（title.rs）、热重载 watcher（086）等启动任务 | minimal 时延后/跳过非必需项 |

### 6.3 建议架构：`StartupProfile`

```rust
// crates/shadow-cli（装配层参数，非全局 env）
pub(crate) enum StartupProfile { Full, Minimal }
```

- `Cli` 增 `#[arg(long, global = true)] minimal: bool`（`lib.rs:29` 结构内，沿 debug 旗标先例）；
  `dispatch` 入口把它折叠进 `StartupProfile`（env `SHADOW_MINIMAL=1` 等价读取在此收口一次）。
- prompt 资产：新增 `crates/shadow-core/src/prompt/assets/baseline-minimal.md`（D2 定夺），
  与 `baseline.md` 同一 include_str! 单源纪律；工具定义增 `search_hint()` 单行变体（D4）。
- `StartupProfile` 作为参数穿入全部共享装配函数（`load_config` 链、
  `apply_project_instructions_with_globals`、hooks 装配、`start_mcp_background_wiring`）。
- 禁止在装配点之外新设发现调用（结构守卫本来就红任何散布构造）。
- rollout 会话头已记 config/版本，minimal 会话补一个剖面标记即可支撑 fork 阻断与 resume 还原。

### 6.4 决策项（2026-09-16 已定夺）

| 编号 | 问题 | 定夺 |
| --- | --- | --- |
| D1 | 旗标命名 | `--minimal` + `SHADOW_MINIMAL=1` |
| D2 | prompt 策略 | **独立 `baseline-minimal.md` 极简资产**（`crates/shadow-core/src/prompt/assets/`，include_str! 单源；参照 CC `getSimpleSystemPrompt` 的身份句 + 安全策略 + 精简 Harness 骨架，`model/4475.js:716-736`），发现类动态层（project-context/memory/skills/agents）置空 + CWD/Date 环境行 |
| D3 | 显式输入放行面 | 实施时按 CC 语义取齐：`--add-dir` 放行指令与技能、`--mcp-config` 放行（是否限 sdk 型到时实测定）、`--agents` 旗标放行；fork 是否阻断随 187/188 会话元数据设计定 |
| D4 | 工具面 | **描述单行化（`search_hint()`）+ 工具集收窄一并做** |
| D5 | 立项与否 | **仅沉淀本文档**，实施留待后续批次（编号顺延 202+，lifecycle 零 skip 验收） |

## 七、验收口径建议（若立项）

- `shadow --minimal "…"` 会话：系统 prompt 不含项目上下文/技能/代理/记忆层；
  hooks 零注册；MCP 零自动连接；keyring 零读取（可断言 SecretStore 未被调用）。
- 显式输入面按 D3 结论逐条断言。
- `SHADOW_MINIMAL=1` 与 `--minimal` 等价；`--` 之后 argv 不参与判定（对齐 `hasCliFlag` 语义）。
- 普通会话字节不变（非 minimal 路径零 diff，断言组合点输出逐字节相同）。
- `agent-spec lifecycle --code . <spec>` 零 skip + `cargo clippy --workspace --all-targets` 零警告。
