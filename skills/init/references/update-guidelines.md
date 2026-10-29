# What to add, what never to add

The single test for a line: **would removing it cause a mistake?** Everything
below is that test applied.

An instruction file is injected as part of the cached prompt prefix and is
paid for on every turn, so a line that does not prevent a mistake is not
neutral — it actively dilutes the lines that do. This is why the guidance
here is stricter about cutting than about adding.

## Add these

### A command that is not the stack's default

```markdown
- `npm test -- --runInBand services/billing` — the suite shares a database, so
  it must run serially; the flag is not in the package script.
```

```markdown
- `go test ./internal/store/... -run TestLedger` — the package path scopes it;
  `go test ./...` at the root takes minutes.
```

Why: the default command exists and looks right. The session that runs it gets
a wrong answer with no error — or a green result from a suite that never
covered the change — and spends several rounds discovering that.

### A gotcha whose cost is high and whose visibility is zero

```markdown
- The test harness reads `DATABASE_URL` from the real environment and a spawned
  worker inherits it. A test that assumes the default connection fails only on
  a machine that has one set.
```

Why: this is knowledge that can only come from having been burned. It is the
highest-value content an instruction file can hold, and the hardest to
reconstruct by reading the code.

### A boundary and its direction

```markdown
- `shared/types` is the single source of the wire contract and imports nothing
  from the services that use it. A type two services both need lives there;
  importing a service from it is the cycle this rule prevents.
```

Why: it answers "where does this go", which is the question a model working
without context gets wrong confidently.

### An invariant that reads like a style preference

```markdown
- The cache-key hash covers the flag NAMES only. Changing what it hashes
  invalidates every caller's cache — an experiment, not a refactor.
```

Why: a rule without its reason gets refactored away by someone acting
reasonably. The reason is what makes it survive.

### A verification command the project actually uses

```markdown
- `./scripts/verify.sh` — runs lint, typecheck and tests in that order; a clean
  build is not the project's definition of done, and CI runs exactly this.
```

Why: it makes the project's own definition of "done" reachable in one line,
instead of letting the session invent one.

## Never add

### What the code already says

Bad:

```markdown
The `UserService` class handles user operations.
```

The name says that. This line teaches nothing and costs every session.

### Generic practice

Bad:

```markdown
Always write tests for new features. Use meaningful variable names.
```

True of every repository, therefore informative about none.

### A one-off repair

Bad:

```markdown
Fixed a bug in abc123 where the login button did not work.
```

It will not recur, and it makes the file read as a changelog — which trains
the reader to skim.

### A long explanation that could be a reference

Bad:

```markdown
Authentication uses JWT. JWT (JSON Web Tokens) is an open standard
(RFC 7519) that defines a compact, self-contained way to transmit
information securely between parties as a JSON object. Our implementation
uses HS256, which...
```

Good:

```markdown
Auth: JWT with HS256, token in `Authorization: Bearer <token>`.
```

Keep the fact; drop the tutorial. If the detail is genuinely needed, put it
in a file and reference it from a line saying when to read it.

### A tree listing

The model can run `ls`. A directory listing in the instruction file is stale
the moment a module is added, and it is the first thing to rot.

### An unverified command

If you did not run it, do not state it as fact. Either run it, or mark it.
A wrong command costs more than a missing one, because it produces confident
wrong work.

## The diff shape

Each change gets: the file, the change as a diff, and one line of reason.
The reason is not decoration — it is the operator's only basis for accepting
or rejecting, and it is what makes a bulk apply safe.

````markdown
### `services/billing/AGENTS.md`

**Why:** the scoped test command is not derivable from the root file, and
running the whole suite to check one service wastes minutes every turn.

```diff
+## Testing
+
+- `npm test --workspace services/billing` — runs only this service's tests.
```
````

## Before applying, check

- [ ] each addition is specific to this repository
- [ ] no generic advice, no restatement of the code
- [ ] every command was run, or is marked unverified
- [ ] every path exists
- [ ] a submodule file adds nothing the root already says
- [ ] no frontmatter, and no `@import`, in a submodule file
- [ ] the existing file's structure is preserved, not reorganised
- [ ] this is the shortest way to say it
