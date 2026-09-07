# Task Plan: Round 3 — shadow 启动速度优化（MCP 4.2s 阻塞首帧）

## Goal
用户反馈启动变慢难以接受。实测：完整配置（双 npx MCP）启动到可交互 4.7~4.8s，无 MCP 基线 0.49s
——MCP 接线独占 88%。目标：对齐 codex 启动形态（TUI 先行、MCP 后台并化），启动到可交互
显著下降（预期 <1s @ 双 npx 配置），且 MCP 工具迟到可用、行为零回归。

## Current Phase
Round 3 COMPLETE（186 实现全绿 + 实测复测达标，待提交）

## Phases

### Phase 1: 复现与根因取证（systematic-debugging Phase 1）— COMPLETE
- [x] 实测矩阵：full 4.7~4.8s / clean 0.49s / resume 4.9s（MCP 不分冷热）
- [x] 分解：MCP 串行接线 4.2s（88%）；非 MCP 路径 0.49s 健康（二进制 6ms+探测 100ms 有界）
- [x] 根因三因子：串行 for-await / 接线在首帧前 / npx@latest 固有 2~3s（可波动 6.8s）
- [x] codex 参考取证：join_all 并发+required/optional 分级+1s grace+目录缓存+TUI 先行
- [x] findings.md 落盘
- **Status:** complete

### Phase 2: 方案定夺（用户 AskUserQuestion）— COMPLETE
- [x] 限流 4 固定（不加配置键）；CPU 疑虑经 8 核实测证实（97% vs 66% vs 41%）
- [x] 仅 interactive 后台化；run/rpc/serve 保持 await 语义
- [x] dormant/目录缓存不建（写入排除范围）
- [x] npx @latest 文档建议采纳
- **Status:** complete

### Phase 3: 修复合约起草（新合约 186）— COMPLETE
- [x] specs/shadow-186-m5-mcp-concurrent-startup.spec.md（15 场景 6 Rule）
- [x] agent-spec lint Quality 100% 零 finding（exit 0）
- **Status:** complete

### Phase 4: 实现 + 验证 — COMPLETE
- [x] ToolRegistry RwLock 内建可变性（82 处调用面迁移，077/164 语义零变化）
- [x] wiring 并发化：Semaphore(4) + handshake_all（声明序返回）+ register_wired 分段
- [x] interactive 后台接线 + 事件循环 McpWiring 臂（注册/rebuild/notice 全在循环内）
- [x] JoinHandle 双 poll panic 根治（select! 臂构造纪律）
- [x] workspace 2063/0 + clippy 0 + fmt OK + lifecycle 186=15:15 零 skip + 五姊妹零 skip
- [x] 实测：interactive 4.7~4.8s → 0.49~0.59s；resume 4.99s → 0.55s；MCP 迟到就绪实证
- **Status:** complete

## Key Facts
| 事实 | 出处 |
|------|------|
| 串行接线点 wiring.rs:256 | wire_mcp_servers_with_reports for-await |
| 接线在首帧前 | build_agent:338 → run_tui TerminalGuard |
| npx@latest 单次 2.0~3.1s（波动 6.8s） | /tmp 实测 |
| 用户 connect_timeout_secs=120 | shadow.toml:126/131 |
| 迟到注册通道已有 | schema_memo+toolset_changed_rebuild（062） |
| registry 无内建可变性 | Arc<ToolRegistry> + &mut register |
| codex: join_all+grace+缓存 | tool_catalog.rs capture_binding_with_metadata |
