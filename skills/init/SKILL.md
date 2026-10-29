---
name: init
description: Create, audit or improve a project's AGENTS.md instruction files — score one against a quality rubric, propose targeted diffs, apply them. Root by default; submodules by path, discovery or --all.
when_to_use: Use when the operator asks to set up, initialize, audit, review, update, clean up or optimize AGENTS.md (or CLAUDE.md) instruction files, asks why the agent ignores a project convention, or wants module-level instructions for one submodule or every submodule. Also use before blaming the model for not following a repo rule that may simply be unloaded or untrusted.
version: 1
user_invocable: true
disable_model_invocation: false
---

# init

An instruction file has two ways to fail, and they look identical from the
outside: the model does not follow the project's convention.

- **It was never loaded.** Wrong filename, wrong directory, a shadowed
  sibling, an untrusted project, a submodule file that only loads lazily.
  No amount of good writing fixes this.
- **It loaded and was wrong.** Stale commands, generic advice, so long it
  competes with itself for attention.

So this skill diagnoses before it writes. Establishing that a file is
*reached* comes first, because rewriting a file nothing reads is the most
expensive way to change nothing.

## Invocation

```
/init [targets] [flags]
```

Everything after the `<skill>` block is the operator's argument text. Parse
it once; if a token is unclear, say so and proceed with the rest rather than
silently dropping the operator's intent.

| form | target |
|---|---|
| `/init` | the repository root file |
| `/init packages/api` | that submodule (one or more paths) |
| `/init --modules` | discover submodules, then let the operator pick |
| `/init --all` | every discovered submodule, no prompt |
| `/init --check` | score and report only — **write nothing** |

`--check` combines with any target. Paths and flags may mix
(`/init packages/api --check`). A path that does not exist is an error to
report, never something to create.

A **submodule** here means any directory below the repository root that owns
its own code and deserves its own instructions — a workspace member, a package,
a service, a module, a plugin. It is defined by the project's own manifest or
by the operator naming it, never by a directory-name convention: do not assume
`packages/`, `services/`, `modules/`, `src/`, or anything else. See Phase 2
for how to discover them.

## The shadow semantics you must not get wrong

A Claude Code port of this skill would be wrong in five places. These are
read from the implementation, and each one changes what you are allowed to
write.

**1. `AGENTS.md` and `CLAUDE.md` are alternatives, not a pair.** In one
directory shadow takes `AGENTS.md` and *ignores* `CLAUDE.md` entirely —
their content is not merged, the sibling is simply not collected. This means
creating `AGENTS.md` where only `CLAUDE.md` exists **silently retires the
existing file**. Before writing, always check for a sibling; if one exists
with real content, surface it as a decision (merge it in, or leave the
sibling in charge) instead of shadowing it.

A `.shadow/AGENTS.md` in the same directory is collected *in addition* to
either sibling — that is the one way to have two files in one directory.

**2. Only the root chain is eager; submodule files load lazily.** Discovery
walks from the working directory up to the git root, all of it entering the
system prompt at session start. Files *below* the working directory — any
submodule's own `AGENTS.md` — are not in that chain. They reach the model only
through the lazy channel: the model reads a file inside that directory, and
at the start of the NEXT turn the file is appended at the conversation tail
as a reminder. Consequences you must not paper over:

- it is injected **once per session** (no re-injection, and a compaction
  round clears the dedup set so one re-injection may follow);
- it is injected **verbatim** — frontmatter is not parsed and `@import` is
  not expanded, so `topic:`, `paths:` and `@import` are all **inert in a
  submodule file**;
- a directory the *model* wrote this session never injects (its file stays
  silent for the rest of the session); an operator's own edit is unaffected;
- it never loads at all if the model has no reason to read inside that
  directory.

Say this out loud when you write a submodule file: the operator needs to
know it is not session-start material.

**3. No trust, no files.** An untrusted project reads zero instruction
files — eager and lazy both. `SHADOW_TRUST_PROJECT=1` is the escape hatch.
If the operator reports "it ignores AGENTS.md", check this before editing a
single line.

**4. There is no personal-layer file.** Claude Code's `CLAUDE.local.md` has
no shadow equivalent. The private layer is the *global* directory,
`~/.shadow/AGENTS.md`, which applies to every project. Never invent an
`AGENTS.local.md` — nothing reads it.

**5. `/reload` does not re-read the main chain.** The reload face recomposes
the additional-directory layer (from `--add-dir`) and the skills/agents
listings; the cwd-to-root chain is frozen at session assembly. An edit to the
root file therefore takes effect in a **new session**, not the current one.
Do not tell the operator to run `/reload` for this.

