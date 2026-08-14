# shadow M2 扩展层实现计划

## 目标

实现 M2 全部 13 个合约（012-024），每合约绑定 `测试:` 选择器跑 `agent-spec lifecycle` 验证，
workspace 零警告零错误。基线 = M1 已提交（a6b47ed）。

## 实现顺序（依赖拓扑）

**Phase 1 - 独立叶子**（依赖 M1 已就绪）：
1. [x] 024 Feature flags（shadow-flags，含 /experimental）
2. [x] 013 Hooks（shadow-hooks，16 事件 × 4 命令 × 决策/失败语义）
3. [x] 023 Project instruction files（shadow-instructions，AGENTS.md/CLAUDE.md）
4. [x] 012 MCP client（shadow-mcp，stdio + streamable HTTP + SSE）
5. [x] 020 Cache diagnostics（shadow-core/src/diagnostics + /status）
6. [x] 021 OpenAI adapter（shadow-provider/src/openai）
7. [x] 022 SDK（shadow-sdk + docs/protocol）

**Phase 2 - Lua 轨道**：
8. [x] 015 Lua runtime（shadow-lua，mlua vendored 沙箱 + shadow.* 白名单）
9. [x] 016 Lua stdlib（shadow-lua/stdlib，14 模块）

**Phase 3 - 依赖 Lua**：
10. [x] 017 Skills（shadow-skills，SKILL.md + skill_listing 增量注入）
11. [x] 018 Agents（shadow-agents，frontmatter + 优先级 + spawn）
12. [x] 014 Slash commands（shadow-commands，内建 + markdown/Lua 自定义）

**Phase 4 - 集成**：
13. [x] 019 Config hot reload（shadow-config/src/reload，watch + /reload）

## 每合约交付

- 实现代码（零占位/mock）[x]
- 绑定 `测试:` 选择器对应测试函数 [x]
- `agent-spec lifecycle <spec> --code .` exit 0 [x]（13/13）
- workspace `cargo test`（235）/ `clippy -D warnings` / `fmt --check` / `doc -D warnings` 全绿 [x]

## 状态

- Phase 1: complete
- Phase 2: complete
- Phase 3: complete
- Phase 4: complete
