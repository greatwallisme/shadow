2026-10-25

# shadow-flags 优化方案：去掉生产路径上的 panic 面

## 一、现状

| 项 | 值 |
| --- | --- |
| 生产 LOC | 449 |
| 生产段 `expect` | **8**（10.3/k，全仓最密） |
| 其中锁中毒 panic | **4** |
| 依赖 | `chrono`、`thiserror`（零内部依赖） |

`crates/shadow-flags/src/registry.rs` 的 `FlagState`：

```rust
pub struct FlagState {
    registry: Arc<FlagRegistry>,
    values: Arc<RwLock<BTreeMap<String, bool>>>,
    changes: Arc<RwLock<VecDeque<FlagChange>>>,
}
```

4 处锁中毒 `expect`：

| 位置 | 代码 |
| --- | --- |
| `registry.rs:293` | `self.values.read().expect("flag values lock not poisoned")` |
| `registry.rs:325` | `self.values.write().expect("flag values lock not poisoned")` |
| `registry.rs:338` | `self.changes.write().expect("flag changes lock not poisoned")` |
| `registry.rs:358` | `self.changes.read().expect("flag changes lock not poisoned")` |

另外 4 处是合法的不可失败点（`expiry_date()` 的 RFC3339 常量解析等），不在本文范围。

## 二、为什么这值得单独处理

### 2.1 这是唯一进入交互路径的锁 panic

`values` / `changes` 的读写由 `/experimental` 命令驱动
（`registry.rs:315` 附近的注释记录了 `NF-5`：值写入与 ledger push 共享一个临界区）。
也就是说，操作员在 TUI 里敲 `/experimental` 时，走的就是这 4 条路径。

`shadow-tui` 的终端归还是 RAII guard，但 panic 发生在**命令处理内部**，
 unwind 会经过 TUI 的事件循环。虽然 `TerminalGuard::drop` 会执行，
但这条路径引入了本不必有的故障点。

### 2.2 与全仓立场矛盾

同类的锁在 4,481 行的 `shadow-config` 里是 0 个 panic，在 32,912 行的
`shadow-core` 里是 0 个生产 panic。一个 449 行的小 crate 有 4 个，
纯粹是因为它没有跟随全仓的 `into_inner` 默认。

**这正是 [opt-lock-policy.md](opt-lock-policy.md) 要解决的东西**，本文是它在
`shadow-flags` 上的具体落地。

### 2.3 被保护的数据是安全的

`values: BTreeMap<String, bool>` 与 `changes: VecDeque<FlagChange>` 都是
单次插入/弹出。一次 panic 不可能留下半插入的条目——`BTreeMap::insert`
与 `VecDeque::push_back` 都不是「先改一半再改另一半」的操作。

因此中毒后恢复数据是安全的，panic 没有正当理由。

## 三、设计

### 3.1 改用共享的 `lock` 工具（opt-lock-policy.md 第 3.1 节）

```rust
use shadow_protocol::lock::{read, write};

fn is_enabled_at(&self, name: &str, now: DateTime<Utc>) -> bool {
    let Some(def) = self.registry.get(name) else {
        return false;
    };
    if def.is_expired(now) {
        return def.default;
    }
    read(&self.values).get(name).copied().unwrap_or(def.default)
}
```

4 处机械替换，语义从「panic」变为「恢复」。

### 3.2 但 `NF-5` 的双锁顺序必须原样保留

`set` 的两个锁顺序（先 `values` 后 `changes`）是防死锁的既定约定
（`registry.rs:315` 的注释写得很清楚：「`changes` is taken second, the same
order every other reader of the pair uses, so no deadlock is possible」）。

改写时**只能替换取 guard 的那一个表达式**，不能重排临界区。这是本次改动
最容易出错的地方——`lock(&self.values)` 与 `self.values.lock()` 在同一位置，
但若顺手把 `let mut values = ...` 提前或延后一行，双锁顺序就可能变。

### 3.3 `shadow-flags` 的依赖方向

