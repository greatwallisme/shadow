# shadow

English | **[简体中文](README.zh.md)**

A lightweight, fast, modular, multi-platform agent harness. TUI / CLI / SDK / Remote
Control share one core and one protocol layer, shipped as **a single static Rust
binary** (a single workspace of 32 crates, built with cargo, no runtime
dependencies).

The goal is not to "build another Claude Code", but to reach a level that peer
alternatives cannot on three things: **cache hit rate is a hard engineering metric**
(measured above 99.5% over the long run), **a single binary with zero databases**, and
**byte-stable cache prefixes enforced by contracts and regression tests**.

---

## 1. Architecture and characteristics

### 1.1 Layers: dependencies flow bottom-up

```
        shadow-cli (binary entry: interactive TUI / run / rpc / serve / daemon / admin subcommands)
              │
   ┌──────────┼───────────┬────────────┬──────────────┐
   │          │           │            │              │
shadow-tui  shadow-server shadow-sdk  shadow-daemon  shadow-webui
   │          │           │            │              │
   └──────────┴───────────┴────────────┴──────────────┘
              │
        shadow-core (main loop / tool orchestration / compaction / subagents / file checkpoints)
              │
   ┌──────────┼─────────┬──────────────┬───────────┬─────────────┐
shadow-provider shadow-lua shadow-hooks shadow-mcp shadow-memory shadow-lsp ...
              │
        shadow-protocol (event vocabulary / wire schema / redaction / cross-crate HTTP single source)
```

- **`shadow-protocol` is the lowest shared source of truth**: event kinds, wire
  version, sensitive-key redaction, cross-crate HTTP, and git probing all live here.
  Upper layers must not build a second copy.
- **core is a library crate and injects no UI**; the TUI only renders and never makes
  decisions; `shadow-server` is only a transport layer.
- **Single-source discipline** spans the whole repo: frontmatter splitting lives in
  `shadow-frontmatter`, prompt-injection sanitizing in `sanitize_for_model_context`,
  system-prompt assembly in `compose_system_prompt` — integration surfaces must not
  bypass them and build their own.
- **`shadow-testkit` only goes into `[dev-dependencies]`**; it does not exist in the
  production dependency graph.

### 1.2 Four run modes, one core


| Mode    | Command                          | Purpose                                    |
| ------- | -------------------------------- | ------------------------------------------ |
| Interactive | `shadow`                     | The default TUI                            |
| One-shot | `shadow run "<prompt>" [--json]` | CI / scripts                             |
| Programmatic | `shadow rpc`                | JSON-RPC 2.0 over stdio, the SDK transport |
| Remote  | `shadow serve`                   | WebSocket + embedded Web UI               |

Plus `shadow daemon` (an intranet instance relayed through a public relay to an
external browser), `shadow vault` (a local encrypted credential store), and the admin
surfaces `shadow mcp` / `shadow stats` / `shadow doctor` / `shadow gc`. All four modes
share the same agent loop and event model — the in-process API of `shadow-sdk` and the
out-of-process protocol of `shadow rpc` are two faces of the same semantics.

### 1.3 Hard metrics


| Metric                          | Acceptance line | Enforced by                                                                                  |
| ------------------------------- | --------------- | -------------------------------------------------------------------------------------------- |
| Cold start                      | < 300 ms        | PRD acceptance line; measured by a manual soak profile, not something a unit test can prove  |
| Steady-state memory             | ≤ 60 MB         | `test_idle_rss_under_60mb` + allocator policy pinned                                         |
| Single-core CPU (streaming steady state) | ≤ 4%   | `test_long_session_streaming_cpu_bounded` + soak gate `test_gate_cpu_fails_over_four_percent` |
| **Steady-state cache hit rate** | **≥ 99%**       | Prefix byte guards + cache-break alerts + record/replay                                      |

> The hit-rate row deserves expansion: **in long-term use, when running long tasks
> with `deepseek-v4.1-flash` and `glm-5.3-flash`, the measured hit rate holds
> stably above 99.5%**. The PRD acceptance line is ≥ 99%; the margin it leaves is for
> structurally unavoidable misses such as "the first request" and "the first request
> after compaction".

### 1.4 Cache-prefix stability is the first law

This is not a slogan; it is the hardest engineering constraint in the repo, and a
change that violates it gets rejected:

