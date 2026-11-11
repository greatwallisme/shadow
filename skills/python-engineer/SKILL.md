---
name: python-engineer
description: Expert Python backend development: REST APIs, async services, ORMs, databases, caching, queues, testing, type checking, performance optimization, and debugging. ALWAYS use when: building Robyn/FastAPI/Flask APIs, working with SQLAlchemy/Tortoise-ORM, using Redis/caching, implementing Celery queues, writing pytest tests, using pydantic validation, working with asyncio, using polars for data processing, optimizing performance, or debugging production issues. Do NOT use for: data science (use python-data-scientist), ML (use python-ml-engineer),or frontend tasks.
user_invocable: true
disable_model_invocation: false
---

## NEVER List (With Reasons)

| NEVER | Reason | Alternative |
|-------|--------|-------------|
| `requests` in new code | Blocking I/O, no async support, maintenance mode | `httpx` |
| `os.path` + string concatenation | Returns strings, no type safety, awkward chaining | `pathlib.Path` |
| `path + "/" + file` for path joining | Not cross-platform, breaks on Windows | `pathlib.Path / "file"` |
| `dataclasses` for validation | No runtime validation, coercion, or schemas | `pydantic.BaseModel` |
| `except:` without exception type | Swallows KeyboardInterrupt, SystemExit | Catch specific exception |
| `except Exception` without re-raising in library | Hides bugs, makes debugging impossible | Re-raise with context or log |
| `except Exception` without logging in application | Silently fails, no audit trail | Log before handling |
| `type: ignore` without comment | Disables safety without record | Comment with reason and ticket |
| `open()` without `Path` | Less discoverable, harder to mock in tests | `Path.open()` or `Path.read_text()` |
| `subprocess.run()` for scripts | Hard to make cross-platform, no error wrapping | `shutil.which()` + proper invocation |
| `global` for dependency injection | Makes testing impossible, implicit state | Pass as parameters or use dependency injection |
| `nonlocal` except nested scope helpers | Makes data flow nearly impossible to trace | Refactor to class or return tuple |
| Mutable default arguments (`def f(x=[])`) | State sharing between calls | `None` default + create in function |
| Synchronous database drivers in async functions | Blocks event loop, defeats async purpose | Use async driver (`asyncpg`, `motor`) |
| `time.sleep()` in async function | Blocks entire event loop | `await asyncio.sleep()` |
| `threading.Lock` in async code | Not awaitable, can block event loop | `asyncio.Lock` |
| `pytest.mark.parametrize` for >3 datasets | Hard to read, better data structure exists | Use `@pytest.mark.parametrize` with indirect or `pytest_generate_tests` |
| `assert` for data validation | Removed with `-O`, no runtime checking | `raise ValueError` or `pydantic` |
| Bare `raise` without context | Loses original traceback | `raise ... from e` |

## Type System

Always use `mypy --strict` for new projects. For legacy codebases, use `mypy --warn-unused-ignores` during migration.

| Symptom | Fix |
|---------|-----|
| `has no attribute "X"` | Add `X: TypeAlias` or define Protocol |
| `incompatible return value` | Use `@overload` for complex signatures |
| `Cannot assign mutable` | Use `Immutable` from typing_extensions or dataclass(frozen=True) |

## Decision Trees

### Concurrency: asyncio vs Threading vs Multiprocessing

```
                    ┌─────────────────┐
                    │  I/O-bound?     │
                    └────────┬────────┘
                             │ Yes
                    ┌────────▼────────┐
                    │ Library has     │──── Yes ──► asyncio (trio/anyio if needed)
                    │ async support?  │
                    └────────┬────────┘
                             │ No
                    ┌────────▼────────┐
                    │ Need shared     │──── Yes ──► threading (with locks)
                    │ mutable state?  │
                    └────────┬────────┘
                             │ No
                    ┌────────▼────────┐
                    │ CPU-bound task? │──── Yes ──► multiprocessing
                    └─────────────────┘
```

