# 审核报告：shadow-skills

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-09-20 |
| 审核方式 | 静态审查（逐符号全仓调用点计数 + 字段级消费点 grep + spec/PRD 交叉核对；未跑编译/测试） |
| crate 规模 | 916 LOC（`skill.rs` 238 + `tests.rs` 434 + `manager.rs` 119 + `discovery.rs` 108 + `lib.rs` 17） |
| 依赖位置 | 依赖 `shadow-frontmatter` + `shadow-protocol`；被 `shadow-cli`（discovery/清单/补全）、`shadow-config`（reload 报告）消费 |
| 合约 | `specs/shadow-017-skills.spec.md`（6 场景）+ 171（M4 清单形态定案）+ 080/086/142/159 的相关面 |
| 需求追溯 | REQ-SHADOW-012；PRD §8.3 |
| 审核范围 | 全部源码与测试、crate `CLAUDE.md`、spec 017/171/080、生产调用链（`cli/run.rs:2735-2830`、`cli/completion.rs:40-100`、`core/prompt/mod.rs:344-372`、`core/prompt/texts.rs:156-168`）、字段级消费点全仓 grep |

## 结论

**解析层（`skill.rs`）与发现层（`discovery.rs`）质量好**：frontmatter 单源、错误面完整（缺字段/非法布尔/缺 frontmatter 分别报错）、git root 探测单源（2026-09-03 评审已收敛）、信任门控按 080/159 的定案真正消费、逐 manifest 的 IO 失败有诊断（086）。

问题全部集中在**「库能力 vs 生产接线」的错位**，而且其中一条有安全含义：

- `manager.rs` 整块（增量 `skill_listing` 注入 + `sentSkillNames` 去重 + 双门控判定）**零生产消费者**；spec 017 的 injection 规则与「禁止做」条目描述的是这块死代码，而 171 已把清单改成系统提示词的静态第六层。**017 的「不把 skill 描述写入静态 system prompt」与现行生产直接相反**。
- 生产清单**不做同名去重**，而「同名项目胜出」的保证只存在于死类型里 → 同名 skill 会重复进清单，且**项目侧 `disable-model-invocation` 锁不住全局同名 skill**（安全方向）。
- 条件 skill（`paths`）、`allowed-tools`、`when_to_use` 三处能力在生产零接线。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| SK-1 | **P1** | 生产清单不按名去重：同名 skill 重复出现，且项目侧 `disable-model-invocation` 无法屏蔽全局同名 skill | `cli/run.rs:2811-2815`，`cli/completion.rs:72-88` |
| SK-2 | **P1** | `SkillManager` 全块零消费者；spec 017 的 injection 规则与「禁止做」与生产（171 静态层）相反 | `manager.rs` 全文，`specs/shadow-017:12,36,60-70` |
| SK-3 | P2 | 条件 skill（`paths`）未接线，`active_for` 只在测试里被调用 | `skill.rs:66-84` |
| SK-4 | P2 | `allowed-tools` / `when_to_use` / `version` 零消费者（`allowed-tools` 是安全相关字段） | `skill.rs:31-40`，`parse_fields` |
| SK-5 | P2 | 全局 tier skill 无路径线索：清单只渲染 name+description，模型无从定位 `~/.shadow/skills/.../SKILL.md` | `core/prompt/mod.rs:344-372`，`core/prompt/texts.rs:166-168` |
| SK-6 | P3 | `manager.rs` 手写 FNV-1a 副本，与 `shadow_protocol::fnv1a` 单源重复 | `manager.rs:112-119` |
| SK-7 | P3 | `parse_list` 与 `shadow-agents` 的 `list` 语义分歧（空白分隔 vs 逗号分隔），静默 | `skill.rs:203-228` vs `agents/agent.rs:238-250` |
| SK-8 | P3 | `paths` 的「gitignore 式」声明过度承诺：无 `**` / `!`，`/docs` 锚定形式永不匹配 | `skill.rs:78-100` |
| SK-9 | P3 | `discovery.rs` 目录级 `read_dir` 失败静默（manifest 级有诊断），同 crate 内不一致 | `discovery.rs:62-66` |
| SK-10 | P3 | 指纹只含 name/description/body，`paths`/`disable-model-invocation` 等 frontmatter 变更不触发重新宣告（死代码内的问题，复活前需修） | `manager.rs:76-82` |

