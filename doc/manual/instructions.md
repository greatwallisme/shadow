# 指令文件：AGENTS.md / CLAUDE.md

指令文件是**你写给模型的仓库级约定**。shadow 通常从 `AGENTS.md` 读，同时兼容
`CLAUDE.md`。这一层与 [memory.md](memory.md) 的区别：指令文件是**你手写的、随 git 提交的
规则**；记忆是模型与你协作沉淀的、本地的经验。

## 1. 两条通道

| 通道 | 覆盖范围 | 进哪个上下文 | 何时加载 |
| --- | --- | --- | --- |
| **eager（前缀）** | git root → cwd 的目录链 + 用户级 | **系统提示稳定前缀** | 启动时一次 |
| **lazy（尾部追加）** | cwd **严格子目录** | 会话尾部 `<system-reminder>` 消息 | 首次 read 命中时，下一回合 |

为什么要两条：多 crate 仓库里每个 crate 自己的 `CLAUDE.md` 位于 cwd 之下，eager 链看不到
它们。lazy 通道补上这一层，而它**追加在尾部**，所以不碰系统前缀——`read` 某个 crate 的
文件不会打穿缓存。

## 2. 发现规则

- 从 **git root 到 cwd** 逐级收集（越接近工作目录优先级越高）。
- **同目录并存 `AGENTS.md` 与 `CLAUDE.md` 时只取 `AGENTS.md`**（互斥，不是叠加）。
- `.shadow/AGENTS.md` 独立收集，不参与上面的互斥。
- 用户级指令文件也并入（优先级低于项目）。
- 文件名按 `read_dir` 的**字节名**匹配：大小写不敏感的文件系统上，`agents.md` 不会应答
  `AGENTS.md` 的探测。

## 3. frontmatter

```markdown
---
paths: ["crates/shadow-core/**"]
---

正文……
```

- **`paths`**：路径限定。装配时**一次性走树取证据**再定去留——没有匹配文件的文档整个
  不进合并集。所以一个只对某些目录有意义的规则不会污染全局前缀。
  - 证据只认**文件条目**，空目录不作为裸 scope 证据。
  - 尊重 `.gitignore`，剪枝 `.git`，包含隐藏条目，上限 5 万条（`MAX_SCOPE_EVIDENCE_ENTRIES`）。
  - 非 git 仓库的 cwd 子树同样尊重 `.gitignore`。
  - 未受信项目**零树读取**，scoped 文档不激活。
- **`topic:`**：合并键。**空 `topic:` 视同未声明**（空白值不作合并键，文档互不吞并）。

## 4. `@import`

```markdown
@import ./docs/coding-style.md
```

- **`@import`** 导入文件**仅贡献正文**：它的 frontmatter 被剥离、不内联，它的键不生效。
- 嵌套深度上限 8（`MAX_IMPORT_DEPTH`）；成环、缺文件、用 `..` 或符号链接逃出根目录都会
  以具名错误拒绝；单份文档内容（含内联后）超帽同样拒绝——它会让前缀异常膨胀。

## 5. 缓存纪律（为什么这些规则存在）

指令前缀是**稳定系统提示前缀的组成部分**。所以：

- 加载时序与拼接次序变化都会破缓存。`paths` 的证据走树**只在装配时发生一次**。
- 定界符逃逸：正文里命中层级标记的字符会被改写成转义形态（global / project / workspace
  三种拼写全量），跨层级伪造块头也一并中性化。指纹与 `changed_vs` 仍哈希原始字节。
- lazy 通道从不碰系统前缀与已发送的对话字节。

## 6. 信任门

**项目未受信时，项目指令文件一律不读、不注入**——eager 与 lazy 两条通道都是零读取、
零注入。这是绝对规则。

解锁：`SHADOW_TRUST_PROJECT=1 shadow`。

## 7. lazy 通道的两条细节

- **触发**：`read` 工具成功读到一个位于 **cwd 严格子目录**的文件 → 下一回合开始时，把
  该文件所在目录到 cwd（不含 cwd）这条链上的指令文件收集进尾部。
- **写入断链**：模型用 `write` / `edit` 落盘的文件，其**所在目录**在本会话内跳过注入。
  判定是逐文件所在目录的——写 `dir/AGENTS.md` 判定的是 `dir/AGENTS.md` 自己那个目录，
  所以模型写指令文件本身即被抑制。跳过会上浮 `LazyInstructionSkipped`（会话级只报一次）。
  **操作者手写不受影响**。

## 8. 一个多 crate 仓库的推荐写法

```
repo/
├── AGENTS.md                      # 全局约定：提交风格、禁令、常用命令
├── crates/
│   ├── shadow-core/CLAUDE.md      # 本 crate 的架构不变量
│   └── shadow-tui/CLAUDE.md       # 本 crate 的渲染约束
```

- 根 `AGENTS.md` 进 eager 前缀，常驻。
- 各 crate 的 `CLAUDE.md` 位于 cwd 之下，eager 看不到；第一次 `read` 到该 crate 的文件时，
  它经 lazy 通道进尾部。这正是它们的正确位置（只在该 crate 被碰时才值得花 token）。

> 注意：**不要**在同一目录同时建 `AGENTS.md` 与 `CLAUDE.md`——`CLAUDE.md` 会被静默忽略。

## 9. 与 skill 的区别

| | 指令文件 | skill |
| --- | --- | --- |
| 形式 | 纯 markdown 正文 | `SKILL.md` + 附件目录 |
| 何时进上下文 | eager 进前缀 / lazy 进尾部 | 只有清单进提示，正文按需读 |
| 触发 | 始终（前缀）或命中目录（lazy） | 模型判断或 `/skill-name` |
| 适合 | 仓库约定、禁令、命令 | 可复用的多步流程、领域知识 |
