2026-10-25

# shadow-tui 优化方案：架构已合规，只收缓存簇

## 一、结论先行

`shadow-tui` **没有结构病**。这一份文档的主要价值是记录「为什么它可以不动」，
以及一处真实的改进点。

| 项 | 值 | 判断 |
| --- | --- | --- |
| 生产 LOC | 11,745 | 中等 |
| 生产段 `unwrap`/`expect` | 1.1/k | 全仓最低之一 |
| 生产段 `clone` | 4.0/k | 低于全仓均值 |
| `cfg` 属性 | 5 | 极少 |
| 对 `shadow_core::` 的引用 | **14 处** | **架构不变量成立** |

### 1.1 「TUI 只渲染不决策」这条不变量是真的

14 处引用逐条看，全部是**只读类型或纯展示投影**：

| 类别 | 引用 | 性质 |
| --- | --- | --- |
| 子代理运行快照 | `shadow_core::subagent::RunningDelegation`（4 处） | 只读展示 |
| 排队 prompt | `shadow_core::tools::QueuedPrompts`（2 处） | 存储句柄，TUI 只读 |
| `report_findings` 的投影 | `ReportFindingsArgs` / `ReviewFinding` / `ReviewOutcome` / `ReviewVerdict`（8 处） | 把工具结果渲染成卡片 |

**没有任何一处调用 `shadow_core::agent::*` 的决策面**（`AgentLoop`、
`ToolOrchestrator`、`compaction`）。这个 crate 确实只做渲染。

唯一的瑕疵是 `crates/shadow-tui/src/render/mod.rs:2309` 的
`pub queued: shadow_core::tools::QueuedPrompts`——`Model` 直接持有 core 的
类型。但 `QueuedPrompts` 是一个 `Arc<Mutex<VecDeque>>` 句柄，TUI 从不改它
（只读用于渲染队列预览），所以这是「共享只读视图」，不是决策耦合。

## 二、唯一的结构问题：三个缓存簇附着在 `Model` 上

`Model`（`render/mod.rs:2283`）**50 个字段**。其中 7 个不是「UI 状态」，
而是**渲染缓存**：

| 字段 | 类型 | 用途 |
| --- | --- | --- |
| `tasks_generation` | `u64` | 快照版本（缓存键） |
| `tasks_rows_cache` | `Option<(u64, u16, Instant, Vec<Line<'static>>)>` | 任务面板行缓存 |
| `tasks_active_form_cache` | `Option<(u64, Option<String>)>` | 活动行缓存 |
| `content_width` | `u16` | 渲染宽度 |
| `content_height` | `u16` | 渲染高度 |
| `measured_height` | `Cell<Option<usize>>` | 测量高度 |
| `wrapped_height_cache` | `Cell<Option<(u16, usize)>>` | 换行高度缓存 |

### 2.1 问题不在字段数，在「谁的职责」

面板状态（`tasks` / `tasks_panel_open` / `tasks_completed_seen`）是**模型数据**；
而上面 7 个是**这份数据的渲染派生**——它们存在的唯一理由是「不要每帧重算」。

把派生状态和数据放在同一个 struct，后果是：

1. 任何「修改 `tasks`」的代码都必须记得同时把 `tasks_generation` 加一，
   否则缓存不失效（`render/mod.rs:3452` 附近的注释写的就是这个约定：
   「Bumped by every snapshot fold — the cache key for the panel rows」）。
   这是**靠约定维持的一致性**，编译器不检查。
2. `measured_height` / `wrapped_height_cache` 用 `Cell` 实现「`&Model` 下的
   内部可变性」，这让 `&Model` 不再是纯只读语义——一个渲染函数可以改缓存，
   而签名看不出来。

### 2.2 这个问题有多严重：不严重

缓存失效错误的表现是「面板显示旧数据」，一帧之后就恢复，不是正确性问题。
所以这不是优先项。

## 三、设计：`RenderCache` 内嵌

```rust
/// Everything the renderer derives and memoizes. Held as ONE field so the
/// invalidation rule ("bump the generation when the snapshot changes") lives
/// next to the caches it governs, instead of as a convention spread across
/// the fold sites.
#[derive(Debug, Default)]
pub(crate) struct RenderCache {
    tasks: TasksCache,
    height: HeightCache,
}

#[derive(Debug, Default)]
struct TasksCache {
    generation: u64,
    rows: Option<(u64, u16, Instant, Vec<Line<'static>>)>,
    active_form: Option<(u64, Option<String>)>,
}

#[derive(Debug, Default)]
struct HeightCache {
    width: u16,
    height: u16,
    measured: Cell<Option<usize>>,
    wrapped: Cell<Option<(u16, usize)>>,
}
```