## 详细发现

### SK-1（P1）同名去重与「项目胜出」在生产不存在，且项目的锁锁不住全局双胞胎

`SkillLoader::discover` 的文档（`discovery.rs:35-40`）写：

> Collection order makes project skills win over global ones for the same name: **`SkillManager::get` resolves the first same-name match**, so the project tier … is collected first.

而 `SkillManager` 在生产**零消费者**（见 SK-2）。生产两条消费路径都不做同名解析：

- 系统提示词清单（`cli/run.rs:2811-2815`）：
  ```rust
  let pairs: Vec<(&str, &str)> = skills.iter()
      .filter(|skill| skill.model_invocable())
      .map(|skill| (skill.name.as_str(), skill.description.as_str()))
      .collect();
  ```
  逐 skill 过滤后**全量**喂给 `core::prompt::skill_listing_layer`；
- 斜杠补全（`cli/completion.rs:72-88`）：`skills.iter().filter(|s| s.user_invocable)` 全量 push。

`discover()` 返回的是「项目层在前 + 全局层在后」的**全量 Vec**，去重责任被文档指给了一个没人用的类型。后果：

1. **清单重复**：项目与全局各有一个 `review` → `<available_skills>` 里出现两行 `- review: …`（描述不同），模型无法判断该读哪一个（并见 SK-5：清单里没有路径）；
2. **斜杠菜单重复**：菜单里两个 `/review`（`ItemKind::Skill` 各自携带不同 body），`expand_skill_line` 只能按序取首个；
3. **安全方向的问题**：项目 skill 声明 `disable-model-invocation: true` 想锁住这个名字时，**全局同名 skill 不在过滤之列**——`model_invocable()` 是逐 skill 判定的，全局那份没有该标记 → 照样进清单、照样可被模型调用。项目以为锁住了，实际没有。

spec 017 的证据测试 `test_project_skill_wins_over_global_same_name`（`tests.rs:331-367`）恰恰断言的是这条不成立的性质，而它通过 `SkillManager::get` + `model_can_invoke` 断言（两处都是死代码），最后一句断言写着「the project gate is honoured, **not bypassed by the global twin**」——**生产里正是被 bypass 的**。同一 crate 的 `test_same_name_different_source_not_reannounced` 还明确断言「both tiers announced once」，把这个行为当成了正确语义。

**建议**：把同名解析放到生产消费路径上（`discover()` 内按名去重并保留项目层，或让 `skills_layer_with_diagnostics` / `build_sources` 走一个共用的「按名解析」函数），并把 `test_project_skill_wins_over_global_same_name` 改为断言生产清单（而非死类型），同时把 `test_same_name_different_source_not_reannounced` 的语义与之一并对齐。

### SK-2（P1）`manager.rs` 是死代码，而 spec 017 的「禁止做」与生产相反

逐符号在 crate 外的调用点计数（`grep` 全仓）：

| 符号 | crate 外调用点 |
| --- | --- |
| `SkillManager` | **0** |
| `inject_skill_listing` | **0** |
| `reset_sent_skill_names` | **0** |
| `model_can_invoke` | **0** |
| `SkillListing` / `LISTING_MARKER` | **0** |
| `Skill::active_for` | **0**（9 处调用全在 `tests.rs`） |
| `parse_skill` | 1（本 crate 的 `discovery.rs`；另 1 处在 `shadow-config/reload/report.rs`） |

生产实际是 171 定案的形态（`specs/shadow-171` 意图段：「本合约取 pi 形：skills 清单作为 `compose_system_prompt` **第六层（快照）**」）：清单在启动时一次性渲染进系统提示词（`cli/run.rs:2735` → `compose_session_prompt(..., &skills, ...)`），`<available_skills>` 块常驻稳定前缀——这与 005 的前缀稳定纪律是一致的，也正是 017 当年的「附件注入 user 轮」方案被换掉的原因。

