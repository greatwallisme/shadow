//! The forked memory children's shell surface (contract 160/180, the
//! 2026-09-23 revision — user decision aligning with CC's extraction tool
//! filter, decoded 3714.js `createToolFilter`).
//!
//! Two validators gate every `bash` call the extraction / dream children
//! make; anything else is denied with a diagnostic:
//!
//! - **read-only pipelines**: every `|` segment must be a bare command from
//!   the read-only set with no redirection, command substitution, background
//!   or sequencing metacharacters — and the per-command write escapes
//!   (`find -exec/-delete`, `sort -o`, …) are stripped from the argument
//!   space. CC's deny text names the same family: "ls, find, grep, cat,
//!   stat, wc, head, tail, and similar".
//! - **`rm` confined to the store**: CC's `isRmCommand` port — exactly one
//!   simple command, no redirections or environment assignments, no
//!   recursion flags, no wildcards, every target an absolute path
//!   ([`Path::is_absolute`], the platform's own predicate) ending in `.md`
//!   inside the store directory. The PowerShell `Remove-Item` family rides
//!   the same rule so the Windows face is symmetric.

use std::path::Path;

/// Commands whose every use is read-only (subject to the per-command
/// argument blacklist below). Deliberately small: the children's job is
/// orienting over the store and transcripts, not general shell work.
/// `sort` rides the whitelist with its `-o` write escape stripped below —
/// plain `sort` only reads its input (97afaf5 review F9: the escape strip
/// existed while the command itself did not, an unreachable arm the
/// whitelist rejection always short-circuited).
const READONLY_COMMANDS: [&str; 16] = [
    "ls", "find", "grep", "rg", "cat", "stat", "wc", "head", "tail", "file", "du", "diff", "which",
    "tree", "md5sum", "sort",
];

/// `find` predicates that execute or write — a read-only `find` never gets
/// these (CC's read-only shell has the same escape hatch closed).
const FIND_WRITE_FLAGS: [&str; 7] = [
    "-exec", "-execdir", "-ok", "-okdir", "-delete", "-fprint", "-fprintf",
];

/// Metacharacters that take a segment out of the read-only space: any
/// redirection, sequencing, backgrounding, substitution or expansion.
const SHELL_METACHARACTERS: [char; 9] = [';', '&', '`', '$', '>', '<', '\n', '(', ')'];

/// The gate entry: true when the raw `bash` command is inside the children's
/// shell surface (read-only pipeline OR store-confined `.md` removal — the
/// POSIX `rm` and the Windows `Remove-Item` family ride the same rule).
pub(super) fn is_allowed_child_shell(command: &str, store_dir: &Path) -> bool {
    is_readonly_pipeline(command)
        || is_rm_command(command, store_dir)
        || is_remove_item_command(command, store_dir)
}

/// True when the command is a pipeline of read-only simple commands.
fn is_readonly_pipeline(command: &str) -> bool {
    if command.chars().any(|c| SHELL_METACHARACTERS.contains(&c)) {
        return false;
    }
    command.split('|').all(is_readonly_simple)
}

/// True when one pipe segment is a read-only command with safe arguments.
fn is_readonly_simple(segment: &str) -> bool {
    let tokens = tokenize(segment.trim());
    let Some(head) = tokens.first() else {
        return false;
    };
    if !READONLY_COMMANDS.contains(&head.as_str()) {
        return false;
    }
    match head.as_str() {
        "find" => !tokens
            .iter()
            .any(|token| FIND_WRITE_FLAGS.contains(&token.as_str())),
        // `sort -o FILE` writes; plain `sort` only reads its input.
        "sort" => !tokens.iter().any(|token| token == "-o"),
        _ => true,
    }
}

/// CC `isRmCommand` (decoded 3714.js:103-133) port: exactly one simple
/// `rm` command — no redirects, no env assignments, no recursion, no
/// wildcards — whose targets are all absolute `.md` paths inside the store.
fn is_rm_command(command: &str, store_dir: &Path) -> bool {
    if command.chars().any(|c| SHELL_METACHARACTERS.contains(&c)) {
        return false;
    }
    let tokens = tokenize(command.trim());
    if tokens.first().map(String::as_str) != Some("rm") {
        return false;
    }
    let mut targets = 0;
    let mut after_dashdash = false;
    for token in &tokens[1..] {
        if !after_dashdash {
            if token == "--" {
                after_dashdash = true;
                continue;
            }
            if let Some(bare) = token.strip_prefix('-') {
                if bare.is_empty() {
                    return false;
                }
                // A long flag is only ever `--something`; a recursive or
                // one-file-system guard means the deletion stops being the
                // store-scoped tidy-up the children are allowed.
                if token == "--recursive" || bare.contains('r') || bare.contains('R') {
                    return false;
                }
                continue;
            }
        }
        if !is_store_md_target(token, store_dir) {
            return false;
        }
        targets += 1;
    }
    targets > 0
}

/// CC `isRemoveItemCommand` (decoded 3714.js:83-102) port for the Windows
/// face: the `Remove-Item` family with every path an `.md` file inside the
/// store. Stricter than CC's original on two points: targets must be
/// absolute (the child's working directory is the session cwd, not the
/// store, so a relative token could not resolve into the store anyway),
/// and the directory deleters CC also lists (`rd` / `rmdir`) are absent —
/// every target here must be an `.md` FILE, so a directory deleter could
/// never legitimately pass (97afaf5 review F7).
fn is_remove_item_command(command: &str, store_dir: &Path) -> bool {
    if command.chars().any(|c| SHELL_METACHARACTERS.contains(&c)) {
        return false;
    }
    let tokens = tokenize(command.trim());
    let Some(head) = tokens.first() else {
        return false;
    };
    if !matches!(
        head.to_ascii_lowercase().as_str(),
        "remove-item" | "ri" | "del" | "erase" | "rm"
    ) {
        return false;
    }
    let mut targets = 0;
    for token in &tokens[1..] {
        if token.eq_ignore_ascii_case("-path") || token.eq_ignore_ascii_case("-literalpath") {
            continue;
        }
        if token.starts_with('-') {
            return false;
        }
        if !is_store_md_target(token, store_dir) {
            return false;
        }
        targets += 1;
    }
    targets > 0
}

/// One deletable target: absolute path, `.md` suffix, inside the store
/// (canonicalized containment — the same discipline the write/edit arm
/// uses, so a `..` detour or symlink escape resolves before the check).
/// Absoluteness is [`Path::is_absolute`], the platform's own predicate
/// (97afaf5 review F7: a `starts_with('/')` check accepted only
/// POSIX-shaped paths, so on Windows a `C:\...` target — the shape the
/// store path itself takes — could never pass and the whole deletion face
/// was dead on the platform it exists for).
fn is_store_md_target(token: &str, store_dir: &Path) -> bool {
    let token = token.trim_matches('"').trim_matches('\'');
    if token.contains(['*', '?', '[']) {
        return false;
    }
    let path = Path::new(token);
    let is_md = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md"));
    if !is_md || !path.is_absolute() {
        return false;
    }
    super::path_within(token, store_dir)
}

/// Quote-aware whitespace tokenizer (the metacharacter screen above already
/// removed every substitution form, so quotes here are plain literals).
fn tokenize(segment: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    for c in segment.chars() {
        if quote.is_some() {
            if Some(c) == quote {
                quote = None;
            } else {
                current.push(c);
            }
        } else if c == '"' || c == '\'' {
            quote = Some(c);
        } else if c.is_whitespace() {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
        } else {
            current.push(c);
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}