- **The system prompt is assembled once** and only rebuilt when the tool set changes;
  the skills listing, memory index, and instruction-file injection order are all
  fixed, and must not vary once they enter the stable prefix.
- **Tool-table bytes are stable**: the fixed insertion order does not change across
  rounds; JSON key order is stable to prevent serialization jitter.
- **Flag values do not enter the prefix**: `FlagState` uses a side table, guarded by
  `test_flag_flip_preserves_request_bytes` — flipping an experimental switch must not
  change the request bytes.
- **One-off internal requests do not pollute the main cache**: compaction summary
  requests carry `skip_cache_write` and reuse the parent session's identical prefix
  (the summary call itself is a cache hit).
- **A cache break triggers an alert**: miss tokens and cost are computed per round,
  and a hit drop of >5% together with an absolute drop of ≥ 2000 tok triggers
  attribution (system prompt change / tool change / model change / latch flip / TTL
  expiry / idle gap).
- **The cache baseline is reset after compaction**: a legitimate drop is not
  misreported as a cache break.
- Micro-compaction (see §4.6) deliberately starts only after **30 minutes of
  idleness**, because the cache is most likely already expired by then, and the cost
  of "breaking the prefix" has already been paid.

The capability differences among the three providers (DeepSeek automatic caching /
OpenAI-compatible / Anthropic explicit breakpoints) are converged in
`shadow-provider`'s **capability model**; upper layers never talk to vendor
differences directly.

### 1.5 Pure files, zero databases

A session = an append-only JSONL event log (`<project>/.shadow/sessions/<id>.jsonl`);
the file is the state, and the session tree and fork/resume are reconstructed from the
event stream. **No SQLite, no embedded database, no vector search of any kind**. Audit
is a second file projected from the same events after redaction; memory is pure
markdown.

### 1.6 Size and resources

A single static binary (musl static distribution, same source for linux/macOS/windows),
with a steady-state RSS gate of ≤ 60 MB. The PRD sets **no hard limit on size**, only
on memory and startup — the concrete size varies with build configuration, so do not
treat it as a metric.

---

## 2. How development works

### 2.1 Contract-first

**Every requirement, every bug fix, and every behavior change must first land in a
scenario in `specs/generated/<crate>.spec.md`, and only then drive the code.** The
criterion is hard:

> If this change cannot find a corresponding scenario in the contract, then it was
> never defined, and you are not allowed to start writing code.

Current state: 32 live contracts (one per crate), 1271 scenarios, and each scenario's
`那么` (then) must be decidable by a **named test** — a scenario pointing at a
nonexistent test or at a test fixture is a "fake witness" and gets caught by the guard.

The seven-step flow (front-loaded, not after the fact):


| Step | What to do                                              | Gate criterion                                       |
| ---- | ------------------------------------------------------- | ---------------------------------------------------- |
| 1    | Append a Rule/scenario in `specs/generated/<crate>.spec.md` | Before any code change; abnormal scenarios ≥ normal scenarios |
| 2    | `agent-spec lint <spec> --min-score 0.7`                | Above 0.7 and exit 0                                 |
| 3    | `agent-spec contract <spec>`                            | Read decisions/boundaries/completion conditions; Forbidden is an absolute rule |
| 4    | `agent-spec lifecycle <spec> --code . --format json`    | 0 fail 0 skipped                                     |
| 5    | `agent-spec guard --spec-dir specs/generated --code .`  | Once for the whole repo, non-recursive               |
| 6    | `agent-spec explain <spec> --format markdown`           | A human reads the contract-level summary, not the diff |
| 7    | `agent-spec stamp` / `archive`                          | Git trailer establishes contract↔commit traceability |

**Step 4 discipline is non-negotiable**: when lifecycle fails, the obligation is to
fix the code, not to change the contract. Relaxing a scenario to make verification
green is sycophancy, not a fix.

Alongside it are the requirement documents (`knowledge/requirements/`, EARS
clauses) and `scripts/spec-gate.sh` (four gates + structure guard + selector-ownership
guard + top-level lock; both `.githooks/pre-commit` and CI run it).

### 2.2 Tooling: `agent-spec` by Zhang Handong