`shadow-flags` 目前**零内部依赖**（`Cargo.toml` 只有 `chrono` + `thiserror`）。
改用 `shadow_protocol::lock` 会新增一条 `shadow-flags -> shadow-protocol` 依赖。

检查是否会成环：

```
shadow-protocol 的内部依赖：无（它是底层真源）
```

`shadow-protocol` 不依赖任何 crate，所以新增这条依赖**不会成环**。
但它改变了 `shadow-flags` 的「零内部依赖」特性。

权衡：

| 选项 | 代价 |
| --- | --- |
| 引入 `shadow-protocol` 依赖 | 一个此前完全独立的 crate 有了内部依赖；但全仓 27 个 crate 里已有 26 个依赖它 |
| 在 `shadow-flags` 内本地定义 4 行 `fn lock` | 又是一份副本，与「单源」目标相悖 |
| 保留 `expect` | 保留 panic 面 |

**结论：引入 `shadow-protocol`。** 「零内部依赖」不是需要保护的性质，
「锁策略单源」是。

### 3.4 `expiry_date` 的 4 处 `expect` 保留

这 4 处包的是一次性常量解析（RFC3339 字面量、`OnceLock` 初始化），
按 `rust-design-patterns` 的 `expect` 用法定义（「确信不可能失败」）是正确用法。
但应加一条注释说明理由，让读者不必再判断：

```rust
static EXPIRY: std::sync::OnceLock<DateTime<Utc>> = std::sync::OnceLock::new();
*EXPIRY.get_or_init(|| {
    // Infallible by construction: the literal below is valid RFC3339, so this
    // `expect` is a compile-time-true assertion, not an error path.
    DateTime::parse_from_rfc3339("2030-01-01T00:00:00Z")
        .expect("the fixed expiry parses")
        .with_timezone(&Utc)
})
```

## 四、必须保留的约束

- [ ] `set` 的双锁顺序（`values` 先、`changes` 后）不变，`NF-5` 语义不变
- [ ] `NF-6` 语义：同值 set 不是 FLIP，不写 ledger
- [ ] `CHANGES_CAP = 256` 的窗口淘汰
- [ ] `FlagState::cache_key` 只指纹**旗标名**（不指纹值）——缓存前缀稳定性的硬约束
- [ ] 旗标值不进系统提示、不进稳定前缀（contract 005 latch 纪律、
      `test_flag_flip_preserves_request_bytes` 端到端守卫）
- [ ] 过期旗标从可切换面移除且运行时值被忽略

## 五、收益

| 项 | 现在 | 优化后 |
| --- | --- | --- |
| `/experimental` 路径的 panic 面 | 4 | 0 |
| 生产段 `expect` | 8（10.3/k） | 4（8.3/k，且全部是一次性常量） |
| 内部依赖 | 0 | 1（`shadow-protocol`，不成环） |
| 锁策略 | 与全仓不一致 | 与全仓一致 |

## 六、验证

```bash
cargo test -p shadow-flags
cargo test -p shadow-core test_flag_flip_preserves_request_bytes   # 前缀稳定性守卫
cargo clippy -p shadow-flags --all-targets
```

第二条是关键：旗标系统唯一的硬约束是「翻转不改请求字节」，改锁策略
不应影响它，但必须实测确认。

## 七、风险

**风险 1：新增 `shadow-protocol` 依赖会让 `shadow-flag-demo` 二进制也带上它。**
`shadow-flag-demo`（`crates/shadow-flags/src/bin/flag_demo.rs`）是用来演示
编译期死代码消除的。引入依赖会让 demo 二进制的体积/依赖面变化，可能影响
该演示的结论。对治：先跑 `cargo build -p shadow-flags --features demo-buildtime`
确认二进制仍只含 marker。

**风险 2：4 处替换中任一处误改锁顺序 → 并发 flips 的 ledger 顺序错乱。**
对治：`registry.rs` 已有针对 `NF-5` 的并发测试，替换后必须单独跑它。