于是 spec 017 现状：

| 017 文本 | 生产事实 |
| --- | --- |
| 意图：「skill 描述以附件注入 user 轮**而非静态 system prompt**」 | 清单就是静态 system prompt 的一层 |
| 禁止做：「**不把 skill 描述写入静态 system prompt**」 | 生产正是这么做的 |
| 已定决策：「`sentSkillNames` 去重防重发」「变更后 `resetSentSkillNames()` 让下一轮增量宣告新增/变更」 | 无增量注入，无去重状态 |
| `Rule: injection` 两场景（`test_skill_listing_incremental_inject` / `test_skill_change_incremental_announce`） | 只覆盖死代码，且过滤名都能解析 → lifecycle 校验发现不了 |

仓库的合约纪律要求「动合约代码前先读其边界区，禁止做是绝对规则」，而这里出现的是**合约本身与实现相反却无人修订**。171 也没有回头修订 017（只在自己的意图段说明取 pi 形）。**建议**：像 017 自己 2026-09-12 那次修订一样原地修订——删掉「不把 skill 描述写入静态 system prompt」与「附件注入」两条，把 injection 规则改写为「清单作为 `compose_system_prompt` 的快照层（171）」，并把两个场景的过滤名指向生产测试；同时删掉 `manager.rs`（连同它的 6 个测试），或明确标注为「保留能力、当前无消费者」并加结构守卫防止误用（core 里已有「生产消费者」结构守卫的先例，如 `run.rs:8856-8873`）。

### SK-3（P2）条件 skill（`paths`）未接线

`Skill::active_for` + `path_in_scope`（`skill.rs:66-100`）实现 gitignore 式的路径激活，9 处调用点全在 `tests.rs`（含 spec 场景 `test_conditional_skill_paths`）。生产清单不按 paths 过滤（`run.rs:2811` 只过滤 `model_invocable`）。PRD §8.3「条件 skill：`paths`（gitignore 式）使 skill 成为条件式——文件匹配才激活」与 017 的对应场景在生产不成立；用户写 `paths: [src/**]` 期待「只在碰 src 时激活」，实际是常驻清单。

**建议**：要么接线（在装配清单时按当前 cwd/会话触及路径做一次过滤——注意这会让清单随会话变化，需与 005 的前缀稳定纪律对齐：更可能是「按 paths 决定是否进快照」而非每轮重算），要么把 `paths` 从 017/PRD 的字段表里摘掉。这类「解析了但从不生效」的字段在用户面最容易被误信。

### SK-4（P2）`allowed-tools` / `when_to_use` / `version` 零消费者

| 字段 | 解析 | 生产消费 |
| --- | --- | --- |
| `allowed-tools` | ✅ | ❌（全仓 `skill.allowed_tools` 零命中；4 处 `.allowed_tools` 命中都是 `SubagentSpec`） |
| `when_to_use` | ✅ | ❌（清单只渲染 name+description，`skill_listing_layer(&[(name, description)])`） |
| `version` | ✅ | ❌ |

`allowed-tools` 是安全相关的一条：Agent Skills 规范里它是 skill 激活期间的工具白名单，用户据此以为「这个 skill 只能读文件」，而 shadow 从不施加该限制——**承诺比实际更窄**，方向与 SK-1 相反但同属「字段面纸面化」。`when_to_use` 在 PRD/017 里是触发提示，171 的 pi 形清单也不用它，导致该字段完全没有出口。

**建议**：`allowed-tools` 要么接线（激活期收窄工具集），要么从文档与 frontmatter 字段表里删除并在用户面明确「不支持」；`when_to_use`/`version` 同理。

### SK-5（P2）全局 tier skill 无路径线索，模型取不到

清单渲染（`core/prompt/mod.rs:344-372`）只有 `- {name}: {description}` 加两行指引（`core/prompt/texts.rs:166-168`）：

> Use the read tool to load a skill's SKILL.md when the task matches its description.