The tool behind this contract system is
**[agent-spec](https://github.com/ZhangHanDong/agent-spec)**, by Zhang Handong
(measured version 1.4.0 in this repo). It turns a "contract" from a markdown document
into an executable gate:

- `lint` scores it (scenario structure, boundary section, decidability);
- `contract` / `explain` render the decisions, boundaries, and completion conditions;
- `lifecycle` actually runs the tests attached to scenarios and produces a fail / skip
  ledger;
- `guard` enforces the whole-repo contract against a change set;
- `stamp` / `archive` bind the contract and the commit into a traceable chain.

This repo's use of it has two **empirically measured** range limits (written here so
the next person does not step on them again):

- `lifecycle` takes only a single spec; passing more than one path errors out. Only
  `lint` supports batching `*.spec.md`.
- Cost ≈ 0.365 s × scenario count, independent of the number of selectors per
  scenario. So the only lever to save time is to **group scenarios by behavior and
  attach all of a scenario's witness tests to it**, not to cut selectors.

### 2.3 How shadow was itself developed

**Early on**, it was developed with Claude Code + `deepseek-v4.1-flash` /
`glm-5.3-flash`.

**After the TUI was implemented, the development workflow switched to shadow
iterating on itself** — the same models (`deepseek-v4.1-flash` / `glm-5.3-flash`),
running inside shadow, modifying shadow's code. This is not a demo: the `.shadow/`
directory of this repo permanently holds the skills, plugins, and planning files used
for this self-hosting.

The premise that makes self-hosting work is exactly §1.4 and §2.1: the hit rate is high
enough that long tasks can afford the tokens; the contract gates are hard enough that a
model modifying itself does not run the repo into the ground.

---

## 3. Bundled skills

`skills/` is the **single source of truth** for skills (13 skill directories plus a
development guide `README.md`). The runtime copy lives in `.shadow/skills/` (in this
repo it is already a whole-directory symlink to `../skills`).

> Note: `skills/README.md` claims "11 in total", which disagrees with the actual
> directory entries (13); that document has not been updated yet.

**This directory is not loaded by shadow** — to enable a skill, copy the whole skill
directory into `<user>/.shadow/skills/<name>/` (user level) or
`<project>/.shadow/skills/<name>/` (project level, **the project must be trusted**;
when untrusted, none are collected and only one diagnostic line is shown).

### 3.1 Acting on shadow itself (5)


| skill            | What it does                                                                                                                  |
| ---------------- | ----------------------------------------------------------------------------------------------------------------------------- |
| `shadow-plugin`  | Write/fix a shadow Lua plugin — register a tool, hook, or slash command, read the injected context document, choose the hook event and its return value, use the `shadow.*` stdlib |
| `cc-plugin-port` | Port a Claude Code plugin to shadow — map each component, and first spell out which CC features have no shadow counterpart   |
| `skill-creator`  | Create/modify a shadow skill, and measure the description's trigger precision/recall with an eval set                          |
| `code-review`    | Multi-agent code review: set scope → find candidates → verify each → produce a typed findings report, optionally with `--fix` |
| `init`           | Create/audit/optimize `AGENTS.md`: six-dimension quality score → report → targeted diff. Includes the semantic differences between shadow and CC instruction files |

### 3.2 Acting on Rust code and general actions (8)


| skill                  | What it does                                                     |
| ---------------------- | ---------------------------------------------------------------- |
| `rust-guidelines`      | Microsoft-style guidelines you must read before writing any `.rs`; zero warnings, zero errors |
| `rust-design-patterns` | GoF patterns and Rust idioms/anti-patterns; trait object vs generics vs enums |
| `rust-concurrency`     | Threads/atomics/async/lock-free data structures/memory ordering/executors/work-stealing |
| `rust-hex-arch`        | Layered implementation and migration of hexagonal architecture (ports & adapters) |
| `rust-mlua`            | The entire mlua embedding API surface (including `vendored`, UserData, async) |
| `python-engineer`      | Python backend: API / async / ORM / queues / testing / performance |
| `commit`               | Collect git status/diff/branch and produce one commit            |
| `grilling`             | Press the plan/decision into a design tree round after round with AskUserQuestion |

Most skills are "a `SKILL.md` + a number of on-demand attachments": attachments do
not enter the context and are only read when the body explicitly names them.
`rust-concurrency` (41 pieces), `rust-hex-arch` (15 pieces), and `rust-guidelines`
(12 numbered guidelines) are essentially handbooks rather than prompts.

