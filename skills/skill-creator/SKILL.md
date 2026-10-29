---
name: skill-creator
description: Create a new shadow skill, revise an existing one, and measure whether its description actually triggers. Use whenever the operator wants to write a skill from scratch, edit or optimize an existing SKILL.md, build a test or eval set for a skill, measure a skill's triggering accuracy, benchmark a skill against a baseline, or repair a skill the model keeps missing or wrongly firing.
when_to_use: Use when the operator mentions skills, SKILL.md, skill descriptions, skill trigger accuracy, or asking whether a skill is worth keeping. Also use when a skill exists but the model does not consult it, or consults it for the wrong requests.
version: 1
user_invocable: true
disable_model_invocation: false
---

# Skill Creator

A skill has two faces and they fail differently. The **body** is what the
model reads after it decides to load the skill; the **description** is the
only thing it sees when deciding. A brilliant body behind a description
nothing matches is inert, and a pushy description in front of a vague body
produces confident noise. This skill builds both, and measures the one that
can be measured.

## The loop

```
draft -> test on real prompts -> measure triggering -> read feedback -> revise
```

Where the operator starts decides where you join:

- **"I want a skill for X"** — narrow the intent, draft it, build a trigger
  eval set, measure, revise.
- **A draft already exists** — go straight to measuring.
- **"The skill doesn't fire"** — this is a description problem. Go to
  [Description optimization](#description-optimization).
- **"I don't want the ceremony, just help me write it"** — do that. The
  measurement exists to catch a bad description, not to be a ritual.

## Before writing anything: how shadow reads a skill

shadow is NOT Claude Code here, and the differences are load-bearing.

**A skill is discovered at `.shadow/skills/<name>/SKILL.md`**, in the project
tree from cwd up to the git root, plus `~/.shadow/skills/`. A project skill
at the same name shadows the global one wholesale, gates included.

**Project skills sit behind a trust gate.** An untrusted project contributes
no skills at all and every skipped one is named in a warning. Set
`SHADOW_TRUST_PROJECT=1` to lift it — this is why any test harness you build
for a skill must set it, or every project skill is silently invisible.

**Frontmatter is `key: value` lines, not YAML.** `shadow-skills` parses the
block line by line. Two consequences that surprise people:

- A block scalar (`description: |` plus indented lines) is a **parse error** —
  the continuation line has no colon — and the whole skill is skipped.
- A comment line inside the frontmatter is the same error.

Both print `shadow: warning: skill skipped: ...` on stderr. Write every value
on one line.

The fields are `name`, `description`, `when_to_use`, `version`,
`allowed-tools`, `paths`, `user-invocable`, `disable-model-invocation`. The
full semantics are in `references/schemas.md`. Unknown keys are **ignored
silently**, so a typo like `descriptoin` does not fail — it just loses the
field, which is why the validator flags it.

**`allowed-tools` gates nothing.** Since contract 234 it is declarative
metadata for the timeline and audit. Do not tell the operator otherwise, and
do not rely on it to restrict a skill.

**Only the description decides triggering.** The listing row is
`- name: description (when to use: ...; version: ...; load: <path>)`, and
`shadow-core` rewrites `<` and `>` to fullwidth forms in that row. Write the
description for a model that sees one line and nothing else.

## Writing the skill

### The description

This is the highest-leverage line in the file. shadow's own guidance to the
model is "use the read tool to load a skill's SKILL.md when the task matches
its description", so the description must describe the INTENT the operator
will express, not the implementation.

Models systematically **under-trigger**: they handle a request directly rather
than consulting a skill. A description phrased as a capability statement
("Converts CSV to markdown") will lose to a slightly more explicit one. Say
both what it does and when to reach for it, and mention the situations the
operator actually describes — "when the operator pastes a spreadsheet export",
not "for tabular transformations".

The opposite failure is a description so broad it fires everywhere. The
negative half of the trigger eval set exists to catch that, and near-miss
queries are the only useful negatives.

Keep it one line, under about 200 characters, and free of angle brackets.

### The body

- **Under 500 lines.** Past that, split detail into `references/` and point
  at it from the body with a line saying when to read it.
- **Imperative.** "Read the file first", not "the model should read".
- **Explain why.** A rule with its reason survives a situation the rule did
  not anticipate; a bare MUST does not. All-caps ALWAYS/NEVER is a smell that
  the reason is missing.
- **Progressive disclosure.** Metadata is always in context, the body loads on
  trigger, bundled files load only when read. Put what is needed to decide
  the next step in the body; put the long tail in `references/` and
  `scripts/`.

### Bundled resources

```
skill-name/
├── SKILL.md          required
├── scripts/          deterministic work the skill should not re-derive
├── references/       detail loaded only when needed
├── assets/           files used in output (templates, fonts)
└── evals/            eval fixtures; excluded when packaging
```

If three separate test runs each wrote their own helper script, that is a
signal the skill should bundle it once.

## Testing the skill

Two independent questions, measured differently:

| Question | Instrument | Command |
|---|---|---|
| Does the description fire for the right requests? | trigger eval set | `scripts/run_eval.py` |
| Does the skill make the task go better? | with/without benchmark | subagent runs + `scripts/aggregate_benchmark.py` |

Start with triggering. It is cheap, it is the failure operators notice first,
and a description that does not fire makes the benchmark meaningless.

### Measuring triggering

Build the eval set with the operator:

```bash
# Render the review page, let the operator edit and export the set
python ${SHADOW_SKILL_DIR}/scripts/review_eval_set.py \
  --skill-path <skill> --eval-set trigger.json --output /tmp/eval_review.html
```

Then measure it:

```bash
python ${SHADOW_SKILL_DIR}/scripts/run_eval.py \
  --eval-set trigger.json \
  --skill-path <skill> \
  --runs-per-query 3
```

What the script actually does, so you can reason about a surprising result:
each query runs in a throwaway project whose `.shadow/skills/` holds only the
skill under test, with its own `HOME`, so the operator's global skills never
appear. The provider config is copied in from `--config-from`, with these
deliberate adjustments:

- the provider retry ceiling is capped at 2 (an unreachable endpoint otherwise
  spends the operator's whole retry ladder — ten attempts at a 60 s timeout
  each — before the eval's own timeout is ever consulted),
- `SHADOW_SESSION_ID` is dropped from the child's environment so a nested
  shadow cannot try to continue the session that spawned it,
- the sandbox's project layer gets an EVAL OVERLAY that switches off the
  faces which cannot change the answer but can easily outlast the clock:
  `[memory]` extraction and dream, `[diagnostics]` sampling, and (because the
  credential travels in the local layer) whatever LSP and `[web.search]`
  settings the operator's own config carries. `[agent] turn_timeout_secs` is
  set to 300 as a cost ceiling.

Nothing about the provider is touched: the credential, model and base URL are
copied verbatim. If a run fails for credentials it fails exactly as it would
for the operator. The script then reads the run's own `skill_activated` event:

```json
{"kind": {"type": "skill_activated", "skill": "pdf-forms", "source": "read"}}
```

That event is emitted once, when the model actually reads the SKILL.md
(contract 234). So a trigger here is a RECORDED FACT, not a guess — which is
the one place this port improves on the upstream design instead of mirroring
it. The upstream version had to watch `claude -p`'s partial stream and search
the half-streamed tool-call JSON for the skill name.

Three behaviours worth knowing:

- **A run is NOT abandoned when the skill activates.** `shadow run` publishes
  nothing mid-turn — the session file is written once at the turn boundary,
  the debug lane is drained after the turn, stdout carries one JSON report at
  the end. An earlier revision polled the session file to stop early; measured
  over 27 queries it fired zero times while claiming otherwise. Each query
  therefore pays for its whole turn, and `--num-workers` is the only lever on
  wall-clock time.
- **A cut-short turn is inconclusive, not a miss — unless it already
  activated.** An activation is a fact and stands even when the turn was
  killed; the absence of one only means something when the turn finished. Both
  shapes count as cut short: the harness killing the process, and the sandbox's
  own `turn_timeout_secs` ending the turn (`turn_completed{failure:"interrupted"}`).
  They surface as `pass: null`, are excluded from `pass_rate`, and are listed
  under `diagnostics`.
- **Negative queries are the expensive ones.** A should-not-trigger query has
  no activation to stop at, so it runs until the model stops — measured at 30
  provider rounds and 52 tool calls on one of them. That is why the outer
  `--timeout` (420 s) must exceed the sandbox ceiling (300 s): when the outer
  clock wins, the query is killed mid-turn and comes back inconclusive rather
  than decided, which looks like a harness problem and is one.

If many queries come back inconclusive, raise `--timeout` before touching the
description, and lower `--num-workers` if the endpoint is slow. Do not read
inconclusive results as a description that failed to fire.

For a dry run of the harness with no provider at all, pass
`--fixture <path>`. The fixture is a JSON array of turns, each an array of
chunks:

```json
[[{"type": "tool_call", "call_id": "c1", "tool_name": "read",
   "arguments": {"path": ".shadow/skills/<name>/SKILL.md"}}],
 [{"type": "text", "text": "done"}]]
```

Keep the path RELATIVE: each run gets a fresh sandbox, so an absolute path
from an earlier sandbox points nowhere.

A fixture run proves the WIRING, never the description: the replay is the same
for every query, so a fixture that reads the skill reports a trigger rate of
1.0 across the whole set and a fixture that does not reports 0.0. Read its
output as "the sandbox, the install path and the activation reader work", and
never as a number to tune a description with.

### Benchmarking with and against a baseline

For "is this skill actually worth having", run the same task prompt twice —
once with the skill installed, once without — then grade and aggregate:

```bash
python ${SHADOW_SKILL_DIR}/scripts/aggregate_benchmark.py <workspace>/iteration-1 \
  --skill-name <name>
```

Layout the aggregator expects:

```
iteration-1/
└── eval-0-descriptive-name/
    ├── eval_metadata.json
    ├── with_skill/run-1/{outputs/,grading.json,timing.json}
    └── without_skill/run-1/{outputs/,grading.json,timing.json}
```

Grading itself is a subagent job: give it `agents/grader.md`, the assertions,
the transcript and the outputs directory, and require the
`text`/`passed`/`evidence` keys. When an assertion can be checked by script,
check it by script.

Token and duration numbers come from the session event stream — the
`subagent_usage` events (`completion_tokens`, `prompt_cache_hit_tokens`,
`prompt_cache_miss_tokens`, `rounds`, `duration_ms`) and
`turn_completed.usage`. They are already on disk under
`~/.shadow/sessions/`, so nothing has to be captured in flight.

In shadow, run the two configurations as a `task` delegation each — that is
what gives you the independent executor a clean benchmark needs, and it is
also how the per-run usage events appear.

### Showing the operator the results

```bash
python ${SHADOW_SKILL_DIR}/eval-viewer/generate_review.py <workspace>/iteration-1 \
  --skill-name <name> \
  --benchmark <workspace>/iteration-1/benchmark.json \
  --static <workspace>/review.html
```

`--static` writes a standalone file — use it when there is no display to open
a browser from (a remote box, a container), and give the operator the path.
Drop `--static` to serve it with auto-saving feedback instead. Add
`--previous-workspace <workspace>/iteration-<N-1>` from the second iteration
on, so the operator sees last round's output and their own comments beside
the new one.

Generate the viewer BEFORE you form your own opinion of the outputs. The
operator's read of the actual artifacts is the input that matters; a
conclusion you reached first quietly steers what you show them.

### Reading the feedback

`feedback.json` holds one entry per run. Empty feedback means it looked fine.
Focus the revision on the runs with specific complaints, and treat a
complaint repeated across runs as a statement about the skill, not the run.

## Improving the skill

### Generalize, do not overfit

You are tuning against a handful of examples. Problems worth fixing are the
ones that recur in the TYPES of request those examples represent. Adding a
clause for each failing query produces a description that scores well and
works nowhere else.

If several attempts fail the same way, change the framing rather than adding
another conditional: a different metaphor, a different opening, a different
account of what the skill is for.

### Keep it lean

Read the transcripts, not just the outputs. If the skill is making the model
spend rounds on unproductive steps, delete the part that sends it there. Every
line in the body competes for attention with the lines that matter.

### Explain the why

Today's models reason from intent. A rule carrying its reason transfers to
situations you did not enumerate; a rule stated as a bare prohibition does
not, and reads as noise when it is not obviously about the task at hand. When
you catch yourself writing MUST in caps, the missing reason is usually the
actual defect.

## Description optimization

The description is the entire triggering mechanism, so it is worth optimizing
directly rather than by hand.

```bash
python ${SHADOW_SKILL_DIR}/scripts/run_loop.py \
  --eval-set trigger.json \
  --skill-path <skill> \
  --report <workspace>/optimization.html
```

The loop splits the set into train and held-out test, scores the current
description, asks shadow for a better one, re-scores, and repeats. It keeps
the best by TEST score — a description selected on train score is one that
memorized the failures.

To iterate by hand instead:

```bash
python ${SHADOW_SKILL_DIR}/scripts/improve_description.py \
  --eval-results <iteration>/trigger.json \
  --skill-path <skill> \
  --output <iteration>/improved.json
```

Then apply `final_description` to the frontmatter (one line, no angle
brackets) and re-measure. Show the operator the before and after with both
scores.

The pass threshold defaults to 0.5 over three runs per query. Three runs is
the minimum that distinguishes "always" from "sometimes"; a query at 1/3 and
one at 3/3 are different findings, and a single run cannot tell them apart.

## Blind comparison

For "is the new version actually better than the old one", give two outputs
to an independent agent without saying which is which. `agents/comparator.md`
holds the rubric and the output shape; `agents/analyzer.md` explains how to
read the verdict afterwards. Optional, and most cases do not need it: the
with/without benchmark plus the operator's own read settles the question far
more cheaply.

## Files

- `scripts/utils.py` — the shadow frontmatter reader, validator, and the
  `probe_shadow` authoritative check
- `scripts/quick_validate.py` — validate a skill (`--probe` asks shadow)
- `scripts/run_eval.py` — trigger measurement from `skill_activated` events
- `scripts/improve_description.py` — one description-revision step
- `scripts/run_loop.py` — the train/test optimization loop
- `scripts/aggregate_benchmark.py` — benchmark.json from graded runs
- `scripts/generate_report.py` — HTML report for an optimization run
- `scripts/review_eval_set.py` — the operator-facing eval-set editor
- `scripts/package_skill.py` — build a `.skill` archive
- `eval-viewer/generate_review.py` — serve or write the results viewer
- `references/schemas.md` — every JSON shape, and the frontmatter rules
- `agents/grader.md`, `agents/comparator.md`, `agents/analyzer.md` — subagent briefs

## Validating what you built

```bash
# Structural checks, then shadow's own verdict (no credentials needed)
python ${SHADOW_SKILL_DIR}/scripts/quick_validate.py <skill> --probe
```

`--probe` matters. It copies the skill into a throwaway project, starts shadow
against it with a scripted provider, and reads shadow's own diagnostics — so
its verdict covers things no Python re-implementation can: glob syntax in
`paths`, boolean literals, the trust gate. It also plants a deliberately
broken canary skill alongside; if the canary's warning never reaches stderr
it reports the probe as inconclusive rather than as a pass, because "no
warning" and "no diagnostics were delivered" look identical from outside.

## The loop, once more

- Work out what the skill is for and how it should achieve it.
- Write SKILL.md — description first, because it decides whether the body
  ever runs.
- Build a trigger eval set with the operator; measure it.
- Fix the description by generalizing from the failures.
- Once it fires reliably, measure whether it helps with a with/without
  benchmark.
- Read the operator's feedback on the real artifacts before deciding what to
  change.
- Repeat until the operator is satisfied, the feedback is empty, or the signal
  stops moving.

Track these as explicit steps; a measurement loop that is remembered rather
than written down loses a round every time.
