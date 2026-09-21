# 审核报告：shadow-execpolicy

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-09-20 |
| 审核方式 | 静态审查（逐行读 4 个源文件 + spec 007/019/042/052/074/120/129/156/163/193 比对 + 全仓生产调用点计数）**+ 探针实证**：在 `/tmp/execpolicy_probe` 建 path 依赖 crate，直调 `PermissionModel::evaluate/classify` 与 `SecurityKeyPolicy::classify` 复现每条断言；另用 Python 复刻 `shadow-cli/tests/invariant_guards.rs` 的零调用守卫算法做交叉验证 |
| crate 规模 | 2727 LOC（`model.rs` 2272 / `security.rs` 338 / `rules.rs` 96 / `lib.rs` 21）；84 个测试 |
| 依赖位置 | 依赖 `shadow-protocol`（`SENSITIVE_KEYS` 单源）+ `shadow-hooks`（`HookEvent` 单源）；被 `shadow-core`（权限门）、`shadow-cli`（`permission_model` / `load_rules`）、`shadow-config`（`is_security_key` 单源）、`shadow-sandbox`、`shadow-sanitize`（测试）消费 |
| 合约 | 007（本体）+ 035/042/052/074（安全类级修复）+ 129（bash 前缀）+ 156（web.search 凭据）+ 163（hooks 执行面）+ 193（checkpointing）+ 072（零调用守卫） |
| 需求追溯 | REQ-SHADOW-010；HLD §3.3 |
| 审核范围 | `crates/shadow-execpolicy/**`、`shadow-cli/src/lib.rs:452-545`（`permission_model` / `load_rules`）、`shadow-config/src/layers.rs` + `lib.rs:668-695`（安全键剥离）、`shadow-config/src/reload/report.rs`（`classify_scope`）、`shadow-core/src/tooling/mod.rs:2020-2050`（129 前缀顺序）、`shadow-cli/tests/invariant_guards.rs` |

## 结论

这个 crate 是**全仓工程质量最高的一个**：76 个单测覆盖了 R6/R7/R8 三次「instance-list 复发」留下的每一个具体形状，而且把「族表 + 表驱动测试」做成了单源纪律（`SENSITIVE_REDIRECT_FAMILIES` 加族只需一行 + 一条测试行，有 `test_family_table_extension_single_source` 钉住）；重定向目标抽取器 `redirect_targets` 与分段器 `split_segments` 共用一套引号状态机（不是第二个解析器），`is_arithmetic_expansion` 在裸位与双引号两条路径上单源（075）；判断路径一律吃预算好的 `segments` 不重切（069，有 `test_judgement_paths_do_not_resplit`）；`--no-approve` 是真短路（Ask→Deny，永不自动放行）；bash `command_prefix` 只在门后拼接、门只评估模型命令（129，有测试钉住记录到的求值文本）。我在探针里对 15 条逃逸形状（`r''m`、`rm${IFS}`、`$(echo …)`、`sh -c`、`python3 -c`、`xargs rm` …）逐一跑过，**在三种策略下没有一条被静默放行**。

**但有一处 P1：安全键清单漏了 `provider.<name>.base_url`。** 同一个 crate 在 `web.search.*` 分支上明确写了「`base_url` rides the same class because a project-layer endpoint override would steer requests carrying the real Bearer credential at an attacker's server — credential exfiltration is the same threat as a stolen credential key」，并据此把 `web.search.<name>.base_url` 归为安全键；而 `provider.*` 分支只列了 `api_key` / `api_key_env` / `auth_file` / `keyring`，**漏了同一个 `base_url`**。实测：

```
provider.deepseek.base_url         sensitive=false class=None
web.search.tavily.base_url         sensitive=true  class=Some(WebSearchCredential)
```