Which one to use, how to enable them, and how to verify them (structure check +
trigger eval) are in `skills/README.md`.

---

## 4. Design trade-offs

Each one first states **why this choice**, then **what it costs**. There is no
zero-cost design decision.

### 4.1 Why git is not embedded

**Trade-off**: no embedded library such as `git2`/`gix`; all git operations go through
the `bash` tool. The only git-related code at runtime is two `git` subprocesses (the
footer branch label and the LSP-diagnostics `.gitignore` filter), plus one HEAD stamp
that **does not spawn a subprocess** (it reads the content of `<gitdir>/HEAD` directly
as a stability criterion).

**Rationale**: the agent can already run `git`; an embedded library adds no capability,
only dependencies, size, and three-platform build risk. More importantly, **git
operations only pass through the permission gate and the dangerous-command heuristics
when they go through `bash`**. The `dangerous-caution` plugin intercepts exactly this
surface — commands like `git checkout <path>` (which restores from the index rather
than HEAD) that silently revert changes; an embedded library would instead bypass the
approval surface and turn dangerous operations into unstoppable in-process direct
calls.

**Cost**: no built-in diff review panel or structured commit objects; the output is
unstructured text, and the model has to read the diff itself.

### 4.2 Why there is no team mode yet

**Trade-off**: v1 does not implement multi-agent collaboration/team mode. The current
collaboration model is "one parent-child line, siblings isolated, relayed only through
the parent" — subagents cannot talk to each other directly, the parent only receives
1000-token results; attribution relies on the `origin.subagent_id` field on a single
JSONL line. Direct subagent-to-subagent communication and inter-agent mail are a
**deliberately excluded** design item, not a to-do.

**Rationale**: in the current shape, letting multiple agents chat is not very useful
and is **pure token waste**. Each peer is a full context and issues its own provider
requests, so token cost adds up linearly; the benefit it tries to buy (parallel
exploration) is already covered by 4-way fanout + in-order backfill. Worse, it breaks
the aggregate accounting — the single-writer event log requires "one seq authority,
one timeline", and P2P collaboration creates events with no single seq authority,
breaking both cache prefix and attribution.

**Cost**: it cannot do the orchestration paradigm of "multiple long-lived agents
conversing with each other". Today the planning plugin + the `task` tool combination
substitutes for it; usable but not elegant. Team/enterprise **sharing and
collaboration** needs are not part of this — that part is covered by `shadow serve`
(several people connected to one instance) + audit export + the config policy layer.

### 4.3 Why the subagent concurrency count is limited

**Trade-off**: two independent gates. At the tool layer, `PARALLEL_LIMIT = 8` (the
number of concurrent tool executions within one batch); at the subagent layer,
`Semaphore = 4` (the number of child loops running simultaneously, configurable via
`[agents] subagent_concurrency`). The 5th slot **queues** rather than fails, and
queuing has its own independent timeout and does not consume the run budget.

**Rationale**: each child is a full session and issues its own provider requests, so
unbounded fanout runs straight into 429/TPM and burns through the retry budget. And
since results are backfilled in original order with each child's result capped at 1000
tokens, 20-way fanout does not make the parent's critical path faster — it only stuffs
20k tokens into the parent context at once. Better to queue than to "look parallel
while everything is actually fighting the rate limit". On top of that is the hardware
red line of single-core 4% / 60 MB.

**Cost**: wide read-only research (say, scanning a dozen modules at once) has to queue.
This is a default, not a hard cap; it is configurable.

### 4.4 Why the main agent and subagents share one model

**Trade-off**: the child loop directly reuses the parent's provider handle — the same
model, credentials, capability model (context_window / max_output_tokens / cache mode /
usage field mapping), and retry budget. The `model` key in agent frontmatter was once
declared in the format but never wired up; on 2026-09-22 it was **removed and changed to
a parse-time error** as one of six "zero-consumer" keys. The only per-model surface is
`[compaction] collapse_model` (the summary request uses a cheaper model).

**Rationale**: a provider handle carries both the model and a whole set of
cache/capability parameters; changing the model = changing the whole set of
capabilities and the cache namespace. Sharing the handle makes the child session's
prefix, cache, and accounting naturally consistent, and makes the accounting rule
"subagent results count toward the parent turn's aggregate budget" hold.