**Trade-offs:**
- `asyncio`: Fastest for I/O, but requires async-aware ecosystem. Cannot mix blocking calls.
- `threading`: GIL limits CPU parallelism. Good for I/O with blocking-only libraries.
- `multiprocessing`: True CPU parallelism. Higher overhead due to pickling.

**Edge case**: When wrapping a blocking library in async context, run blocking calls in `asyncio.to_thread()` to avoid blocking the event loop.

### Data Frame: polars vs pandas

```
                    ┌─────────────────┐
                    │ Need pandas-only│──── Yes ──► pandas (with justification)
                    │ feature?        │
                    └────────┬────────┘
                             │ No
                    ┌────────▼────────┐
                    │ Memory          │──── Yes ──► polars lazy + streaming
                    │ constrained?    │
                    └────────┬────────┘
                             │ No
                    ┌────────▼────────┐
                    │ Need complex    │──── Yes ──► pandas (ecosystem maturity)
                    │ ecosystem libs? │
                    └────────┬────────┘
                             │ No
                    ┌────────▼────────┐
                    │ Default choice  │────────────► polars
                    └─────────────────┘
```

**When NOT to use polars:**
- Memory extremely constrained (<100MB)---pandas with dtype optimization can be smaller
- Required library only supports pandas (scientific/statistical packages)
- Team has zero polars expertise and deadline is tight

### Exception Handling: Library vs Application

```
┌─────────────────────────────────────────────────────────────────┐
│                      Library Code                               │
│  - DO NOT catch exceptions                                      │
│  - Document raised exceptions in docstring                      │
│  - Wrap external API errors into domain exceptions             │
│                                                                 │
│  class ExternalAPIError(Exception): pass                       │
│  try:                                                           │
│      external_client.call()                                     │
│  except httpx.TimeoutError as e:                                │
│      raise ExternalAPIError("timeout") from e                  │
└─────────────────────────────────────────────────────────────────┘

┌─────────────────────────────────────────────────────────────────┐
│                    Application Code                             │
│  - Catch at boundaries (CLI entry point, HTTP handler)          │
│  - Log with context before re-raising or handling               │
│  - NEVER suppress exceptions without logging                    │
│                                                                 │
│  try:                                                            │
│      run_business_logic()                                       │
│  except BusinessError as e:                                     │
│      logger.error("business failed", extra={"context": ...})    │
│      return error_response(e)                                   │
│  except Exception as e:                                         │
│      logger.critical("unexpected", exc_info=True)               │
│      raise  # or exit(1) for CLI                                │
└─────────────────────────────────────────────────────────────────┘
```

**When to break "fail fast":**
- Retry with exponential backoff for transient failures (network, database)
- Circuit breaker pattern for downstream services
- Batch processing: collect failures, report summary, continue

### API Framework Selection

Before choosing API framework, ask yourself:
- **Is this a brand new project or existing code?** New projects should prefer Robyn; existing projects continue with current framework
- **Team expertise?** FastAPI has async learning curve; Django requires ORM knowledge
- **Deployment constraints?** Docker/Kubernetes? Serverless? Shared hosting?
- **Performance SLAs?** Sub-millisecond responses? High throughput?

```
                  ┌─────────────────┐
                  │ Brand new       │──── Yes ──► Robyn (default for new projects)
                  │ project?        │
                  └────────┬────────┘
                           │ No (existing)
                  ┌────────▼────────┐
                  │ Keep existing   │──── Change ──► Evaluate migration cost/benefit
                  │ framework       │
                  └────────┬────────┘
                           │ No (keep)
                  ┌────────▼────────┐
                  │ Explicitly      │──── Yes ──► Use requested framework
                  │ requested?      │
                  └────────┬────────┘
                           │ No
                  ┌────────▼────────┐
                  │ Need async?     │──── Yes ──► FastAPI
                  └────────┬────────┘
                           │ No
                  ┌────────▼────────┐
                  │ Need batteries  │──── Yes ──► Django (admin, ORM included)
                  │ included?       │
                  └────────┬────────┘
                           │ No
                  ┌────────▼────────┐
                  │ Microservice/   │──── Yes ──► Flask (minimal overhead)
                  │ simple endpoint?│
                  └─────────────────┘
```

