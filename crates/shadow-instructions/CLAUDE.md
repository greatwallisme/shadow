# shadow-instructions — 项目指令文件层（023/159/172）

发现 `AGENTS.md` / `CLAUDE.md` 指令文件并构建**稳定系统提示前缀**（HLD §7.1）。

## 模块

- `loader.rs` — eager 发现：git root→cwd 链 + 用户级合并；`directory_docs` 同目录并存 AGENTS.md 与 CLAUDE.md 时**只取 AGENTS.md**（159 互斥），`.shadow/AGENTS.md` 独立收集
- `lazy.rs` — lazy 通道（172）：read 工具命中 cwd 严格子目录文件 → 下一回合注入该目录链上的指令文件（尾部追加通道，前缀零破坏；非逐出去重）

## 边界

- 项目未受信（`projectTrust`）前不读取项目 instructions——lazy 通道零读取零注入，绝对规则
- 指令前缀是缓存稳定前缀的组成部分（005）：加载时序与拼接次序变化都会破缓存
- 路径判定须 canonicalize 后 `starts_with`（评审修复定案：`..`/symlink 词法形态不得欺骗门）；文件名匹配按 `read_dir` 字节名（大小写不敏感 FS 不能让 `agents.md` 应答 `AGENTS.md` 探测）
- frontmatter 切分单源在 `shadow-frontmatter`

## 验证

```bash
cargo test -p shadow-instructions
cargo clippy -p shadow-instructions --all-targets
agent-spec lifecycle --code crates/shadow-instructions specs/shadow-023-project-instruction-files.spec.md
```