**Cost (this is a real current gap)**: mechanical subtasks (grep, reading files,
formatting) waste a strong model. The remedy already exists — `collapse_model` proved
that "per-purpose model selection" is viable; generalizing it to per-spec model
overrides under `[agents]` is the doable next step, at the cost of having to explicitly
declare the capabilities (context_window, cache mode, usage fields) for each new model,
or the cache and budget arithmetic will silently drift.

### 4.5 Why embedded Lua, rather than embedded QuickJS or calling third-party TS/Python directly

**Trade-off**: Lua 5.4 + mlua (`vendored` — the Lua sources are compiled into the
binary, no system Lua dependency, same source for three platforms). The load-root
whitelist is `TABLE|STRING|MATH|COROUTINE|UTF8`; io/os/package do not exist from the
root; a per-instruction deadline hook (per thread, including coroutines),
`set_memory_limit` (default 128 MiB / 30 s), and 15 whitelisted `shadow.*` modules.
The script layout is one module per directory per VM; deleting the directory deletes
the module.

**Rationale**: a single static binary + zero external runtime. Node/TS and Python
either require users to install an interpreter (breaking the single binary, version
drift, especially bad on Windows), or require bundling the interpreter too (size and
build complexity explode). And "running a python/ts script" is already possible —
`bash` and `shadow.process` already cover the subprocess shape.

Lua's **unique** advantage over subprocesses is that it is not just "able to run code":

- it can register tools into the tool table (visible to the model, and the schema
  participates in tool-table byte stability);
- hooks can veto / rewrite tool calls and return structured results, whereas a
  subprocess can only rely on exit codes and stdout;
- zero process-startup overhead per call;
- capabilities are granted via the `shadow.*` whitelist rather than the whole OS —
  the same philosophy as "dangerous commands must be interceptable".

**Cost**: the Lua ecosystem is smaller than JS/Python, and writing plugins means
learning `shadow.*` rather than casually `import requests`.

### 4.6 Why micro-compaction exists

**Trade-off**: `TIME_BASED_IDLE = 30min` idle micro-compaction — it replaces the body
of `role:"tool"` messages outside the most recent `MICRO_KEEP_TOOL_ROUNDS = 5` complete
tool rounds with a placeholder, **deleting not a single message**, executed purely
locally with zero provider requests.

**Rationale**: in the measured composition, tool_result is by far the largest part (in
one long session, user_prompt 1207 B vs tool_result 833 KB). The trigger point is
chosen as "30 minutes of idleness" because the PRD holds that the cache is most likely
already expired at that point — the cost of "breaking the prefix" has already been
paid, so clearing old tool bodies into placeholders is free tokens; leaving it alone
during a hot cache is what keeps the >99.5%.

**Why not delete messages**: deleting messages breaks role alternation, leaves orphan
`tool_result` (a direct 400), and also deletes operator instructions wedged in between
— the old shape was broken exactly this way, and it was only changed to placeholder
semantics on 2026-11-13.

**Why keep the most recent 5 rounds**: these are exactly the rounds the model is using;
clearing all would force it to re-run tools. This number is taken from claude-code's
identical window, for the same reason.

**Cost**: the first round after returning from idle necessarily breaks the cache once
(but the cache was already expired); once old tool output is placeholder-ized, the
model has to re-read files if it needs them.

### 4.7 Red lines we explicitly do not cross

The following are **product-level hard constraints**, not "not implemented yet":


| Not done                                 | Reason                                                                 |
| ---------------------------------------- | ---------------------------------------------------------------------- |
| SQLite / any embedded database           | Sessions are append-only JSONL; files are the state; introducing a library imports concurrent-write and migration risk |
| Vector / embedding / semantic retrieval  | Memory is structured markdown + grep. Not even the roadmap considers it |
| Ollama / llama.cpp local models          | Everything goes through cloud API providers; we do not build our own inference engine |
| OpenAI Responses API (`/v1/responses`)   | Only `/chat/completions`. This is the only excluded item with a window left open for reconsideration |

---

## 5. Usage guide index

The full manual is in **[`doc/manual/`](doc/manual/README.md)**. By topic:


| Document                                                 | Contents                                                                                                            |
| -------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------- |
| [doc/manual/tui.md](doc/manual/tui.md)                   | TUI usage and **all keybindings**: scrolling / input editing / prompt history / panels / subagent view / interrupt and exit / commands / approval box / question box |
| [doc/manual/instructions.md](doc/manual/instructions.md) | Instruction files `AGENTS.md` / `CLAUDE.md`: eager prefix chain and lazy tail channel, `paths` restriction, `@import`, trust gate |
| [doc/manual/config.md](doc/manual/config.md)             | How to configure `shadow.toml`: six-layer config, `config --init`, `include.files` splitting, security-key placement, recommended layout for a new project or a group of documents |
| [doc/manual/compaction.md](doc/manual/compaction.md)     | Compaction and context management: idle micro-compaction, phased summaries, `/compact [focus]` / `select`, threshold derivation |
| [doc/manual/tools.md](doc/manual/tools.md)               | Fixed insertion order of all built-in tools, visibility of conditional tools, task list and reminders, tool-result three-face projection |
| [doc/manual/webui.md](doc/manual/webui.md)               | `shadow serve` and the browser Web UI: startup, token, `--detach`, capability surface and known boundaries |
| [doc/manual/relay.md](doc/manual/relay.md)               | Relay (daemon mode): an intranet instance relayed through a public relay to an external browser, Noise XX end-to-end encryption, allowlist, key |
| [doc/manual/sdk-rpc.md](doc/manual/sdk-rpc.md)           | SDK (in-process library) and `shadow rpc` (out-of-process JSON-RPC): protocol, methods, consistency suite |
| [doc/manual/memory.md](doc/manual/memory.md)             | Cross-session memory: `MEMORY.md` index, topic files, automatic extraction, `/dream`, `/remember`, recall mechanism |
| [doc/manual/debug.md](doc/manual/debug.md)               | Debug surface: levels, `/debug` panel, `shadow stats` / `doctor`, incident bundle, stack symbolization, `--debug` |
| [doc/manual/sessions.md](doc/manual/sessions.md)         | Sessions: JSONL layout, resume / fork / `/resume` / `/rewind`, `shadow gc`, audit export |
| [doc/manual/extensions.md](doc/manual/extensions.md)     | Extensions: Lua plugins, skills, agents, hooks, slash commands, MCP, LSP, config hot reload |
| [doc/manual/security.md](doc/manual/security.md)         | Security surface: three-layer permissions, dangerous-command heuristics, approval, sandbox, vault, trust gate, prompt-injection sanitizing |
| [doc/manual/ssh-ide.md](doc/manual/ssh-ide.md)           | SSH remote execution and IDE integration (VSCode extension, `/ide`, selection context) |
| [doc/manual/cli.md](doc/manual/cli.md)                   | CLI reference: all subcommands and global flags, exit codes, environment variables |
| [doc/manual/contributing.md](doc/manual/contributing.md) | **Contributor guide**: toolchain, the seven contract steps, the four gates and three guards of `spec-gate.sh`, `shadow-contract` frozen surfaces, test resource reclamation |

Want to start right now:

```bash
cargo build --release            # or install the static build with target=x86_64-unknown-linux-musl
cd your-project && shadow        # interactive TUI, press ? for keybindings
shadow config --init             # generate an annotated shadow.toml
```

---

## 6. Future plans

### 6.1 worktree

Make "one git worktree per task" a built-in capability: the agent modifies code in a
separate worktree, keeps the main working tree clean, and does not clash when multiple
tasks run in parallel; after completion a human decides whether to merge back. The
needed event surface (`worktree_create` / `worktree_remove`) is already reserved as a
roadmap item in the hooks event table.

### 6.2 workflow (declarative multi-step orchestration)

Write a chain of agent steps as declarative configuration and then run it
automatically — stages, dependencies, each step's agent/tool surface, and failure and
human-intervention points are all expressed in configuration, rather than the model
improvising `task` calls in a chain. The goal is to separate "a repeatable multi-step
flow" from "a one-off exploration": the latter continues to use conversation, while the
former should be reviewable, versionable, and replayable.

Beyond these two, the PRD roadmap items not yet implemented (a mobile app beyond the
IDE, SSO/RBAC, a plugin marketplace, L10n, macOS/Windows sandbox hardening, etc.) are
itemized in `doc/prd-non-v1-inventory.md`.

---

## 7. Reference projects