**Trade-offs:**
- **Robyn**: Rust-powered performance (fastest Python web framework), async by default, FastAPI-like API, multi-process scaling, newer ecosystem
- **FastAPI**: Async by default, automatic validation, mature ecosystem, extensive middleware/plugins, steeper learning curve
- **Django**: Batteries included, vendor lock-in opinionated ORM/templates, heavy for microservices
- **Flask**: Minimal overhead, lacks built-in validation, requires more setup

### ORM Selection

| Use Case | Framework | Async Support | Load Reference |
|----------|-----------|---------------|----------------|
| New async project | Tortoise-ORM | Native | Do NOT load `references/sqlalchemy.md` |
| Existing SQLAlchemy | SQLAlchemy 2.0 | Supported | **MANDATORY**: load `references/sqlalchemy.md` |
| Simple CRUD | SQLModel | Via Pydantic | Do NOT load `references/sqlalchemy.md` |
| Data-heavy | raw SQL + `asyncpg` | Native | Do NOT load `references/sqlalchemy.md` |

## uv Project Management

Before structuring a Python project, ask yourself:
- **Is this a single-use script or reusable package?** Scripts don't need `src/` layout
- **Will others install this as a library?** Use `src/` layout to prevent import confusion
- **Does the script need specific dependencies?** Use inline `# dependencies` for reproducibility
- **Is this throwaway automation?** Single-file script with inline deps is fastest

### Script Shebang

Use `#!/usr/bin/env -S uv run --script`.

### Dependency Resolution

| Symptom | Cause | Fix |
|---------|-------|-----|
| Script fails "module not found" | Forgot `# dependencies` | Add missing package |
| Conflicting versions | Script and project deps conflict | Run with `--isolated` |
| Slow cold start | uv resolving from scratch | Use lock file: `uv lock` |

### Project Structure

Prefer `src/` layout:

```
project/
├── src/
│   └── mypackage/
│       ├── __init__.py
│       └── module.py
├── tests/
│   └── test_module.py
└── pyproject.toml
```

Rationale: Prevents import confusion, tests run against installed package.

## Testing Patterns

**Fixtures**: Create when used in 3+ tests, complex setup, or teardown needed. Duplicate otherwise.

**Parallel testing**: `pytest -n auto` by default. Skip for: shared filesystem state, fixed ports, debugging flaky tests.

**Flaky test debugging** (ordered by frequency):

| Symptom | Fix |
|---------|-----|
| Fails intermittently when isolated | Run 100x: `pytest -n0 test_foo.py -k test_flaky --count=100` |
| Shared state suspected | Check fixture leakage, add `autouse=True` with `yield` + cleanup |
| Timing-dependent | Seed random: `pytest-randomly`, mock `uuid4`/`time.utcnow` |
| Async race conditions | Add `await` gaps, explicit barriers, or use `freezegun`/`time_machine` |
| External service flakiness | Mock or use `pytest.mark.integration` |

**Common flaky causes in order of frequency**:
1. Fixture state leakage between tests (use `autouse=True` fixture with `yield` + cleanup)
2. Async race conditions (add `await` gaps or explicit barriers)
3. External service availability (mock or use `pytest.mark.integration`)
4. Filesystem state (use `tmp_path` fixture)
5. Time-dependent logic (freeze time with `freezegun` or `time_machine`)

## Performance Debugging

| Symptom | First Check | Fallback (if unavailable) | Then |
|---------|-------------|---------------------------|------|
| Slow function | `scalene` | `cProfile` + `pstats` (built-in) | Look for hot loops |
| High memory | `memory_profiler` | `tracemalloc` (built-in) | Check object retention |
| Slow I/O | Blocking in async context | `aiodebug` or print timestamps | Profile async calls |
| Slow DataFrame | Eager evaluation | Switch to polars lazy | Use `.lazy()` + `.collect()` |

