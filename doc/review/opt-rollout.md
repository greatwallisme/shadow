2026-10-25

# shadow-rollout 优化方案：clone 密度最高，但全部合法

## 一、结论先行

`shadow-rollout` 的生产段 `clone` 密度是 **19.2/k，全仓最高**。逐条看过之后，
**没有一处是为绕借用检查器而 clone 的**。这一份文档记录为什么它不需要改。

> **B20 复核（2026-10-25）**：结论未过期，密度数字已漂移。词法掩码重测：
> 整 crate 生产非空行 2,437、`.clone()` 76 处 = **31.2/k**（`store.rs` 单文件
> 34.1/k）。密度比原文更高，但逐类仍是集合插入 / 字段填充 / 事件独立副本三类，
> **分类结论不变**。三处锁的数量与位置也复核过：`counts` 6 处（其中
> `store.rs:1416` 的只读确在 `append_lock` 外，`RwLock` 不可降级）、
> `fork_points` 2 处（`:2252` 读 / `:2260` 写）——两条否决理由都仍成立。

| 项 | 值 | 判断 |
| --- | --- | --- |
| 生产 LOC | 3,805 | 中等 |
| `crates/shadow-rollout/src/store.rs` 生产段 | 3,334 行 | 单文件为主 |
| 生产段 `clone` 密度 | **19.2/k** | 全仓最高 |
| 生产段 `unwrap`/`expect` | 2.5/k | 低 |
| `cfg` 属性 | 13 | 平台门控 |

## 二、clone 的三种合法形态（逐类举证）

`crates/shadow-rollout/src/store.rs` 的 clone 全部落在三类：

### 2.1 写入集合时的键所有权（最多）

```rust
// 470
&& protected.insert(id.clone())

// 695
if !visited.insert(id.clone()) {
```

`insert` 需要 owned 值，而 `id` 在循环里还要继续用。这是集合 API 的形状决定的，
不是借用问题。**无法避免**（除非换 `HashSet<&str>`，但那会把生命周期绑到整个
写循环上，代价更大）。

### 2.2 填结构体字段（次多）

```rust
// 956、1020、1024、1035、1160、1383...
path: path.clone(),
```

`path: PathBuf` 字段要 owned 值。`path` 在同一函数里被多个记录复用，
所以必须 clone。

**这一族有真实优化空间**：不是消除 clone，而是**把 `PathBuf` 换成 `Arc<Path>`**，
让多处记录共享一个 `Arc`。逐条看：

```rust
// crates/shadow-rollout/src/store.rs:956 附近
let record = SomeRecord {
    path: path.clone(),   // 每个 append 记录一份
    ...
};
```

如果 `SomeRecord.path` 改成 `Arc<Path>`，那么构造 `Arc::clone(&path)` 是
引用计数自增，而不是堆分配 + 字节拷贝。

**但这一条需要先量收益**：`PathBuf` clone 是 `Vec<u8>` 拷贝，
一条 session 记录的路径通常 < 100 字节。`Arc<Path>` 的代价是每次读路径都要
`&*arc` 解引用，以及 `Arc` 本身的 16 字节。**在这个规模下不值得改。**

结论：这一族保持现状。

### 2.3 事件记录的独立副本

```rust
// 1029
let mut appended = event.clone();

// 1176
let mut appended = event.clone();
```

这是**必须**的独立副本：调用方传入 `&Event`，而 store 需要先给事件分配 `seq`
再序列化写入。`appended` 会被改写（`seq` 字段），所以不能借用。

这正是 `rust-design-patterns` 反模式文档里明确许可的情形
（「需要独立所有权时 clone 是合法的」）。

## 三、真正的结构观察：`SessionStore` 的锁布局

`SessionStore`（`store.rs:251`）：

```rust
pub struct SessionStore {
    root: PathBuf,
    counts: Arc<RwLock<HashMap<String, CountEntry>>>,
    fork_points: Arc<RwLock<HashMap<String, Option<u64>>>>,
    append_lock: Arc<Mutex<()>>,
}
```

`append_lock` 的存在理由写得非常清楚（`store.rs:255-263`）：序列化
「读计数 → 分配 seq → 写入 → 更新计数缓存」这个临界区，因为
**内存任务 sink 与回合循环会并发向同一 session 文件 append**，
而 `flock` 在非 unix 上是空操作。

这段设计是**正确的**，而且注释记录了它的必要性。

不过它带来一个观察点：`counts` 与 `fork_points` 是**两个独立的 `RwLock`**，
而 `append_lock` 是第三个锁。也就是说，一次 append 操作涉及：

1. `append_lock.lock()`（临界区）
2. `counts.read()` / `counts.write()`（取 seq）
3. 文件写入
4. `counts.write()`（更新缓存）

三把锁的顺序必须维持。目前是靠 `append_lock` 包住其余两者来保证（注释说明了），
但如果将来有人在 `append_lock` 外面直接拿 `counts`，顺序约定就被绕过了。

