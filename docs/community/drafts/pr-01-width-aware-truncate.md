# fix(tui): 摘要路径统一切换为显示宽度截断

- 前置 issue：issue-01（TUI 摘要类文案按字符数截断，CJK 宽字符下显示宽度翻倍导致卡片行错乱）
- 变动类型：B 修 bug + D 跨 crate（shadow-tui、shadow-cli）

## 改动内容

`truncate()` 按字符数截断（CJK 实际显示宽度翻倍溢出面板，卡片行错乱）。修复：三处消费点统一切换到仓库已有的宽度感知实现，`truncate()` 本身改为委托，消除按码点截断的入口：

- `crates/shadow-tui/src/render/mod.rs:1066-1073` — `truncate()` 实现改为委托 `truncate_to_width`（`mod.rs:9619-9632`）
- `crates/shadow-cli/src/interactive/commands.rs:478` — `pivot_preview` 改用 `truncate_to_width`
- `crates/shadow-cli/src/run.rs:5641-5648` — `clip_memory_trail_text` 同步切换

## 合约与测试

- 合约前置：在 `specs/generated/shadow-tui.spec.md` 与 `specs/generated/shadow-cli.spec.md` 补场景「摘要截断不超过面板显示宽度（含 CJK 输入）」，测试先红后绿。
- 新增测试：
  - `truncate_respects_display_width_for_cjk`（shadow-tui）
  - `pivot_preview_respects_display_width_for_cjk`（shadow-cli）
- 先红证明：（提交时贴 CI 输出）

## 验收清单

- [ ] `agent-spec lint <spec> --min-score 0.7`
- [ ] `agent-spec contract <spec>` 已读，Forbidden 未违反
- [ ] `agent-spec lifecycle <spec> --code . --format json` 0 fail 0 skipped（两份 spec）
- [ ] `cargo test -p shadow-tui` / `cargo test -p shadow-cli`
- [ ] `cargo fmt --check`
- [ ] `cargo clippy -p shadow-tui --all-targets` / `-p shadow-cli --all-targets` 零警告
- [ ] `agent-spec guard --spec-dir specs/generated --code . --min-score 0.7`
- [ ] `bash scripts/spec-gate.sh --staged`

## 冻结表面确认

- [ ] 缓存前缀：不触碰（摘要渲染是 TUI 出口层，不进请求前缀）

## 平台确认

- [ ] linux / macOS / windows 同源：纯文本宽度计算；pty_e2e 按 default profile 全量跑