`Skill.source_path` 从不出现在提示里。对项目 skill，模型可以按 `.shadow/skills/<name>/SKILL.md` 猜；对全局 skill（`~/.shadow/skills/<name>/SKILL.md`），提示里没有任何线索，而 171 特意让全局 tier 在未受信项目里也保持可见（080/159 的信任语义族）。对照仓库其它清单的做法：instructions 的 header 带 `from {source_path}`（`instructions/loader.rs:182`），memory 索引行带 `(name.md)` 链接——**skills 是唯一不给定位线索的清单**。结果：全局 skill「被宣告但不可加载」。

**建议**：在清单行里带上可解析的定位（如 `- {name}: {description} (read {source_path})`），或让指引说明全局目录的位置。注意清单是稳定前缀的一部分，改动需与 005 的字节稳定纪律一起评估（这属于一次性格式变更，不是每轮漂移）。

### SK-6（P3）手写 FNV-1a 副本

`manager.rs:112-119`：

```rust
let mut hash = 0xcbf2_9ce4_8422_2325_u64;
for byte in body.as_bytes() { hash ^= u64::from(*byte); hash = hash.wrapping_mul(0x0000_0100_0000_01b3); }
```

这正是 `shadow_protocol::fnv1a`（本 crate 已依赖 `shadow-protocol`）的实现。core 有一条结构守卫断言 core 内不存在 standalone fnv1a 定义（`core/agent/mod.rs:5177-5179`），但守卫范围不覆盖 shadow-skills → 副本存活。建议改为调用单源（若按 SK-2 删掉 `manager.rs`，此项自然消失）。

### SK-7（P3）列表语法在 skills 与 agents 两面含义不同

`shadow-skills::parse_list`（`skill.rs:203-228`）：无逗号时按**空白**切分，`paths: [src lib]` → 两个模式（有测试 `test_bare_scope_matches_any_depth_and_space_list_parses`）。
`shadow-agents::list`（`agents/agent.rs:238-250`）：只按**逗号**切分，`tools: [read write]` → 一个条目 `"read write"`，与任何工具名都不匹配 → 子代理零工具（见 agents 报告的 AG-3）。

同一份「方括号列表」语法在两处 frontmatter 里含义不同，且两处都静默。建议收敛为一个共享的列表解析（单源），并让无法解析的条目产生诊断。

### SK-8（P3）「gitignore 式」声明过度承诺

`path_in_scope`（`skill.rs:78-100`）分两支：

- 无 glob 元字符：裸前缀匹配「本体 / 子树 / 任意深度的同名目录」——这条实现正确且有测试；
- 含 glob 元字符：交给 `glob::Pattern::matches_path`。而 `glob` crate **不是 gitignore 语义**：不支持 `**` 递归、不支持 `!` 取反、`.` 开头文件的处理也不同。`paths: [**/*.rs]`、`paths: [!test]` 这类写法会静默失效（后者被当字面模式，永不匹配）。
- 另外 `/docs`（gitignore 的前导斜杠=锚定根）会走「无元字符」支：`Path::new("/docs")` 与相对 candidate 既不等也不 `starts_with`，components 比较也永不相等 → **永不匹配且无任何提示**。Windows 上 gitignore 默认大小写不敏感，而这里是 `Path`/`glob` 的字节比较（大小写敏感），跨平台语义不同。

建议：把文档从「gitignore 式」改成准确描述（「裸前缀 + 有限 glob」），或换用真正的 gitignore 匹配实现（仓库已依赖 `ignore` crate——`shadow-core` 的 grep 内核用的是 `ignore`/`grep-*`，语义一致性问题可以顺带解决）。

### SK-9（P3）目录级 IO 失败静默

`discovery.rs:62-66`：

```rust
let Ok(entries) = std::fs::read_dir(dir) else {
    return;                       // 目录不可读 → 静默当空
};
```

而 manifest 级失败**有**诊断（`discovery.rs:76-84`，注释明确引用 contract 086「reload IO observability」）。同一个函数里两种 IO 失败的处理不一致：`.shadow/skills/` 权限不对时用户零线索。对照 shadow-agents 的 `collect_dir`（连 manifest 级都静默，见 agents 报告 AG-4）——**本 crate 的做法是对的，应当推广到 agents**，只差把目录级也补上。