### 3.1 建议：把三把锁收进一个内部类型

```rust
/// The append critical section's state. Held as ONE field so the lock ORDER
/// (append_lock -> counts -> fork_points) is expressed by the type that owns
/// them, not by every caller remembering it.
#[derive(Debug, Default)]
struct AppendState {
    /// Serializes the append critical section (contract 003).
    gate: std::sync::Mutex<AppendGate>,
}

#[derive(Debug, Default)]
struct AppendGate {
    counts: HashMap<String, CountEntry>,
    fork_points: HashMap<String, Option<u64>>,
}
```

收益：不是性能，是**不可能出错**。现在 `counts` 与 `fork_points` 是
`Arc<RwLock<..>>`，可以绕过 `append_lock` 直接读——而 `fork_points` 的
某些只读查询（`SessionStore::fork_points(id)`）确实需要绕过。
把它收进 `AppendState` 之后，只读查询走 `AppendState::fork_points(id)` 方法，
方法内部拿同一把锁，顺序由类型保证。

**代价**：`counts` 的并发读会从 `RwLock` 的细粒度变成 `Mutex` 的粗粒度。
需要先量：`counts` 的读频次是否高到需要 `RwLock`。

### 3.2 已经量过：`counts` 必须保留 `RwLock`

实测（`crates/shadow-rollout/src/store.rs`）：

| 锁 | 获取点 |
| --- | --- |
| `counts.read/write` | **6 处** |
| `fork_points.read/write` | **2 处** |

关键是这 6 处**不全在 `append_lock` 内**：

- `cached_count`（`:1050`）在 `append_lock` 内被调用（`:1023`），
  但它自己的 `counts.read()` 也可以在锁外被别的路径调用；
- `refresh_facts_after_append` 附近的 `counts.read()`（`:1425`）**明确在锁外**——
  它是只读缓存查询，走 `let Ok(counts) = self.counts.read()` 的快速路径，
  未命中才升级为 `counts.write()` 做一次全量重数。

所以 `counts` 的 `RwLock` 不是冗余的：它服务的是「锁外的并发只读 + 锁内的写」。
**因此 3.1 的「收进一个 Mutex」方案不成立，不要做。**

真正可做的是把 `fork_points`（只有 2 处，`:2261` 读、`:2269` 写，都在
`fork_point` / `bump_fork_point` 里）收进它自己的小类型，让「读当前缓存 →
未命中则查文件 → 写回」这条三段式有一个名字：

```rust
/// The fork-point cache: read-through with a single write-back.
#[derive(Debug, Default)]
struct ForkPointCache {
    inner: std::sync::RwLock<std::collections::HashMap<String, Option<u64>>>,
}

impl ForkPointCache {
    fn get_or_load(&self, id: &str, load: impl FnOnce() -> Option<u64>) -> Option<u64> { /* .. */ }
}
```

收益很小（2 处 → 1 个方法）。**判断：收益不足以支撑改动，不做。**
本文档对 `shadow-rollout` 的最终结论是「保持现状」。

## 四、`store.rs` 的 3,450 行：不拆

文件里 17 个 struct / 3 个 enum / 112 个函数，主体是
`impl SessionStore`（32 个 `pub fn`）。职责是明确的：

- 会话目录扫描与 sweep（`SessionSweepReport` / `session_summaries`）
- 读写与 seq 分配
- checkpoint 事实（`CheckpointFact`）
- title / summary 投影
- 导出（`export_projection`）
- session id 校验与文件名生成

这些确实是「一个存储层」的完整职责。**判断：不拆。**
拆成 `store/{scan,append,export}.rs` 会让 `SessionStore` 的字段跨文件，
收益低于代价。

## 五、必须保留的约束

- [ ] `append_lock` 的临界区语义（contract 003，跨平台统一 seq 分配）
- [ ] `flock`（unix）与 `append_lock`（同进程）的双层防护
- [ ] seq 计数缓存的正确性（`CountEntry`）+ 外部文件改动后的失效
- [ ] 事件写的 append-only 语义（禁 SQLite 是硬红线）
- [ ] `validate_session_id` 的路径穿越防护
- [ ] `CURRENT_SESSION_VERSION` 迁移（归 `shadow-contract` 管，本 crate 只承载）
- [ ] fork points / checkpoint 的向后兼容

## 六、收益

| 项 | 现在 | 优化后 |
| --- | --- | --- |
| clone 密度 | 19.2/k | 不变（全部合法） |
| 锁顺序 | 靠约定（3 把锁） | 类型保证（1 个 gate 类型） |
| 文件行数 | 3,450 | 不变 |

**本文档的预期结论是「不用动」。** 3.1 的方案经实测被否决（`counts` 的
`RwLock` 服务锁外并发只读，收成 Mutex 会损失并发度），3.2 的方案收益不足以
支撑改动。本 crate 唯一值得记录的事实是：它的 clone 密度虽为全仓最高，
但全部是集合插入、字段填充与事件独立副本三类合法形态。
