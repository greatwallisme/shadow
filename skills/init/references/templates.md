# Shapes

Use the sections a repository actually needs, in the order that puts the most
load-bearing fact first. Delete the rest — an empty heading is worse than no
heading, because it implies the section was considered and left empty.

Two universal rules for all shapes:

- **Frontmatter is root-only, and only for two keys.** In the eager chain a
  `---` block is read for `topic:` (same-topic documents merge to one
  winner) and `paths:` (the document activates only when a matching file
  exists in the project tree). Every other key is silently ignored. Do not
  use frontmatter for anything else, and do not add it to a **submodule**
  file at all — the lazy channel injects the file verbatim, so the block
  would render as literal text in the reminder.
- **No `@import`** in a submodule file — the lazy channel does not expand it,
  so the line would render as literal text and the imported content would
  never arrive. `@import` works in the eager chain only.

## Root, minimal

The common case, and a good default for a small repository.

```markdown
# <Project>

<One sentence: what this is and what it is built with.>

## Commands

| Command | Purpose |
|---|---|
| `<install>` | Install dependencies |
| `<build>` | Build |
| `<test>` | Run the test suite |
| `<lint>` | Lint and format |

## Gotchas

- <a non-obvious thing that costs a session to rediscover>
```

## Root, comprehensive

Add these only when the repository has something to say in them.

```markdown
## Architecture

<How the parts relate, and which direction dependencies may flow.
 A boundary that must not be crossed belongs here — it is the fact
 most likely to be violated.>

## Invariants

<Rules that look like style preferences but are load-bearing, each with
 its reason: a cache that must stay byte-stable, a schema bump that must
 travel with a migration, a single source that nothing may bypass.>

## Testing

<The command that runs one test; any test that needs special handling;
 where golden or snapshot files live and how they are regenerated.>

## Environment

<Required variables and setup steps that the code cannot reveal.>
```

## Submodule

Different job from a root file: the root file is already in the prompt when
this one arrives, so anything it repeats is noise.

```markdown
# <Module name>

<What this module owns, in one or two sentences.>

## Module facts

- <what lives here that lives nowhere else>
- <the invariant this module is responsible for>
- <who depends on it, or what it may not depend on>

## Testing

- `<command that runs only this module's tests>`
```

Two things to write down explicitly in a submodule file, because the model
receives no other signal:

- this file loads **lazily** — the reason to keep it short is that it enters
  at a conversation tail, competing with live work rather than sitting in the
  stable prefix;
- the root file already says the general things, so this one carries only the
  delta.

## Monorepo root

```markdown
# <Monorepo>

<Description.>

## Modules

| Module | Path | Owns |
|---|---|---|
| `<name>` | `<path>` | <one line> |

## Commands

| Command | Scope |
|---|---|
| `<scoped command>` | One module |
| `<whole-repo command>` | Everything |

## Cross-module rules

- <ordering or generation constraint between modules>
- <where a shared definition must live>
```

The `Owns` column is worth more than a directory tree: it answers "where does
this new thing go", which is the question a model gets wrong most often in a
multi-module repository.

## What never goes in any shape

- a file-by-file inventory of the tree;
- anything the manifest already states (the plain `test` script of a project
  that needs nothing beyond it);
- generic engineering advice;
- a link list with no statement of why to read each one;
- a changelog or a record of a one-off fix.

For the reasoning behind each of these, see `update-guidelines.md`.
