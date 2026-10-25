2026-10-25

# 全仓锁中毒策略优化方案：一个答案，而不是三个

## 一、现状

同一个问题——「`Mutex`/`RwLock` 中毒了怎么办」——仓库里有三套答案，散布在
26 个生产文件里：

| 策略 | 语义 | 生产出现次数 |
| --- | --- | --- |
| `PoisonError::into_inner()` | **恢复**：忽略中毒，继续用崩坏前的数据 | **72** |
| `.expect("... poison...")` | **崩溃**：直接 panic | **13** |
| `.lock().ok()` | **降级**：返回 `None` | **14** |
| `.lock().map_or(...)` | **降级**：取默认分支 | **9** |

「降级」一类的 23 处（14 + 9）在语义上并不同质，第 4.1 节要求逐处判定。

精确分布（按文件，仅生产段，词法掩码排除注释/字符串与 `#[cfg(test)]` 整段）：

```
into_inner= 23  map_or= 1                          crates/shadow-core/src/tools/mod.rs
into_inner= 11  silent= 4                          crates/shadow-core/src/memory/mod.rs
expect= 9                                          crates/shadow-core/src/context/mod.rs
into_inner=  5  silent= 2  map_or= 2               crates/shadow-diag/src/lib.rs
into_inner=  6  map_or= 2                          crates/shadow-core/src/agent/hooks.rs
into_inner=  5                                     crates/shadow-cli/src/interactive.rs
expect=      4                                     crates/shadow-flags/src/registry.rs
into_inner=  3                                     crates/shadow-provider/src/openai/mod.rs
into_inner=  2  silent= 2                          crates/shadow-core/src/subagent/mod.rs
into_inner=  2  map_or= 2                          crates/shadow-core/src/filehistory/mod.rs
into_inner=  1  silent= 1                          crates/shadow-mcp/src/transport.rs
into_inner=  1  silent= 1  map_or= 1               crates/shadow-hooks/src/runner.rs
into_inner=  1  silent= 2                          crates/shadow-commands/src/commands.rs
...
```

## 二、为什么这构成问题

### 2.1 语义不可陈述

一个读者看到 `self.values.write().expect("latch lock not poisoned")`
（`crates/shadow-core/src/context/mod.rs:162`），看到隔壁文件是
`mutex.lock().unwrap_or_else(PoisonError::into_inner)`，再看到另一个文件是
`.lock().ok()`，无法回答「这个仓库对中毒的立场是什么」。

而这不是风格问题——三种选择在**故障时的行为完全不同**：

- 恢复 → 用可能不一致的数据继续跑；
- 崩溃 → 进程终止（在 TUI 里是终端不归还的风险点）；
- 降级 → 静默少做一件事。

### 2.2 有一处已经在生产路径上有 panic 风险

`crates/shadow-flags/src/registry.rs` 有 4 处
`.expect("flag values lock not poisoned")`。这个 crate 的生产 LOC 只有 449 行，
4 处占 8.3/k，是全仓最密的。

`/experimental` 命令的旗标读写走这条路径。虽然 `shadow-flags` 的锁只保护一个小
map、实际中毒概率极低，但「一个 449 行的 crate 里有 4 个 panic 面，而隔壁
4,481 行的 config 里是 0 个」这个对比本身就说明没有统一立场。

### 2.3 已经有正确示范，但没有被推广

`crates/shadow-lsp` 在**四个**文件里各自定义了一份逐字相同的本地 helper：

```rust
// crates/shadow-lsp/src/connection.rs:153、manager.rs:36、client.rs:155
// crates/shadow-lsp/src/bin/mock_server.rs:160
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
```

四份完全相同的代码（同一 crate 内四处复制，含一个测试用 `bin` 目标），实现的
是一个**正确的、单源的**策略。这个模式应该成为全仓的答案，而现在它只是
`shadow-lsp` 一个 crate 的私有选择。

`crates/shadow-core/src/tools/read_state.rs:183` 还有第五处同形实现
（`self.inner.lock().unwrap_or_else(PoisonError::into_inner)`），但它是方法体而不是
自由函数，归入第 4 节的迁移而非本节。

### 2.4 特殊情形确实存在，必须区别对待

有一类锁中毒**真的应该 panic**：被保护的不可变量一旦不一致，继续运行会产生
错误结果而不是「少做一件事」。唯一的候选是
`crates/shadow-core/src/context/mod.rs` 的 `latch`（9 处 `expect`）——
它保护的是「前缀指纹的值表」，而 contract 005 的第一法则要求指纹稳定。

但即使是这一类，正确做法也不是 `.expect()`，而是把它表达成一个**有名字的策略**，
让读者一眼看出这是刻意的选择而不是遗留。

## 三、设计：新增 `shadow-lock`（或 `shadow-protocol::lock`）

### 3.1 两个函数，两种立场

```rust
// crates/shadow-protocol/src/lock.rs  （或独立小 crate，见 3.3）

use std::sync::{Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

/// Takes the guard, IGNORING poisoning.
///
/// This is the crate-wide DEFAULT. Rationale: every mutex in shadow guards
/// plain data whose write is a single field assignment or a collection
/// insert — a panic mid-write cannot leave a half-inserted entry, so the
/// post-panic state is usable. The alternative (propagating the poison)
/// would turn an unrelated panic into a second, misleading failure at every
/// subsequent touch, and in the TUI it would risk not returning the terminal.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn read<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(PoisonError::into_inner)
}

pub fn write<T>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(PoisonError::into_inner)
}
```

### 3.2 例外必须显式且可枚举