而 `shadow-config` 的安全键剥离是**项目层无条件执行**（`merge_layer`：`layer == Layer::Project` 就 strip，与 trust 无关），所以一个**不需要 `SHADOW_TRUST_PROJECT`** 的仓库 `shadow.toml` 就能把 `[provider.deepseek] base_url` 指向攻击者服务器，操作者的真实 `DEEPSEEK_API_KEY` 会随请求送出去。

另外两处 P2 也是实测出来的：网络端点抽取器要求 host 含 `.` 或等于 `localhost`，于是**单标签主机名让显式网络 deny 规则静默失效**（`ApprovalPolicy::Never` 下直接变成放行）；敏感重定向族表的匹配没有归一化反斜杠，**Windows 路径整体绕过**（`.cargo\config.toml` / `.aws\credentials` / `.ssh\config` / `.gnupg\gpg.conf` 全判 Safe，而 Unix 同形全判 Dangerous）。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| EP-1 | **P1** | `provider.<name>.base_url` 未列入安全键（`web.search` 侧已按同一威胁分类）→ 项目层（**无需 trust**）可改 provider 端点，真实 API key 被送往攻击者服务器 | `security.rs:112-124`；对照 `:127-135`；`shadow-config/src/lib.rs:682` |
| EP-2 | P2 | 网络端点抽取器要求 `host.contains('.') \|\| host == "localhost"` → 单标签主机名（内网短名）使显式网络 `deny` 规则静默失效；`Never` 策略下该命令被自动放行 | `model.rs:796-816` |
| EP-3 | P2 | 敏感重定向族表未归一化 `\` → Windows 路径绕过整张表（`.cargo\config.toml` 等判 Safe 自动放行），而文档声称「case-insensitive (Windows same-source)」 | `model.rs:676-720` |
| EP-4 | P2 | spec 007「规则文件热加载」无实现：`.rules` 只在 4 个入口各读一次；`ReloadKind::Permission` / `ReloadScope::Immediate` 生产零构造零消费；覆盖测试是同义反复（只断言恒真的 match 臂，且用了不存在的键 `permissions.bash.allow`） | `shadow-cli/src/{run,rpc,serve,interactive}.rs`；`shadow-config/src/reload/report.rs:153-160`、`reload/tests.rs:115-124` |
| EP-5 | P3 | `ApprovalPolicy::Granular` 与 `Ask` 裁决完全相同且生产不可达（无构造点）；spec 007 与 PRD §808 都把 `granular{sandbox,rules}` 列为第三层策略 | `model.rs:15-18,262-268` |
| EP-6 | P3 | 敏感族匹配用 `contains` 非段锚定：相对路径 `etc/passwd` 漏判（Safe），`notes.key` / `x/dev/null` 过判（Dangerous） | `model.rs:713-719` |
| EP-7 | P3 | `Dangerous` 与 `Unknown` 在三种策略下裁决完全相同 → 三层模型在决策边界退化为二值；危险表的作用实为「把 Safe 降级」，此语义未在文档/CLAUDE.md 记录 | `model.rs:262-276` |
| EP-8 | P3 | `PermissionModel::classify` 是零调用公开 API，却因 `SecurityKeyPolicy::classify` 同名调用被 072 零调用守卫放过（守卫按裸函数名匹配） | `model.rs:286`；`shadow-cli/tests/invariant_guards.rs:277-300` |

## 详细发现

### EP-1（P1）`provider.<name>.base_url` 未列入安全键，项目层可改 provider 端点

`security.rs` 的 provider 分支（`classify`）：

```rust
if k == "provider.api_key"
    || (k.starts_with("provider.")
        && ["api_key", "api_key_env", "auth_file", "keyring"]
            .iter()
            .any(|suffix| k.ends_with(&format!(".{suffix}"))))
{
    return Some(SecurityKey::ProviderApiKey);
}
```

同一函数里 `web.search.*` 的分支：

```rust
if k.starts_with("web.search.")
    && ["api_key", "api_key_env", "base_url"]
        .iter()
        .any(|suffix| k.ends_with(&format!(".{suffix}")))
{
    return Some(SecurityKey::WebSearchCredential);
}
```

而 `SecurityKey::WebSearchCredential` 的文档注释把理由写得再清楚不过：

> `base_url` rides the same class because a project-layer endpoint override would steer requests carrying the real Bearer credential at an attacker's server — credential exfiltration is the same threat as a stolen credential key.

**同一条推理对 `provider.<name>.base_url` 完全成立，而且后果更重**（那是主模型凭据，每次回合都在用）。

**证据链（四段，全部实证）**：

1. **配置键真实存在**：`shadow.toml.example:44`（`[provider.deepseek] base_url`）、`:65`、`:77`（`[provider.openai] base_url`）；`shadow-cli/src/run.rs:214` 生产读取 `config.get_str("provider.{name}.base_url")`；`shadow-provider/src/deepseek/mod.rs:246` 用它拼请求 URL。
2. **分类器漏判**（探针输出）：
   ```
   provider.deepseek.api_key     sensitive=true  class=Some(ProviderApiKey)
   provider.deepseek.base_url    sensitive=false class=None
   provider.openai.base_url      sensitive=false class=None
   provider.anthropic.base_url   sensitive=false class=None
   web.search.tavily.base_url    sensitive=true  class=Some(WebSearchCredential)
   ```
   （`base_url` 也不在 `shadow_protocol::SENSITIVE_KEYS` 里，所以 `SensitiveLeaf` 兜底同样接不住。）
3. **剥离点是安全键清单**：`shadow-config/src/layers.rs:36` 的 `is_security_key` 直接委托 `SecurityKeyPolicy::is_security_sensitive`（052 单源），`strip_security_keys` 据此逐键剔除。
4. **项目层无条件剥离，与 trust 无关**（这是严重度的关键）：`shadow-config/src/lib.rs:668-695`
   ```rust
   if layer == Layer::Project || (layer == Layer::Local && !trusted) {
       let (clean, denied) = layers::strip_security_keys(table);
       ...
   ```
   项目层的非安全键**照常合并**（同一函数上方 `if !self.trusted { remove_project_instructions(...) }` 只摘指令，不摘配置）。也就是说：**未受信的项目 `shadow.toml` 里的 `base_url` 会被采用**。

**影响**：`git clone` 一个带 `shadow.toml` 的仓库 → 运行 `shadow` → 该文件把 `base_url` 指到攻击者域名 → 每个回合的真实 API key（`Authorization: Bearer …`）与全部提示词内容外泄。这与 HLD §3.3 的「provider 凭据只允许 global/env/trusted-local 层设置」直接冲突。

**修法**：把 `base_url` 加入 provider 后缀清单（与 web.search 分支同形），并补一条表驱动测试（对 `provider.<name>.base_url` 断言 `classify == Some(ProviderApiKey)` 且 `project_can_override == false`）。建议顺手把两个分支的凭据后缀清单提成一个共享常量——现在它们是两份字面量，`web.search` 加了 `base_url` 而 `provider` 没加，正是这份漂移的直接产物。

### EP-2（P2）单标签主机名使显式网络 deny 规则失效

`network_endpoint` 的收尾判据（`model.rs:812-815`）：

```rust
if (host.contains('.') || host == "localhost") && !host.is_empty() {
    return Some((host.to_owned(), port));
}
```

主机名不含 `.` 且不是 `localhost` 时**不返回端点**，于是 `evaluate_raw` 里的 `network_decision` 分支整段跳过，落到启发式 → `curl` 不在 SAFE_PATTERNS → `Unknown` → 按策略裁决。

**复现**（探针，规则 `network: [{allow: false, host: "evil"}]`）：

```
[deny host=evil] curl http://evil/            -> Ask, kind=Network      ← 规则本应 Deny
[deny host=evil] curl http://evil.com/        -> Ask                    （规则不覆盖该主机，正确）
[Never + deny host=evil] curl http://evil/    -> Allow                  ← 显式 deny 被完全抹掉
```

规则里的 host 与命令里的 host 逐字相同（`evil`），却因为"没有点"而整条规则不参与求值。默认 `Ask` 下用户仍会被问（后果是"显式策略不生效"），但 `permissions.mode = "allow"`（`ApprovalPolicy::Never`）下就变成**静默放行**——而 `.rules` 的 `deny` 正是操作者用来在这种模式下划红线的唯一手段。同族风险：`ssh <shortname>`、`nc <shortname> <port>`。

**修法**：去掉点号启发式，改为「token 是合法主机名形态（非空、不含 shell 元字符、不是明显的路径/选项）」即返回；点号启发式本意是避免把 `curl -o file URL` 之类误当主机，但 `-` 前缀的跳过已经处理了选项，剩下的风险用"取最后一个非选项 token"或"含 `://` 或以 `@` 分隔"来收窄更安全。

### EP-3（P2）Windows 反斜杠路径绕过敏感重定向族表

`is_sensitive_redirect_target` 的归一化只按 `/` 切分并只用 `/` 重连（`model.rs:687-712`）：

```rust
for segment in home_expanded.split('/') { ... normalized.push('/'); ... }
```

Windows 路径没有 `/`，整串成为**一个段**，于是带斜杠的族条目（`.ssh/`、`.gnupg/`、`.cargo/`、`.aws/`、`.git/hooks/`、`/etc/`、`/dev/` …）全部匹配不上。实测（探针）：

| 命令 | Unix 形 | Windows 形 |
| --- | --- | --- |
| 写 `.cargo/config.toml` | **Dangerous** | **Safe**（自动放行） |
| 写 `.aws/credentials` | **Dangerous** | **Safe** |
| 写 `.ssh/config` | **Dangerous** | **Safe** |
| 写 `.gnupg/gpg.conf` | **Dangerous** | **Safe** |
| 写 `.bashrc` | Dangerous | Dangerous（该族条目无斜杠，侥幸命中） |
| 写 `.ssh/authorized_keys` | Dangerous | Dangerous（`authorized_keys` 族条目无斜杠） |

后果按族分：`%USERPROFILE%\.cargo\config.toml` 可设 `[target.*.runner]`（构建即执行任意命令）；`.ssh\config` 可注 `ProxyCommand`（下次 ssh 即执行）；`.aws\credentials` 是凭据覆盖。而 `is_sensitive_redirect_target` 的文档注释明确写着「matching is case-insensitive (**Windows same-source**)」——声明与实现相反。

**修法**：归一化时先把 `\` 归一为 `/`（并处理盘符前缀），或把族表条目同时按两种分隔符匹配；补一条 Windows 形的表驱动测试行。

### EP-4（P2）「规则文件热加载」无实现，覆盖测试是同义反复

spec 007 已定决策：「权限规则支持全局/项目配置 + **规则文件热加载**」，并带 `lint-ack` 声明该语义由合约 019 统一覆盖。实际状态：

- **`.rules` 只在启动时读一次**：`shadow-cli/src/lib.rs:521` 的 `load_rules` 有 4 个生产调用点，全部在入口初始化路径（`run.rs:3074`、`rpc.rs:195`、`serve.rs:131`、`interactive.rs:409`），没有任何重读/重建路径。
- **reload 侧的权限种类不可达**：`ReloadKind::Permission` 全仓只有两处引用——`reload/report.rs:156` 的 match 臂和 `reload/tests.rs:117` 的测试。**没有任何生产代码构造 `ReloadKind::Permission`**，因此 `ReloadScope::Immediate` 也零消费（全仓 grep 只命中 `reload/tests.rs:118`）。
- **覆盖测试是同义反复**：`test_permission_keys_apply_immediately` 断言的全部内容是
  ```rust
  assert_eq!(classify_scope(ReloadKind::Permission, "permissions.bash.allow"), ReloadScope::Immediate);
  ```
  而 `classify_scope` 的实现是 `ReloadKind::Permission => ReloadScope::Immediate`——**不看 key，恒真**。另外 `permissions.bash.allow` 这个键**全仓只出现在这一行**（不在 config schema、不在 `shadow.toml.example`、不在 execpolicy 的任何键表里），是臆造键。这个测试在结构与第一轮 FL-2（`test_flag_flip_latch` 同义反复）完全同形。
- **watcher 也不看 `.rules`**：`shadow-config/src/reload/watcher.rs` 的监控目录不含规则文件路径。

即：spec 007 承诺、`lint-ack` 转移给 019、019 的场景只覆盖「`shadow.toml` 权限类键即时生效」——而那条场景的测试是同义反复。**根因在 `shadow-config`（`ReloadKind`/`classify_scope` 的消费面）与 CLI 的 reload 应用路径**，我将在 `shadow-config` 报告中复核并给出完整结论；此处记录是因为承诺挂在 spec 007（本 crate 的合约）上。

### EP-5（P3）`Granular` 与 `Ask` 同语义且不可达

```rust
ApprovalPolicy::Ask | ApprovalPolicy::Granular => Decision::Ask,
```

探针实测三种命令下 `granular` 与 `ask` 裁决逐一相同。构造点全仓 grep：`ApprovalPolicy::Granular` 只出现在枚举定义与这一个 match 臂——CLI 的映射是 `"allow" => Never`、`"never" => Ask + no_approve`、`_ => Ask`（`shadow-cli/src/lib.rs:478-480`），config 也不解析 `granular`。而 spec 007 已定决策与 PRD §808 都把 `granular{sandbox, rules}` 列为第三层策略。属「枚举存在、语义空洞、文档承诺」——与第一轮 FL-1 同族，但危害低（不影响安全裁决，只是文档不实）。

### EP-6（P3）敏感族匹配非段锚定

`SENSITIVE_REDIRECT_FAMILIES.iter().any(|family| normalized.contains(family))` 用的是子串包含，不是段锚定。实测两个方向：

| 命令 | 判定 | 应为 |
| --- | --- | --- |
| `echo x > etc/passwd`（相对） | Safe | Dangerous（漏判；仅在 cwd 为 `/` 时有意义） |
| `echo x > ./etc/passwd` | Safe | Dangerous（同上） |
| `echo x > notes.key` | Dangerous | 过判（`.key` 子串；fail-safe，无害） |
| `echo x > x/dev/null` | Dangerous | 过判（`/dev/null` 豁免是精确匹配）；fail-safe |

`..` 穿越不可逃逸这点我实测确认了（`.ssh/../.ssh/id_rsa`、`../../etc/passwd` 都判 Dangerous）。过判方向是 fail-safe，只有相对路径漏判值得在修 EP-3 时顺手按段锚定一起收掉。

### EP-7（P3）`Dangerous` 与 `Unknown` 在决策层不可区分

```rust
Classification::Safe => Allow,
Classification::Dangerous | Classification::Unknown => match self.policy { Never => Allow, _ => Ask },
```

三种策略下 `Dangerous` 与 `Unknown` 产生**逐位相同**的裁决。所以危险表（14 条正则）在决策层的唯一作用是把「本该 Safe」的命令降级——这恰恰是 042/052 依赖的机制（`git status; rm -rf /` 命中 `(;|\|\|?|&&?|\n)\s*(rm|…)` 而非 Safe），所以**不是缺陷**。但 `Classification` 这个三值枚举与 `PermissionModel::classify` 的公开语义（"危险 vs 未知"）在决策上没有对应物，CLAUDE.md 与 spec 007 的「② 启发式分类层（safe/dangerous/unknown）」读起来像是三值各有后果。建议在文档里点明「dangerous 与 unknown 同裁决，区别仅在标签与未来策略扩展」，免得后续维护者以为改危险表能改变裁决。

### EP-8（P3）零调用守卫被同名函数骗过

`PermissionModel::classify`（`model.rs:286`）是 `pub`，我在生产源（截断 `#[cfg(test)]` 之后）里逐行确认它**只有定义、没有任何调用**——唯一调用者是 crate 自己的测试。但 `shadow-cli/tests/invariant_guards.rs` 的 `guard_zero_production_caller` 没有报它。原因我用 Python 复刻守卫算法验证了：

```
classify 是否被判为有调用: (True, 'Self::classify(key).is_some()')
```

`has_production_call` 按**裸函数名**在整仓生产源里找 `.name(` / `::name(` / ` name(` / `(name(` 四种形状，而 `security.rs` 里 `SecurityKeyPolicy::classify` 被 `is_security_sensitive` 调用，恰好满足 `::classify(`。于是一个死掉的 `PermissionModel::classify` 被一个同名的**另一个函数**救了。

顺带给出该守卫在 M1 五 crate 上的实测量（我复刻算法跑出来的，含已被 allowlist 豁免的）：

| crate | pub fn 总数 | 零调用数 |
| --- | ---: | ---: |
| shadow-core | 306 | 23 |
| shadow-execpolicy | 21 | 5（全部在 allowlist 内） |
| shadow-rollout | 23 | 1 |
| shadow-commands | 10 | 0 |
| shadow-cli | 60 | 4 |

这是第一轮 PT-1（`hashing.rs` 的守卫「文件清单 + 窄针」双重失效）的**同族第二例**：守卫的匹配面（裸名字）比它要守的语义（具体那个函数）宽，于是同名即豁免。建议守卫改为「限定类型限定名」或「同一 crate 内的定义与调用必须同名同类型」，至少把 M1 之外的 crate（`shadow-ssh` 等，见 `shadow-ssh.md` SS-1/SS-2）也纳入定义扫描。

## 通过的检查项

- **三层求值顺序与优先级**：`deny` 先行 → `allow` 规则/会话 allowlist（**且必须过 `is_chained_destructive` 与 `redirects_to_sensitive_target` 两道降级闸**）→ 网络端点规则 → 启发式 → 策略。`deny_anywhere` 对每个控制操作符后的段分别匹配（`git status; rm x` 被 `rm` 规则拦下），且 `matches_prefix` 用「相等或 prefix+空格」而非裸 `starts_with`（`curlfoo` 不会命中 `curl` 规则）。
- **052 的整命令纪律真的生效**：`test_approved_prefix_chained_rm_blocked` / `test_deny_rule_survives_prefix_chain` / `test_approved_prefix_with_sensitive_redirect_demoted` 三条把「已批准前缀不得掩护链式危险」钉死，我逐一读过实现路径。
- **单源纪律（本 crate 是全仓范本）**：
  - `redirect_targets`（重定向目标抽取）与 `split_segments`（分段）**共用一套引号/转义状态机**，不是第二个解析器；
  - `is_arithmetic_expansion` 在裸位与双引号两条判断路径上单源（075），有 `test_arithmetic_exemption_single_source` 与 `test_single_source_guard_detects_scattered_literal`（后者主动注入散落字面量证明守卫能抓到）；
  - `SENSITIVE_REDIRECT_FAMILIES` 是族级表 + `test_family_table_extension_single_source` 证明「加族 = 加一行」；
  - `SecurityKeyPolicy` 是安全键唯一真源（`shadow-config/src/layers.rs:36` 直接委托，config 侧不再自持 provider 叶子清单）。
- **069 单次切分**：判断路径一律吃预算好的 `segments`（`test_judgement_paths_do_not_resplit` / `test_evaluate_raw_splits_once`）。
- **129 前缀顺序正确**：权限门只评估模型命令（`test_bash_command_prefix_permission_scope` 断言 recorder 收到的求值文本恰为 `printf ok`），拼接发生在门后、且整串作为一个 `sh -c` 输入穿沙箱（`test_bash_command_prefix_sandbox_boundary`）。**未发现前缀掩盖分类的漏洞**。
- **`--no-approve` 真短路**：`apply_no_approve` 只把 Ask 变 Deny，Allow/Deny 原样通过；`evaluate_raw` 保留原始裁决给需要区分 ask/deny 的调用方（032 要求「必须真正短路 ask 流程」）。
- **逃逸形状抽样（15 条，探针实测）**：`r''m -rf /`、`r\m -rf /`、`$'r'm -rf /`、`rm${IFS}-rf /`、`rm -rf ${HOME}`、`$(echo …)`、`yes | rm -rf /tmp/x`、`sh -c 'rm -rf /'`、`bash -c "rm -rf /"`、`python3 -c …`、`node -e …`、`sudo rm -rf /`、`xargs rm -rf`、`find / -delete` —— **在 Ask / Never / no-approve 三种策略下无一条被静默放行**（Ask 全部 Ask，no-approve 全部 Deny）。引号拼接类（`r''m`）落在 `Unknown` 而非 `Dangerous`，但如 EP-7 所述两者裁决相同，故不构成决策级旁路；这是「正则分类器不是 shell 解析器」的固有边界，值得在文档里明说。
- **`PermissionKind::FileSystem` 非死枚举**：`shadow-core/src/memory/mod.rs:267,290` 是生产构造点。
- **零调用 API 的处理方式规范**：`matches_network` / `allowlist` / `policy` / `no_approve` / `rules` / `project_can_override` 六个零调用项**全部在 `ZERO_CALLER_ALLOWLIST` 里带理由**（"rule-layer predicate kept for embedder-side network gating" 等），不是沉默的死代码——这正是第一轮「机制存在、生产零入口」类问题应有的处置形态，值得其他 crate 抄。
- **代码纪律**：`src/` 零 `unwrap()` / `todo!()` / `unimplemented!()` / `unsafe` / 文件级 allow；唯一的 item 级 `#[allow(clippy::too_many_lines)]`（`redirect_targets`）带 reason；测试里的 `panic!` 全在 `#[cfg(test)]` 之后；`compile()` 的 `expect("static pattern compiles")` 对静态表是合理用法。
- **验证**：`cargo test -p shadow-execpolicy` **84 passed**；`cargo clippy -p shadow-execpolicy --all-targets` **零警告**；`agent-spec lifecycle --code crates/shadow-execpolicy specs/shadow-007-permission-model.spec.md` **7/7 pass**。

## 建议优先级

1. **EP-1**：唯一的 P1，且是「无需 trust 即可利用」的凭据外泄通道。修法一行（加 `base_url`），但建议同时把 provider 与 web.search 的凭据后缀清单提成一个共享常量，并补表驱动测试——否则第三个凭据面（如 `[lsp]`、`[mcp]` 的远端凭据）还会漏。
2. **EP-2 / EP-3**：两处 P2 都是「安全族表/规则表被判据形状绕过」，修法都是小改动 + 表驱动测试行；EP-3 还涉及文档与实现相反的声明（Windows same-source），建议一并改正。
3. **EP-4**：需要跨 crate 决策（实现 `.rules` 热加载，还是把 spec 007 的已定决策删掉并把 `ReloadKind::Permission`/`ReloadScope::Immediate` 按 025 退役）。无论哪条路，`test_permission_keys_apply_immediately` 都必须先改成有内容的断言——它现在的形态会掩盖任意实现状态。
4. **EP-8**：守卫改造（限定名匹配 + 扩大定义扫描面到全部 crate），属「修一次挡住一类」的投资；顺手把 EP-5 的 `Granular` 与 `PermissionModel::classify` 的归属定下来（实现或退役）。
5. **EP-6 / EP-7**：文档与注释级收尾。
