# The `shadow.*` stdlib — signatures and measured behaviour

Fifteen modules. Twelve at every tier. `process`, `http` and `vault` exist
**only** in a global-tier sandbox (`~/.shadow/lua/`); at the project tier those
tables are `nil`, so a call fails with
`attempt to index a nil value (field 'process')` at call time, not at load
time.

Signatures below are exact. Behaviour notes marked "measured" come from running
the call on a real binary.

## `shadow.fs`

| Call | Returns | Notes |
|---|---|---|
| `read_file(path)` | the file text | errors when missing or out of bounds — never `nil` |
| `write_file(path, content)` | nothing | truncates and rewrites |
| `list_dir(path)` | sorted array of names | names only, no paths |
| `stat(path)` | table | see below |

`stat` returns:

```lua
{ kind = "file" | "dir" | "symlink" | "other",
  size = <bytes>,
  mtime = <epoch seconds, fractional>,
  mtime_ns = <nanosecond part> }
```

Measured: `stat` on a missing path errors with
`path `nope` not found under any of the 2 sandbox roots` — it never returns
`nil`, so a `pcall` is the existence test.

### Access roots

The sandbox has an ordered root list:

1. **the module directory** — the primary root, also the `require` search root
2. **the session project root**
3. any `[lua] fs_roots` entries the operator configured

Reads try each root in order and take the first existing in-bounds target.
Writes rewrite an existing in-bounds file in place; a **new** path lands in the
primary root (the module directory).

Rejected, measured: absolute paths, `..` components, drive prefixes. Each gives
`path `<p>` escapes the sandbox root`. Symlinks are resolved component by
component and must stay in bounds.

Missing pieces worth knowing before designing:

- **no directory creation** — `write_file("sub/x.txt", ...)` on a
  nonexistent `sub/` fails with `No such file or directory (os error 2)`.
  There is no `mkdir` anywhere in the stdlib, and no way to reach one from a
  project-tier plugin.
- **no append** — read the whole file, append in Lua, write it back.
- a 64 MiB per-read cap.

## `shadow.path`

| Call | Returns |
|---|---|
| `join(a, b, ...)` | platform-correct joined path |
| `basename(p)` | final component |
| `dirname(p)` | parent |

Measured: `join("a", "b")` → `a/b` on Linux; `dirname("a/b/c.txt")` → `a/b`.

## `shadow.json`

| Call | Returns |
|---|---|
| `encode(value)` | JSON text |
| `decode(text)` | Lua value |

Measured caveat: **table keys become JSON keys**, so an integer key is
rejected by name (`invalid type: integer N, expected a string key`) and a JSON
`"10"` key decodes back as a string key. Measured: `encode({[1]="a"})` produces
`["a"]` — a contiguous integer-keyed table serializes as an array. Keep
identifier-like data in values, not keys, when type fidelity matters.

Both calls raise on malformed input; wrap in `pcall` when parsing untrusted
text.

## `shadow.regex`

| Call | Returns |
|---|---|
| `is_match(pattern, text)` | boolean |
| `find(pattern, text)` | the matched substring, or `nil` |

**Rust regex syntax**, not Lua patterns:

| Correct | Wrong (silently never matches, or fails to compile) |
|---|---|
| `\s`, `\d`, `\b` | `%s`, `%d`, `%b` |
| `[xX]` | `%[xX%]` |
| `(?:...)` grouping | `(?!...)`, `(?=...)`, `(?<=...)` — look-around is unsupported and makes the whole pattern fail to compile |

Measured: `is_match("a%sb", "a b")` → `false`; `is_match("a\\sb", "a b")` →
`true`; `is_match("a(?!b)", "ab")` → a compile error; `find("b(c+)d",
"abcccd")` → `bcccd`; `find("zzz", "abc")` → `nil`.

Inside a `pcall`, a compile error becomes a permanent `false` with no
diagnostic. Compile every shipped pattern once in a probe before trusting it.

## `shadow.glob`

`expand(pattern)` → array of **root-relative** paths, merged and deduped across
roots.

Rejects absolute patterns and `..` with `path `<p>` escapes the sandbox root`.
Measured: `expand("lib/*.lua")` from a module with no `lib/` returned `{}` —
an empty array, not an error.

## `shadow.time`

| Call | Returns |
|---|---|
| `now()` | RFC 3339 string with milliseconds, e.g. `2026-10-27T15:50:54.367Z` |
| `epoch()` | Unix seconds (integer) |

There is no date formatting beyond `now()`. For a file's time, use
`shadow.fs.stat(...).mtime`.

