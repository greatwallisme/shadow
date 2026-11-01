# shadow-instructions — 项目指令文件层（023/159/172）

发现 `AGENTS.md` / `CLAUDE.md` 指令文件并构建**稳定系统提示前缀**（HLD §7.1）。

## 模块

- `loader.rs` — eager 发现：git root→cwd 链 + 用户级合并；`directory_docs` 同目录并存 AGENTS.md 与 CLAUDE.md 时**只取 AGENTS.md**（159 互斥），`.shadow/AGENTS.md` 独立收集
  - `paths:` 路径限定**装配时定去留**（2026-09-23 修订，017 条件 skill 同款）：受信装配一次走树取证据（`MAX_SCOPE_EVIDENCE_ENTRIES` 帽、hidden 含入、`.git` 剪枝、ignore 尊重——`require_git(false)` 使非仓库 cwd 子树同样尊重 `.gitignore`；证据仅文件条目，空目录不作裸 scope 证据），无匹配的文档不进合并集；未受信零树读取→scoped 文档不激活；列表值走 `shadow_frontmatter::parse_list` 共享语法
  - 空 `topic:` 视同未声明（空白值不作合并键，文档互不吞并）
  - `prefix_inject` 渲染面做**定界符逃逸**（033 纪律参数化 `escape_delimiter_pairs`）：内容命中任一层级标记改写为 `ESCAPED_BEGIN_TAG`/`ESCAPED_END_TAG`（global/project/workspace 三拼写全量——跨层级伪造块头同样中性化）；指纹与 `changed_vs` 仍哈希原始字节
  - `@import` 导入文件**仅贡献正文**：frontmatter 剥离不内联，其键不生效
  - root 单算：walk 边界与包含性根自同一次 `git_repository_root` 派生；无仓库时 scope 证据根取 cwd 子树
- `lazy.rs` — lazy 通道（172）：read 工具命中 cwd 严格子目录文件 → 下一回合注入该目录链上的指令文件（尾部追加通道，前缀零破坏；非逐出去重）
  - 信任位由 tracker 自身携带：`Default` 即未武装（`collect` 恒空），生产经 `LazyTracker::trusted()`；cli 结构守卫测试钉装配点
  - **写入断链**（2026-09-23 修订）：模型 `write`/`edit` 落盘文件**所在目录**会话级跳过注入——判定逐文件所在目录（`dir/.shadow/AGENTS.md` 判定目录是 `dir/.shadow`，模型写入指令文件自身即被抑制），跳过上浮 `LazyInstructionSkipped` 且会话级一次（denial 集去重），操作者手写不受影响
  - reminder 头部路径为**显示面**：控制字符/不可见符剥除 + 尖括号中性化（160 同形，单源 shadow-sanitize）；dedup 键与事件 payload 保持原路径

## 边界

- 项目未受信（`projectTrust`）前不读取项目 instructions——lazy 通道零读取零注入，绝对规则（现为 tracker 结构承载，非仅装配门）
- 指令前缀是缓存稳定前缀的组成部分（005）：加载时序与拼接次序变化都会破缓存；`paths` 证据走树只发生在装配时一次
- 路径判定须 canonicalize 后 `starts_with`（评审修复定案：`..`/symlink 词法形态不得欺骗门）；文件名匹配按 `read_dir` 字节名（大小写不敏感 FS 不能让 `agents.md` 应答 `AGENTS.md` 探测）
- frontmatter 切分与列表解析单源在 `shadow-frontmatter`

## 验证

```bash
cargo test -p shadow-instructions
cargo clippy -p shadow-instructions --all-targets
# 改本 crate 任何行为前：先在 specs/generated/shadow-instructions.spec.md 补场景，再改代码。
# 七步法见仓库根 AGENTS.md（合同先于代码；第 4 步失败只许修码，不许改场景）。
agent-spec lifecycle --code . specs/generated/shadow-instructions.spec.md   # 跨 crate 一律 --code .
```
