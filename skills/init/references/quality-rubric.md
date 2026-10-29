# The quality rubric

Six criteria, 100 points. The score exists to rank what to fix first — not to
be reported as a measurement. Every score below the top band must name the
missing thing and where you looked, or it means nothing to the operator.

Score by opening the file next to the actual repository. A criterion graded
from the file's own text alone will mark a stale command as current, which is
the single most common way this rubric is applied wrongly.

## 1. Commands (20)

Build, test, lint, run — the commands a fresh session would have to guess.

| score | meaning |
|---|---|
| 20 | every essential command, with the context that makes it work (per-module filters, required flags, working directory) |
| 15 | most present; some lack the context that makes them runnable |
| 10 | only the obvious one or two |
| 5 | fragments, no coherent workflow |
| 0 | none |

Verify each command actually runs. A documented command that fails is worse
than an undocumented one: it costs a session convincing itself the repo is
broken.

## 2. Architecture (20)

Does the file let a newcomer place new code correctly?

| score | meaning |
|---|---|
| 20 | the layer boundaries and their direction of dependency are stated, plus which module owns a shared concept |
| 15 | good structure overview, missing order or ownership facts |
| 10 | a directory listing, no relationships |
| 5 | vague |
| 0 | nothing |

The test: after reading, would a model put a new type or module in the right
place? If the repository has a single-source rule ("the wire vocabulary lives
in the shared package"), that rule is worth more than a tree diagram.

## 3. Non-obvious patterns (15)

The knowledge that came from being burned.

| score | meaning |
|---|---|
| 15 | gotchas, required orderings, tricky invariants and *why* those hold are all present |
| 10 | some captured |
| 5 | one or two |
| 0 | none |

Look for the shape that costs the most and is documented the least: tests
that must not run in parallel, a cache that must stay warm, a snapshot that
must be regenerated instead of hand-edited, a flag inherited by child
processes that fakes a failure.

## 4. Conciseness (15)

| score | meaning |
|---|---|
| 15 | every line earns its place; no restatement of the code |
| 10 | mostly tight, some padding |
| 5 | verbose, or repeats what the manifest already says |
| 0 | filler |

The relevant measure is the file's share of the cached prefix, because that is
what it costs every turn. A 400-line file whose last 200 lines nobody reads is
a diagnosis, not padding to trim in place: the tail usually belongs in a
referenced document.

## 5. Currency (15)

| score | meaning |
|---|---|
| 15 | every command runs, every referenced path exists, the described stack matches today |
| 10 | minor staleness |
| 5 | several dead references |
| 0 | describes a repository that no longer exists |

Check mechanically before scoring: run the commands, and resolve every path
the file names. Do not infer currency from the file's tone.

## 6. Actionability (15)

| score | meaning |
|---|---|
| 15 | every instruction can be executed as written; paths are real |
| 10 | mostly |
| 5 | several vague directives |
| 0 | theoretical |

"We use a modular architecture" scores zero here. "A new handler is registered
in `src/http/registry.py` — the table order is pinned by a golden test, so
append rather than insert" scores full marks.

## Grades

| total | grade |
|---|---|
| 90-100 | A — current, actionable, dense |
| 70-89 | B — good coverage, minor gaps |
| 50-69 | C — usable, missing key sections |
| 30-49 | D — sparse or stale |
| 0-29 | F — missing or badly outdated |

## Weighting by target

The criteria are not equally weighted for every file. Adjust the emphasis,
not the maximum: a **root** file is judged mostly on commands, architecture
and gotchas, because it is in every session. A **submodule** file is judged
mostly on what is true only there — its own test command, its own invariants,
its own traps — and is penalised for repeating what the root already says,
since the root file is already in the prompt when the submodule file arrives.

That last point is the one to apply literally: a submodule file that restates
the root's build command has negative value, and should score zero on
conciseness.

## Red flags

Search for these before writing anything:

- a command that fails when run;
- a path that no longer exists;
- a version number stated as fact with no source (they drift silently);
- generic advice with no project content;
- a `TODO` that has outlived its session;
- the same guidance in both a root and a submodule file;
- a table of contents for a file under 100 lines;
- instructions describing a tool the repo no longer uses.

None of these is automatically an edit — a stale line the operator relies on
may be worth fixing rather than deleting. Report it, and let the diff show the
choice.