### SK-10（P3）指纹覆盖不全

`inject_skill_listing` 的指纹是 `name|description|body`（`manager.rs:76-82`）。frontmatter 里 `paths` / `allowed-tools` / `user-invocable` / `disable-model-invocation` / `when_to_use` / `version` 的变更**不触发重新宣告**。当前无生产影响（整块死代码），但若按 SK-2 复活该机制，这里必须先修——`disable-model-invocation` 从 true 改成 false 而清单不刷新，正是 SK-1 那类「锁不住」的翻版。

## 通过的检查项

- **红线核对**：无向量检索/语义匹配（`CLAUDE.md` 明确「激活只由 `paths` 与显式调用决定」，实现确实只有 `active_for` 与名字匹配）；无 SQLite；无 `unwrap()`/`todo!()`/`unimplemented!()`（`tests.rs:75` 的 `unwrap()` 在测试内，`expect` 均带说明）；无 `unsafe`；无 `#![allow]`；未放宽 lint。
- **单源纪律（除 SK-6 外）**：frontmatter 切分走 `shadow_frontmatter::split`（`skill.rs:149`），未旁路；git root 探测走 `shadow_protocol::git_repository_root`（`discovery.rs:4`，2026-09-03 评审把本 crate 的私有 walk-up 副本删掉并入 protocol）；清单渲染单源在 `core::prompt::skill_listing_layer`（171 定案的唯一渲染点），CLI 不自拼。
- **信任门控（080/159 的定案）**：`SkillLoader::new(cwd, Option<PathBuf>, trusted)`；`global_dir: None` 时**跳过全局 tier 而非回退 CWD 相对路径**（注释写明了 159 的冒充缺陷形态）；未受信项目不扫项目树但全局照常（有测试 `tests.rs:316-320` 覆盖「untrusted 项目 + None global = 零 skill」）；`trusted` 由 `Config::project_trusted()` 决定而非硬编码（080 修的缺陷保持修好状态）。
- **发现顺序与边界**：从 cwd 逐级向上到 git root（含），项目层在前；`filesystem_root` 兜底非 git 目录；`manifest.exists()` + 读失败诊断正确处理 TOCTOU（注释显式说明「存在但读不了」必须上报）。
- **解析严格性与错误面**：缺 `name`/`description`、缺 frontmatter、非法布尔分别报不同错误（`test_invalid_frontmatter_rejected`）；frontmatter 空白行跳过、非法行报错而非静默丢字段；CRLF 与 EOF 无尾换行都能解析（`test_crlf_frontmatter_parses`、`test_frontmatter_close_at_eof_without_trailing_newline`）——注意这些用例同样受 shadow-frontmatter FM-1（混合行尾吞正文）影响，本 crate 的样例都没覆盖正文含 `---` 的情形。
- **门控字段的语义方向**：`user_invocable` 默认 true（`unwrap_or(true)`）、`disable_model_invocation` 默认 false——默认值方向与「不误伤」一致，且非法值报错而不是静默取默认。
- **spec 过滤名**：6 个场景的过滤名与实现中的测试函数名全部对得上（无悬空），但其中 4 个指向的是死代码路径（SK-1/SK-2/SK-3）。

## 建议优先级

1. **SK-1**：唯一有安全含义的一条（项目的锁被全局双胞胎绕过），且修法直接——把同名解析放到生产清单/菜单路径上。
2. **SK-2**：合约与实现相反的治理问题。先定「删 `manager.rs` 还是标注保留」，再原地修订 017（含那条与生产冲突的「禁止做」）——否则 017 会持续误导评审。
3. **SK-3 / SK-4 / SK-5**：三处「字段/能力面纸面化」。建议一次性决定每个字段是接线还是摘除，别继续让 PRD/017 承诺它们。
4. **SK-6**（随 SK-2 自然解决）、**SK-9**（把 agents 的同类缺陷一起修）、**SK-7 / SK-8 / SK-10**：收尾。