Two more load-path facts worth stating when they apply:

- without a git root the walk runs to the **filesystem root**, so parent
  directories outside the project can contribute;
- instruction text is part of the cached prompt prefix, so every edit costs
  one cache miss — and reordering an otherwise identical file costs one too.

### Location map

| what | where | when it loads |
|---|---|---|
| Project root | `<repo>/AGENTS.md` | session start (eager) |
| Nested package | `<repo>/<submodule>/AGENTS.md` | lazily, after a read inside it |
| Hidden per-directory | `<dir>/.shadow/AGENTS.md` | alongside its sibling |
| Global (all projects) | `~/.shadow/AGENTS.md` | session start (eager) |
| Not a thing | `AGENTS.local.md`, `.agents.md` | never |

## Phase 0: probe the current state

Read-only, and cheap. Do this before asking anything.

```bash
# every instruction file that could exist, root and module level
fd -H -t f -g 'AGENTS.md' -g 'CLAUDE.md' -g '.claude.md' -d 4 .
# the repository boundary the eager walk stops at
git rev-parse --show-toplevel
```

Record: which files exist, which directories have **both** names (a shadowing
hazard), whether any `.shadow/AGENTS.md` files exist, and whether the repo has
a git root. Note the file sizes — a root file over about 200 lines is usually
carrying detail that belongs in a reference.

Write nothing in this phase.

## Phase 1: decide what to set up

Skip the question when the operator's invocation already answers it
(`/init <path>` names its target; `--check` names its mode).

With no target given, use AskUserQuestion:

> I found **N** instruction files. What should I work on?

- **Root `AGENTS.md`** — the file every session loads. Most leverage.
- **Named submodules** — one or more directories the operator names.
- **Everything** — root first, then each submodule.

If a target directory already has an `AGENTS.md`, add a second, more
important question:

> `<path>` already has an `AGENTS.md`. What would you like to do?

- **Audit and improve it** — this file is the baseline; propose targeted
  edits, never a rewrite from scratch.
- **Leave it alone** — skip that target.
- **Start fresh** — replace it (say explicitly that the existing content
  will be discarded).

If a target has **only `CLAUDE.md`**, this is the shadowing hazard, not a
normal audit. Ask:

- **Migrate it into a new `AGENTS.md`** — content preserved, and the new file
  becomes the one shadow reads.
- **Keep `CLAUDE.md` only** — do not create a sibling; `CLAUDE.md` is already
  being read, and a sibling would retire it.
- **Leave it** — the operator has a reason.

Never answer this one for the operator: creating the sibling retires existing
content, and it is the only place in this skill where a wrong default is data
loss.

## Phase 2: explore

Delegate to a `task` subagent for anything beyond a trivial repo — one
delegation per target is wasteful, so ask for one survey that covers the root
and the candidate submodules at once.

The subagent must read, and report facts with paths:

- manifests — whichever ones this stack uses (`package.json`, `pyproject.toml`,
  `go.mod`, `pom.xml`, `build.gradle`, `*.csproj`, `Gemfile`,
  `composer.json`, `Cargo.toml`, `CMakeLists.txt`, …) plus whatever declares
  the multi-module layout in that stack — this is also the **submodule
  discovery** source (`--modules` / `--all`);
- README, Makefile / justfile / task runner, CI config;
- formatter and lint configs, and the actual command that runs each;
- every existing instruction file, plus foreign agent config
  (`.cursorrules`, `.github/copilot-instructions.md`, `.clinerules`,
  `.devin/rules/`, `.windsurf/rules/`) — content worth carrying over;
- module layout facts a newcomer cannot guess: which module owns the shared
  vocabulary, which layer may not depend on which, where the golden or frozen
  snapshots live;
- commands that are **not** this stack's default — a per-module test filter, a
  bespoke `make verify`, a required env var, a suite that must run serially;
- anything the code alone cannot answer — these become Phase 3 questions.

Ask it to distinguish **verified** from **assumed**: a command it did not run
is a hypothesis, and a wrong command in `AGENTS.md` is worse than none.

### Discovering submodules

Derive the candidate list from what the project already declares, in this
order — and stop at the first that yields results:

1. **The workspace manifest.** npm/pnpm/yarn `workspaces`, Python
   `[tool.uv.workspace]` / `[tool.poetry] packages` or a `setup.py`
   `packages=`, Go `go.work`, Rust `[workspace] members`, Maven `<modules>`,
   Gradle `include(...)`, .NET solution files. This is the authoritative
   answer when it exists.
2. **The build system's own directory listing.** `make help`, an `ls` of the
   directory a CI matrix enumerates, a `docker-compose.yml` service list.
3. **Directory shape, as a fallback only.** Directories holding their own
   manifest or entry point one level below the root. Say it is inferred.

Never present a directory-name guess (`packages/`, `services/`, `modules/*`)
as if the project declared it. If the project has no multi-module structure at
all, say so and offer the root file — inventing submodules is worse than having
none.

On `--modules`, present the discovered list through AskUserQuestion
(multi-select). On `--all`, take the whole list without asking, but state it
in the report.

## Phase 3: fill the gaps

Use AskUserQuestion for what the code cannot answer, and only that. Skip
anything already in the README or obvious from the manifest. Do not mark
options "recommended" — these are facts about how the team works, not best
practices.

Typical questions: a non-obvious command, a gotcha the team knows and the
code does not show, branch/commit/PR conventions, required env setup, a
testing quirk. Three or four questions is plenty; a long interview signals
you explored badly.

For an audit-only run of an existing file, ask one question instead: *has
anything changed about how the team works since this was written?*

## Phase 4: score and report

A score is a **triage order, not a measurement**. Its job is to make the
operator's decision cheap, so every low score must cite what it is missing at
`file:line` — a number with no evidence is noise. Use the rubric in
`references/quality-rubric.md`.

Print the report before touching anything, in this shape:

```
## AGENTS.md report

### Summary
- targets: N        average: XX/100        needing work: N

### ./AGENTS.md — XX/100 (grade B)
| criterion     | score | evidence                                                    |
|---------------|-------|-------------------------------------------------------------|
| commands      | 12/20 | the project's own test command is missing; only the build one |
| ...           |       |                                                            |

Issues:
- <concrete, with the line it appears on>

Recommended additions:
- <what and where>
```

On `--check`, this report **is** the deliverable: print it and stop without
proposing or applying edits.

For a submodule target, grade against the module rubric, and state in the
report that the file loads lazily.

## Phase 5: write, as targeted diffs

Present each change as a diff with one line saying why it helps a future
session. Then ask which to apply — `Apply all` / `Let me pick` / `Skip`.

Writing rules, in priority order:

1. **Minimal.** Every line must pass: *would removing this cause the model to
   make a mistake?* If no, cut it. The file sits in every session's cached
   prefix; length is a recurring tax on every turn.
2. **Specific to this repo.** Real paths, real commands, real gotchas.
   "Write clean code" and "handle errors" are noise that dilutes the lines
   that matter.
3. **Actionable.** Commands copy-paste ready. A command you did not verify is
   labelled as unverified rather than stated as fact.
4. **No file-by-file inventory.** The model can read the tree; a component
   list goes stale and buys nothing.
5. **Stable order.** Instruction text is cached prompt prefix — avoid
   gratuitous reordering in an audit, and change as little as the fix needs.

For a fresh file, prefix it with a title and one sentence naming what it is
for, then the sections the repo actually needs. The shape is in
`references/templates.md`; use the sections that apply, and delete the rest.

Carry over real content from a foreign config (`.cursorrules`, copilot
instructions) — that knowledge is the reason those files existed.

## Phase 6: wrap up

Report: which files were written, and for each, whether it loads eagerly or
lazily. State the things the operator cannot infer from the file itself:

- a fresh start means the session must be **restarted** to see the change
  (not `/reload`);
- an untrusted project reads none of it;
- a submodule file needs the model to read inside that directory first;
- if you retired a `CLAUDE.md` by creating its sibling, say so plainly.

Then stop. Do not append a list of unrelated repository improvements; the
operator asked about instruction files.

## Files

- `references/quality-rubric.md` — the six criteria, what earns each score,
  the red flags to search for
- `references/templates.md` — root / submodule / monorepo shapes
- `references/update-guidelines.md` — what to add, what never to add, worked
  bad-to-good examples
- `evals/trigger-evals.json` — the trigger set for this skill's description

## Verifying this skill

```bash
python3 ${SHADOW_SKILL_DIR}/../skill-creator/scripts/quick_validate.py \
  ${SHADOW_SKILL_DIR} --probe
```

`--probe` is the only check that proves shadow itself accepts the file; the
structural pass alone cannot tell you whether the frontmatter parses.