shadow's design is a set of trade-offs made after reading several peer implementations
thoroughly, **not copying**. Main sources:


| Project                                                  | What was borrowed                                                                                                            | What was explicitly not borrowed                                              |
| -------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------- |
| pi                                                       | Prefix discipline (system prompt frozen, tool table stable, at most one message-level marker per request), three-breakpoint mode, session-tree JSONL, minimal core with capabilities externalized | jiti hot-loading TS extensions (changed to Lua), the Bun runtime |
| Claude Code                                              | Cache chunking and latch, fork-shared-prefix compaction, cache-break detection, skills/agents format, auto-memory and dream, hooks event table | Closed-source extension mechanism; `skill_listing` incremental injection (changed to a static `<available_skills>` snapshot layer) |
| [codex](https://github.com/openai/codex)                 | Heavy crate modularization, layered execution policy (execpolicy + dangerous-command heuristics), compaction as a first-class turn, four-layer tool orchestration, subagent-result 1000-token cap | Responses API transport layer, SQLite state store (changed to pure files) |
| [agent-spec](https://github.com/ZhangHanDong/agent-spec) | The entire tool foundation of the contract-driven development flow (lint / lifecycle / guard / stamp)                        | ——                                                                            |

Third-party analytical reading (which also influenced design decisions):

- Zhang Handong's "The Art of Designing pi: Building a Production-Grade Coding
  Agent" — minimal core / capabilities externalized, composition rather than built-in;
- Zhang Handong's "Harness Engineering: From Claude Code to AI Coding" — prompt
  injection, micro-compaction, the CLAUDE.md instruction file, Feature Flags, Effort.

Item-by-item comparison evidence is in `doc/reference/` (compaction mechanism, memory
mechanism, prompt mechanism, checkpoint, LSP, etc., each with a three-way comparison
table, all cited with file:line).

---

## 8. Repository tour


| Path                      | Contents                                                              |
| ------------------------- | --------------------------------------------------------------------- |
| `crates/`                 | 32 crates, each with a `CLAUDE.md` (read it before touching it)       |
| `specs/generated/`        | 32 live contracts, one per crate, 1271 scenarios                      |
| `knowledge/requirements/` | EARS requirement documents                                            |
| `skills/`                 | The single source of truth for skills (13 skills)                     |
| `doc/`                    | `prd.md` (requirements) → `hld.md` (architecture decisions) → `dev-plan.md` (authoritative progress source) |
| `doc/manual/`             | Usage manual (see §5)                                                 |
| `doc/reference/`          | Item-by-item comparison evidence against peer projects                |
| `docs/protocol/`          | Out-of-process protocol specification (language-agnostic)             |
| `scripts/spec-gate.sh`    | Four gates + three structure guards                                   |

Common commands:

```bash
cargo build --workspace          # requires a usable target directory first
cargo test --workspace           # local: EVERY test, browser suites included (needs chromium)
cargo clippy --workspace --all-targets    # zero warnings is a hard standard
cargo fmt --check
agent-spec lint --min-score 0.7 specs/generated/*.spec.md
bash scripts/spec-gate.sh --staged        # four gates + three structure guards (seconds, no cargo)
bash scripts/spec-gate.sh --full          # plus audit
```

> `spec-gate.sh` only does the **static net** (seconds, no cargo). Full verification
> goes through `agent-spec lifecycle` and `cargo test --workspace`, not this script.
>
> **CI split.** Two groups do not run on every push, for the same reason: on a
> default runner they are a guaranteed red rather than a signal.
>
> 1. The four browser binaries (`shadow-server::webui_e2e`, `shadow-cli::webui_smoke`,
>    `shadow-cli::webui_real_model_smoke`, `shadow-webui::markdown_e2e`) — they need a
>    real Chromium, and the screenshot baseline depends on the host font stack.
> 2. `shadow-cli::pty_e2e` (68 tests) — each spawns the real `shadow` binary inside a
>    pty made by util-linux `script`; on a runner that pty yields no terminal, so the
>    child prints `interactive mode requires a terminal` and exits.
>
> `.config/nextest.toml` encodes both in the `ci` profile; the `browser` profile runs
> the four browser binaries and a scheduled workflow runs it nightly. **Locally,
> plain `cargo test --workspace` still runs all of them.**

---

## License

Apache-2.0 (a single license, no dual licensing)