**Profiling workflow (flexible order)**:
1. Start with available tools (prefer `scalene` if installed, else `cProfile`)
2. Identify top 3 hotspots
3. Optimize only those—premature optimization wastes time
4. Re-profile to confirm improvement

**Edge case: polars lazy evaluation fails**
- Symptom: Lazy frame hangs or OOMs on `.collect()`
- Cause: Complex query with multiple joins exceeding plan optimizer
- Fix: Break into eager chunks with `.collect()` at strategic points, or add `limit()` to test subsets
- Fallback: Switch to pandas for that specific operation

**Edge case: scalene shows "hot loop" but optimization unclear**
- Symptom: High CPU in function-level loop, but algorithm looks optimal
- Cause: Python interpreter overhead, not algorithmic complexity
- Fix: Consider numpy vectorization, Cython, or moving critical loop to compiled extension
- Fallback: Profile with `line_profiler` to identify exact hot line

**Edge case: AsyncMock doesn't work in async tests**
- Symptom: `AsyncMock` not awaiting correctly, or test passes but real call happens
- Cause: Forgetting `await` on mock, or mock not patched at import time
- Fix: Use `pytest-asyncio` auto mode, patch before module import, or use `AsyncMock` with `return_value=asyncio.Future()`
- Fallback: Use real async client with test server (e.g., httpx.AsyncClient with ASGI transport)

## Fallback Strategies

| Scenario | Primary | Fallback | When |
|----------|---------|----------|------|
| HTTP client | `httpx` | `aiohttp` | HTTP/2 support needed |
| Data frames | `polars` | `pandas` | Polars lacks feature |
| Type checking | `mypy --strict` | `mypy --warn-unused-ignores` | Legacy migration |
| Logging | `logging` | `loguru` | Simpler config needed |
| Async runtime | `asyncio` | `trio` / `anyio` | Structured concurrency |
| CLI apps | `typer` | `argparse` | Dependency weight concern |
| Validation | `pydantic` | `msgspec` | Pydantic too slow |

## Self-Contained Scripts

Use `#!/usr/bin/env -S uv run --script` with inline `# dependencies` for reproducibility.

**Error handling pattern**: Specific exceptions first (Timeout, HTTPStatus) before generic Exception. Log before raising with context. Preserve KeyboardInterrupt for clean exit. Use distinct exit codes for different failure modes. `exc_info=True` for unexpected errors only.

## When to Load References

**MANDATORY - READ ENTIRE FILE**: When building Robyn APIs (new projects), implementing middleware, handling authentication, WebSockets, SSE, or using Rust extensions, read [`references/robyn.md`](references/robyn.md) completely. **Do NOT load** for Flask/Django projects.

**MANDATORY - READ ENTIRE FILE**: When building FastAPI APIs, implementing middleware, handling authentication, or WebSockets, read [`references/fastapi.md`](references/fastapi.md) completely. **Do NOT load** for Flask/Django projects.

**MANDATORY - READ ENTIRE FILE**: When writing SQLAlchemy 2.0 queries, using async sessions, handling migrations, or preventing N+1 queries, read [`references/sqlalchemy.md`](references/sqlalchemy.md) completely. **Do NOT load** for Tortoise-ORM or raw SQL projects.

**MANDATORY - READ ENTIRE FILE**: When implementing background tasks, scheduled jobs, or durable queues with Celery, read [`references/celery.md`](references/celery.md) completely. **Do NOT load** for simple BackgroundTasks or one-off scripts.

**MANDATORY - READ ENTIRE FILE**: When creating Dockerfiles, configuring gunicorn/uvicorn, setting up systemd services, or implementing monitoring, read [`references/deployment.md`](references/deployment.md) completely. **Do NOT load** for local development only.