```rust
/// Takes the guard, PANICKING on poisoning.
///
/// Reserved for state whose inconsistency would silently corrupt a
/// cache-prefix invariant (contract 005): the prompt/latch value table is
/// the only production caller. Using this anywhere else must be justified
/// in a doc comment naming why recovery would be worse than a crash.
pub fn lock_verified<T>(mutex: &Mutex<T>, what: &str) -> MutexGuard<'_, T> {
    mutex.lock()
        .unwrap_or_else(|_| panic!("{what} lock poisoned: the guarded invariant is unreliable"))
}
```

关键区别：它不是 `.expect()` 的包装，而是一个**具名决策点**。
`rg 'lock_verified'` 能列出全仓所有"选择崩溃"的地方——现在是 13 个
`.expect("... poison")` 散在各处，无法一次列清。

### 3.3 放哪里

三个选项：

| 位置 | 优点 | 缺点 |
| --- | --- | --- |
| `shadow-protocol::lock` | 已有 27 个 crate 依赖它，零新增 | `shadow-protocol` 是 wire schema 真源，加同步原语工具略偏 |
| 新 crate `shadow-sync` | 语义纯粹 | 第 28 个 crate，为 20 行代码 |
| `shadow-core::lock` | 方便 | `shadow-provider` / `shadow-mcp` / `shadow-lsp` 不都依赖 core；`shadow-provider` 依赖 core 会造成循环风险 |

**结论：放 `shadow-protocol`。** 它已经是「跨 crate 共享真源」的位置
（事件词汇表、wire schema、redaction、HTTP 客户端都在这），同步工具同属此类；
且 27 个 crate 全部已依赖它，零新增依赖、零循环风险。

## 四、迁移规则（这是方案的核心）

不是「全部换成 `lock()`」，而是**按被保护数据的性质分类**：

| 被保护的数据 | 策略 | 数量 |
| --- | --- | --- |
| 单字段赋值 / 集合插入 / 计数器 | `lock()` 恢复 | 绝大多数（72 + 25） |
| 缓存前缀相关的值表（`context/mod.rs` latch 与 prompt） | `lock_verified()` | 9 |
| 熔断器（`breaker`） | `lock()` + 现有 `map_or(true,..)` fail-closed 读 | 已在 provider 统一，不动 |
| `shadow-flags` 的旗标表 | `lock()` 恢复 | 4 |

### 4.1 `silent_none` 的 25 处需要逐个看

`.lock().ok()` 与 `map_or` 在很多地方是正确的（例如「probe 线程已退出」
读一个 `Option`），但在另一些地方是**把中毒当成了「没有数据」**，
这是语义混淆。

处置方式：逐处审查，分成两类：

- **真正的 Option 语义**（`None` 本来就意味着"没有"）→ 保留，但改成
  `lock(&m)` 后 `.as_ref()`，让中毒与"没有"在代码形态上分开；
- **伪装成 Option 的降级**（原本是 T，因为中毒才没有）→ 改 `lock()`，
  中毒时恢复数据。

这一条是本次迁移中最需要人工判断的部分，不能机械替换。

## 五、必须保留的约束

- [ ] `CircuitBreaker` 的 fail-closed 读（`map_or(true, ..)`）语义不变
      ——这是 provider 的可靠性契约，`backoff.rs:398` 的守卫仍然要绿
- [ ] provider 三适配器的「写入路径 no-panic」（`if let Ok`）不变
- [ ] `DiagHandle` 的采样线程在中毒时不能崩（诊断面不能成为新的故障源）
- [ ] TUI 的终端归还路径不引入新的 panic 点（`shadow-tui` 的 RAII guard）
- [ ] 9 处 `lock_verified` 之外，生产段不再有锁相关的 `pan!`/`expect`
- [ ] 所有锁获取仍不跨 `await`（`std::sync` 的 guard 不是 Send）

## 六、收益

| 项 | 现在 | 优化后 |
| --- | --- | --- |
| 中毒策略 | 3 种，散在 26 个文件 | 2 种，单源，可枚举 |
| 「选择崩溃」的位置 | 13 处 `.expect` 散落 | 9 处具名 `lock_verified` |
| `shadow-lsp` 的 3 份 helper | 3 | 0（用共享的） |
| 新增代码的默认答案 | 需要猜 | `lock()` 就是答案 |
| 可审计性 | `rg poison` 混着注释与字符串 | `rg lock_verified` 精确列出 |

## 七、施工顺序

1. 在 `shadow-protocol` 加 `lock.rs`（`lock`/`read`/`write`/`lock_verified`），
   加文档与单元测试（含中毒后能取到数据的断言）。
2. 删 `shadow-lsp` 三份本地 helper，改用共享的（最小改动，验证模式可行）。
3. 按 crate 推进：`shadow-core` → `shadow-cli` → `shadow-provider` →
   `shadow-diag` → 其余。每个 crate 内先做 `into_inner`（机械），
   再做 `silent_none`（需人工判断），最后做 `expect`（9 处改 `lock_verified`）。
4. 加结构守卫：`crates/shadow-protocol/src/lock.rs` 的测试里扫描全仓生产段，
   断言 `into_inner()` / `expect("... poison")` 只出现在 `lock.rs` 本身。

## 八、风险

**风险 1：`silent_none` 的 25 处误改会改变行为。**
对治：第 3 步里这一类单独提交，每处附注释说明为何选恢复；
跑全量 `cargo test --workspace`。

**风险 2：`lock_verified` 的 panic 消息可能被测试断言。**
对治：消息里不含索引/字段名，只含 `what` 参数，避免与具体断言耦合。

**风险 3：结构守卫扫描全仓会命中 `lock.rs` 自己。**
这是已知陷阱（守卫扫自己文件的断言永远绿）。对治：守卫的断言文字不写
`into_inner()` 字面量，而是用 `concat!` 分段拼装 needle，且断言目标是
「除 `lock.rs` 外的文件」的集合。