## `shadow.env`

`get(name)` → the value, or `nil`.

Allowlist: `PATH`, `HOME`, `LANG`, `TMPDIR`. Everything else is `nil` without
an error. Any name in shadow's credential family is denied even if it were
allowlisted. Measured with `PATH` → value; `OPENAI_API_KEY` → `nil`;
`DEEPSEEK_API_KEY` → `nil`.

There is no way to set an environment variable for the session from Lua.

## `shadow.terminal`

`write(text)` → nothing. Writes the text plus a newline.

- In a `run`/`rpc`/`serve` session the writes are collected into the per-call
  `lua_run_report.terminal_output` (capped at 2048 bytes) rather than printed.
- Writes during module LOAD are surfaced as a startup warning:
  `script wrote to shadow.terminal during load: <text>`.
- The TUI does not render this text on the timeline.

## `shadow.hashing`

| Call | Returns |
|---|---|
| `fnv1a(text)` | 16-char lowercase hex |
| `sha256(text)` | 64-char lowercase hex |

Both take a Rust `String`, so a Lua string cut mid-character raises
`incomplete utf-8 byte sequence`. Measured. Walk back to a character boundary
before hashing a truncated string.

## `shadow.strings`

| Call | Returns |
|---|---|
| `upper(s)` / `lower(s)` | transformed text (Unicode-aware) |
| `trim(s)` | text without leading/trailing whitespace |
| `split(s, sep)` | array of parts |
| `join(parts, sep)` | text |

Measured: `split("a,b", ",")` → `{"a","b"}`; `trim("  x  ")` → `x`.

## `shadow.compression`

| Call | Returns |
|---|---|
| `gzip_compress(text)` | gzip bytes |
| `gzip_decompress(bytes)` | text |

Text only, both directions: compression takes a Lua string rendered as UTF-8,
and decompression validates its output with `from_utf8`, so binary payloads
error instead of round-tripping. Decompressed output is capped at the same
64 MiB read cap. Measured round trip of `"hi"` returns `"hi"`.

## `shadow.os`

`platform()` → `linux` | `macos` | `windows`. Measured: `linux`.

## `shadow.process` — global tier only

| Call | Returns |
|---|---|
| `run(command)` | stdout text |
| `run_with_timeout(command, seconds)` | stdout text |

- Runs through the platform shell (`sh -c` on unix, `cmd /C` on Windows).
- Non-zero exit raises `process exited with status N: <stderr trimmed>`.
- The child leads its own process group; on timeout the whole tree is killed.
  A script-supplied timeout is clamped to `(0, sandbox timeout]`, so it can
  never produce an unbounded deadline.
- stdout and stderr are each capped; past the cap the text is truncated with a
  marker and the real exit code still survives.

Measured: `run("echo hi-from-process")` → `hi-from-process\n`.

This is the only way to reach git, a compiler, or any other external tool. It
is global-tier only, which is a deliberate boundary — a project-tier plugin
cannot execute anything.

## `shadow.http` — global tier only

| Call | Returns |
|---|---|
| `get(url [, headers])` | response body |
| `post(url [, body [, headers]])` | response body |
| `request(method, url [, body [, headers]])` | response body |

- `headers` is a table of string → string (a `shadow.vault` secret is also
  accepted, resolved at request construction).
- Non-2xx is an **error** carrying the status; the body is discarded.
- `Host`, `Content-Length` and `Connection` are managed by the host; setting
  them is rejected by name.
- The whole call is bounded by the sandbox timeout.

Measured: a refused connection surfaces as
`<url>: connect failed: Connection refused (os error 111)` with the URL
prefix appearing exactly once.

## `shadow.vault` — global tier only

`get(reference)` → an **opaque handle**, not the plaintext. Every
stringification path (tostring, concatenation as the left operand, a script
return value) yields the reference text, never the value. The only extraction
point is the `shadow.http` header face.

A malformed or unknown reference raises a classified error naming the
reference. Values never appear in error messages.

## What does not exist

Removed at the load root — the global tables are `nil`, measured:

```
os  io  debug  package  dofile  loadfile  load  print
```

`coroutine`, `string`, `table`, `math`, `utf8` are present and the base
functions (`pcall`, `tostring`, `select`, ...) work.

`require` is the host-controlled module face: dotted names map into the module
directory, the same VM, cached per VM, with a failed load staying retryable.

Coroutines are available and carry the sandbox deadline: a `while true do end`
inside `coroutine.wrap` is still killed by the sandbox timeout.