`Model` 的字段从 50 降到 44，失效逻辑收进一条：

```rust
impl RenderCache {
    /// THE invalidation point. Every fold that changes the task snapshot
    /// calls this instead of bumping a bare counter, so a new fold site
    /// cannot forget the caches that depend on it.
    fn tasks_changed(&mut self) {
        self.tasks.generation += 1;
        self.tasks.rows = None;
        self.tasks.active_form = None;
    }

    fn resize(&mut self, width: u16, height: u16) {
        if (width, height) != (self.height.width, self.height.height) {
            self.height.width = width;
            self.height.height = height;
            self.height.measured.set(None);
            self.height.wrapped.set(None);
        }
    }
}
```

关键收益：`resize` 现在把「宽高变了才失效」写成条件，而现有的
`reset_wrapped_height_cache`（`render/mod.rs:3537`）是一个无条件清空，
调用点必须自己判断要不要调。收进 `resize` 之后判断与清空在一处。

## 四、`render/mod.rs` 的 8,777 行：不拆

`render/mod.rs` 生产段 8,777 行，含 **46 个 struct**：

| 组 | struct |
| --- | --- |
| 文本与时间线 | `TextBuffer` `TurnInfo` `Notice` `ToolCard` `ToolResultView` `RenderedMarkdown` |
| 面板 | `McpPanel{Server,Tool}` `VaultPanel` `StatusPanel` `ResumePickerPanel` `RewindPickerPanel` `RewindChoicePanel` `SubagentViewPanel` `QuestionView` |
| 模型与渲染器 | `Model` `Renderer` `Palette` `Activity` `UiStats` `CardRow` |

这是「一个大文件里有很多小类型」，不是「一个巨型类型」。`impl Model` 有 64 个
函数、`impl Renderer` 有 62 个——按渲染面自然分组，且 46 个 struct 各自独立。

**判断：不拆。** 理由：

1. 这些类型**互相紧密引用**（每个面板都需要 `Palette`、`ContentWidth`、
   `Line<'static>`），拆文件会引入大量 `pub(crate)` 与跨模块 `use`；
2. 它们没有逻辑耦合——`VaultPanel` 的 18 个方法不碰 `McpPanel` 的状态；
3. 行数大但函数小（690 个 fn / 8,777 行 ≈ 12.7 行/函数），是可读的。

拆成 `render/panels/{mcp,vault,status,resume,rewind}.rs` 是可做的，
但收益是「文件小」，代价是「`use` 变多、内部字段要看 `pub(crate)`」。
在 `render/mod.rs` 当前的函数粒度下，**不划算**。

如果将来面板数量继续增长（比如到 10 个以上独立面板），再拆不迟。

## 五、必须保留的约束

- [ ] `Model` 的全部 `pub` 字段语义不变（`interactive.rs` 直接读写它们）
- [ ] 缓存不失效的最坏后果仍然是「一帧旧数据」，不能变成渲染错误
- [ ] 任务面板的 `tasks_generation` 缓存键语义（含终端高度桶 `u16`）
- [ ] 1 秒 linger 的完成态排序（`tasks_completed_seen`）
- [ ] `SUBAGENT_STREAM_CAP` / `SUBAGENT_STREAM_MAP_CAP` 的有界语义
- [ ] 模态面板的键盘归属规则（`interactive.rs` 拥有键盘，TUI 不抢）
- [ ] 终端归还的 RAII（`env/lifecycle.rs` 的 `TerminalGuard`）
- [ ] kitty 键盘增强协议的 push/pop 配对（contract 130）

## 六、收益

| 项 | 现在 | 优化后 |
| --- | --- | --- |
| `Model` 字段 | 50 | 44 |
| 缓存失效点 | 约定（多处 bump） | `RenderCache::tasks_changed` 一处 |
| 宽高变化的失效判断 | 调用点自行判断 | `resize` 内判断 |
| 架构不变量 | 成立 | **不变** |

## 七、施工顺序

1. 抽 `RenderCache`，`Model` 加一个字段；缓存字段先保留（并行期）。
2. 逐个把读写点指到 `RenderCache`，删旧字段。
3. 用 `resize` 替换 `reset_wrapped_height_cache` 的调用点。

`shadow-tui` 有 13,721 行测试，是全仓测试最密的 crate 之一；
每步之后跑 `cargo test -p shadow-tui` 即可，无需额外验证手段。
