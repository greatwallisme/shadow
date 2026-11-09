//! Cross-session structured memory (contract 025; 180 revision).
//!
//! Memory is a plain directory of markdown topic files plus a `MEMORY.md`
//! index — no vectors, no embeddings, no semantic retrieval. Recall is
//! `MEMORY.md` resident in the system prompt plus the per-turn LLM selection
//! the core memory module drives (contract 160 revision). Consolidation is a
//! forked LLM reflection pass (contract 180): the former in-crate mechanical
//! pass is retired — what stays here is the store surface, the
//! `.consolidate-lock` and the deterministic read-time index truncation the
//! prompt layer consumes.

use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};

use thiserror::Error;

/// Index file name.
pub const INDEX_FILE: &str = "MEMORY.md";
/// Index hard caps: at most 200 lines / 25 KiB.
pub const INDEX_MAX_LINES: usize = 200;
pub const INDEX_MAX_BYTES: usize = 25 * 1024;

/// The read-side ceiling for the index file (third-party review
/// 2026-10-05, MEM-N8): an externally oversized index must not load
/// unboundedly into memory. One byte beyond the write-side byte cap is
/// enough to prove oversize; the lines past it are the capped write
/// face's business to evict, not the reader's to load.
const READ_INDEX_MAX_BYTES: usize = INDEX_MAX_BYTES;

/// The one atomic small-file write of this store (third-party review
/// 2026-10-05, MEM-N3): a process-unique `.tmp` staging sibling, fsync,
/// rename — a crash leaves either the old complete file or the new one,
/// never an in-place truncated one. The workspace single source
/// (`shadow-rollout::atomic`) sits behind a crate this store must not
/// depend on (memory is a base-layer crate), so the discipline is
/// mirrored here against the documented shape.
fn atomic_write(path: &Path, contents: &[u8]) -> io::Result<()> {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let call = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // The staging name is CLAMPED (batch-review fix): a topic name near the
    // filesystem's 255-byte filename limit plus the suffix would fail with
    // ENAMETOOLONG on a write the plain form used to accept. 64 bytes of
    // stem keeps the whole staging name far under the limit; uniqueness
    // comes from the pid+sequence tail, not the stem.
    let stem: String = path
        .file_name()
        .map_or_else(|| "file".to_owned(), |n| n.to_string_lossy().into_owned())
        .chars()
        .take(64)
        .collect();
    let tmp = path.with_file_name(format!(".{stem}.tmp.{}-{call}", std::process::id()));
    let write = || -> io::Result<()> {
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(contents)?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)
    };
    match write() {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = std::fs::remove_file(&tmp);
            Err(error)
        }
    }
}

/// Errors surfaced by the memory store.
#[derive(Debug, Error)]
pub enum MemoryError {
    #[error("memory io error: {0}")]
    Io(#[from] io::Error),
    #[error("memory frontmatter missing field `{0}`")]
    MissingField(String),
    /// The file carries no `---`-delimited frontmatter block at all — a
    /// distinct cause from [`Self::MissingField`], whose wording named a
    /// "field" for what is a missing BLOCK (operator report 2026-10-23: a
    /// file written without frontmatter was diagnosed as
    /// "missing field `frontmatter`", which reads as an instruction to add
    /// a field named `frontmatter` rather than a block header).
    #[error("memory file has no frontmatter block (the file must start with a `---` line)")]
    NoFrontmatterBlock,
    #[error("memory frontmatter malformed line `{0}` (expected `key: value`)")]
    MalformedLine(String),
    #[error("memory type invalid: {0} — expected one of: user, feedback, project, reference")]
    InvalidType(String),
    #[error("another dream pass holds the lock")]
    Locked,
    #[error("memory topic name is not a safe path component: {0}")]
    InvalidName(String),
}

/// The four topic-file types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryType {
    User,
    Feedback,
    Project,
    Reference,
}

impl MemoryType {
    /// The wire string.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Feedback => "feedback",
            Self::Project => "project",
            Self::Reference => "reference",
        }
    }

    /// Parses a topic-file `type` value.
    ///
    /// ASCII case-insensitive: an LLM writer producing `Project` for
    /// `project` must not make an eye-correct file unparsable. The
    /// vocabulary itself stays closed — case folding never admits an
    /// unknown word, and the error carries the ORIGINAL value.
    ///
    /// # Errors
    ///
    /// Returns [`MemoryError::InvalidType`] for unknown values.
    pub fn parse(value: &str) -> Result<Self, MemoryError> {
        match value.to_ascii_lowercase().as_str() {
            "user" => Ok(Self::User),
            "feedback" => Ok(Self::Feedback),
            "project" => Ok(Self::Project),
            "reference" => Ok(Self::Reference),
            _ => Err(MemoryError::InvalidType(value.to_owned())),
        }
    }
}

/// One persisted memory topic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryEntry {
    pub name: String,
    pub description: String,
    pub kind: MemoryType,
    pub body: String,
}

impl MemoryEntry {
    /// Serializes to a topic file: YAML frontmatter + body.
    ///
    /// The description is folded to ONE line (newlines become spaces): the
    /// frontmatter dialect is line-per-key, so a multi-line description
    /// would either produce an unparsable file (our own reader rejects it,
    /// review MEM-3) or — worse — extra index-like lines when the text is
    /// projected into `MEMORY.md`. Descriptions are one-line hooks by
    /// definition; the body carries the multi-line detail.
    #[must_use]
    pub fn to_markdown(&self) -> String {
        let description = self.description.replace(['\r', '\n'], " ");
        format!(
            "---\nname: {}\ndescription: {}\ntype: {}\n---\n{}",
            self.name,
            description,
            self.kind.as_str(),
            self.body
        )
    }

    /// Parses a topic file (shared splitting rules: `shadow-frontmatter`).
    ///
    /// # Errors
    ///
    /// Returns an error when the frontmatter lacks `name` / `description` /
    /// `type` or the type value is unknown.
    pub fn from_markdown(content: &str) -> Result<Self, MemoryError> {
        let (frontmatter, body) =
            shadow_frontmatter::split(content).ok_or(MemoryError::NoFrontmatterBlock)?;
        let mut name = None;
        let mut description = None;
        let mut kind = None;
        for line in frontmatter.lines() {
            let line = line.trim();
            // Blank lines between fields are layout, not content — skipped,
            // matching the skills/agents frontmatter consumers (a hand-written
            // blank line must not make the file unparsable, review MEM-4).
            if line.is_empty() {
                continue;
            }
            // Malformed lines (no `key: value` colon) still error instead of
            // being skipped: a user's typo must surface, not silently drop
            // the field (matching the agents/skills frontmatter consumers).
            // A full-width colon separates when (and only when) the line
            // carries no ASCII colon — an LLM writer producing Chinese-
            // context punctuation must not make an eye-correct file
            // unparsable; a line WITH an ASCII colon keeps ASCII semantics,
            // so a full-width colon inside a value rides it verbatim.
            let Some((key, value)) = line.split_once(':').or_else(|| line.split_once('：')) else {
                return Err(MemoryError::MalformedLine(line.to_owned()));
            };
            let value = value.trim();
            match key.trim() {
                "name" => name = Some(value.to_owned()),
                "description" => description = Some(value.to_owned()),
                "type" => kind = Some(MemoryType::parse(value)?),
                _ => {}
            }
        }
        Ok(Self {
            name: name.ok_or_else(|| MemoryError::MissingField("name".to_owned()))?,
            description: description
                .ok_or_else(|| MemoryError::MissingField("description".to_owned()))?,
            kind: kind.ok_or_else(|| MemoryError::MissingField("type".to_owned()))?,
            body: body.to_owned(),
        })
    }
}

/// One index line's byte budget: the write-time byte cap minus the newline
/// the index join accounts per line. A line at or under this budget always
/// fits the index alone, so one oversized entry can never evict the ENTIRE
/// index (including itself) under [`write_index_capped`]'s oldest-first
/// pruning.
const INDEX_LINE_MAX_BYTES: usize = INDEX_MAX_BYTES - 1;

/// Clips `text` to at most `max` bytes without splitting a UTF-8 character
/// (the read-time truncation's boundary discipline, applied on the write
/// side). Never panics; `max == 0` yields the empty slice.
fn clip_on_char_boundary(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Extracts the dedup coordinate of one index line: the topic NAME, parsed
/// from its POSITION in the line — never substring-matched against the whole
/// line. The description is model-written text riding the line tail, so a
/// description like `see a for details` must not be able to forge another
/// topic's key.
///
/// Two shapes are accepted:
///
/// - the compact form `- name — hook` (the current writer);
/// - the legacy link form `- [name](name.md) — hook`, still on disk until the
///   next settle rebuilds the index. Both resolve to the same name, so a
///   re-append replaces the stale line instead of stacking a duplicate.
///
/// Returns `None` for lines without either shape (a hand-written non-entry
/// line dedups as itself: it can never be found by a topic-name search).
fn index_line_name(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("- ")?;
    if let Some(linked) = rest.strip_prefix('[') {
        let open = linked.find("](")?;
        let after = linked.get(open + 2..)?;
        let close = after.find(')')?;
        let label = linked.get(..open)?;
        let target = &after[..close];
        // The label IS the coordinate; the target must be that same file, or
        // the line is malformed and dedups as itself.
        let expected = format!("{label}.md");
        return (target == expected).then_some(label);
    }
    let (name, _hook) = rest.split_once(" — ")?;
    let safe = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
    safe.then_some(name)
}

/// Builds a topic index line from a VALIDATED name and description (contract
/// 109): the single format source for BOTH writers — `append` here and the
/// dream settle in `shadow-core` — so the line format and the dedup key (the
/// name at the line head, read back by [`index_line_name`]) can never drift
/// apart. No caller may hand-write the shape (the cross-crate structural
/// guard scans both crates' production source for a second template).
///
/// The name appears exactly ONCE per line. The earlier link form repeated it
/// (`- [name](name.md) — hook`), which cost ~41 bytes per entry on top of the
/// hook; at 143 topics that overhead alone was half the 25 KiB index and
/// forced the write cap to evict live entries. The memory directory is
/// already named in the layer header, so `<dir>/<name>.md` is the file.
#[must_use]
pub fn index_line(name: &str, description: &str) -> String {
    // The description folds to one line at the LAST choke point before the
    // index: a caller passing raw text (e.g. `append` with a multi-line
    // description) can never forge a second index-like line (review MEM-3).
    let description = description.replace(['\r', '\n'], " ");
    // The hook is clipped so ONE line can never exceed the whole byte
    // budget: an oversized line would evict the entire index including
    // itself (pruning drops head lines, and its own line would be last
    // out). Only the hook tail is clipped — the name coordinate rides
    // the line head and always survives, so the dedup parse keeps
    // working (review round 5dafde2).
    let head = format!("- {name} — ");
    let budget = INDEX_LINE_MAX_BYTES.saturating_sub(head.len());
    let description = clip_on_char_boundary(&description, budget);
    format!("{head}{description}")
}

/// Validates a memory topic name as a safe single path component, returning it
/// unchanged when safe (contract 103). A topic name is joined into the store
/// path as `<name>.md`, so it must never carry a path separator, a `.`/`..`
/// segment, a leading dot (hidden file), a control character, or be empty /
/// whitespace-only — any of those is a path-traversal / wrong-landing
/// surface. `None` means the caller must REJECT the write (never silently
/// rewrite the name to a different file).
///
/// The allowed set is ASCII alphanumeric plus `-` and `_` only: anything else
/// makes the name unsafe as a path component. Both write paths
/// (`MemoryStore::append` and the dream settle) go through this single
/// source so the guard cannot drift between them.
#[must_use]
pub fn safe_topic_name(name: &str) -> Option<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Reject path separators, dot segments, control chars, and anything
    // outside the safe set — a rejected name is never rewritten, only refused.
    let safe = trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
    safe.then(|| trimmed.to_owned())
}

/// The structured memory store (contract 025).
#[derive(Debug, Clone)]
pub struct MemoryStore {
    dir: PathBuf,
}

impl MemoryStore {
    /// Opens (creating) the store INSIDE the project:
    /// `<project_root>/.shadow/memory/`. The store lives with the project
    /// (user decision, 2026-09-01): copying or moving the project directory
    /// carries the memory with it, and the user-level directory stays free
    /// of per-project aggregates.
    ///
    /// # Errors
    ///
    /// Returns an error when the directory cannot be created.
    pub fn open(project_root: &Path) -> Result<Self, MemoryError> {
        let dir = project_root.join(".shadow").join("memory");
        std::fs::create_dir_all(&dir)?;
        Ok(Self { dir })
    }

    /// The store directory.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The index path.
    #[must_use]
    pub fn index_path(&self) -> PathBuf {
        self.dir.join(INDEX_FILE)
    }

    /// The consolidate-lock path.
    #[must_use]
    pub fn lock_path(&self) -> PathBuf {
        self.dir.join(".consolidate-lock")
    }

    /// The consolidation-stamp path: the persistent record of the last
    /// dream pass COMPLETION — the auto-dream hours gate's time anchor
    /// (contract 180, 2026-09-24 revision). Unlike the transient
    /// `.consolidate-lock` — whose RAII guard deletes it on every pass
    /// exit, so an mtime read off it was `None` in the steady state — this
    /// file survives the pass, and its mtime is "last consolidation
    /// attempt finished".
    #[must_use]
    pub fn consolidation_stamp_path(&self) -> PathBuf {
        self.dir.join(".consolidation-stamp")
    }

    /// The dream-attempt path: the persistent record of the last attempt
    /// START, whatever its outcome — the turn-end arm's scan throttle anchor.
    /// Distinct from [`Self::consolidation_stamp_path`] because an abandoned
    /// pass must space the NEXT attempt out without moving the hours gate
    /// (a failed pass is not a consolidation).
    #[must_use]
    pub fn dream_attempt_path(&self) -> PathBuf {
        self.dir.join(".dream-attempt")
    }

    /// Appends (or replaces) one topic file and its index line.
    ///
    /// Returns the number of OLDEST index lines the write-time cap evicted
    /// (contract 025 revision, review MEM-5: the eviction itself stays
    /// silent-free — it is now a returned count the callers surface, the
    /// read-time WARNING's write-side counterpart). The evicted topic files
    /// stay on disk; only their index lines are gone.
    ///
    /// # Errors
    ///
    /// Returns an error when the file IO fails, or [`MemoryError::InvalidName`]
    /// when the topic name is not a safe path component (contract 103: the
    /// name is validated BEFORE the path is joined, so a `../`-style name can
    /// never escape the store directory).
    pub fn append(&self, entry: &MemoryEntry) -> Result<usize, MemoryError> {
        let name = safe_topic_name(&entry.name)
            .ok_or_else(|| MemoryError::InvalidName(entry.name.clone()))?;
        let topic = self.dir.join(format!("{name}.md"));
        atomic_write(&topic, entry.to_markdown().as_bytes())?;
        // The index line and the dedup key share the sanitized name AND the
        // same format string (`index_line` single source) — the file path,
        // the line format and the search key are one coordinate system
        // (contract 109).
        let line = index_line(&name, &entry.description);
        let mut index = self.read_index_checked()?;
        // Dedup matches the PARSED name coordinate (`index_line_name`), never
        // a substring of the whole line: the description tail is model-written
        // text, and a substring search would let a description like
        // `see a for details` replace a's line instead of b's own (review
        // round 5dafde2). A legacy link line for the same topic is replaced in
        // place, so the format migrates without stacking a duplicate.
        match index
            .iter()
            .position(|l| index_line_name(l) == Some(name.as_str()))
        {
            Some(pos) => index[pos] = line,
            None => index.push(line),
        }
        self.write_index_capped(&index)
    }

    /// Reads the index lines (empty when absent). The read is capped at
    /// [`READ_INDEX_MAX_BYTES`] (third-party review 2026-10-05, MEM-N8): an
    /// index file grown past the write-side caps (an external edit) must
    /// not load unboundedly into memory — the same ceiling the capped
    /// write face enforces, applied on the read side too.
    #[must_use]
    pub fn read_index(&self) -> Vec<String> {
        // A read failure here degrades to empty: every caller is a DISPLAY
        // face (recall listing, CLI readout) and cannot corrupt anything by
        // seeing fewer lines. The write path must NOT use this — see
        // [`Self::read_index_checked`].
        self.try_read_index().unwrap_or_default()
    }

    /// Reads the index lines, surfacing an I/O failure instead of degrading
    /// to empty.
    ///
    /// [`Self::append`] rewrites the index from this result, so treating a
    /// mid-read failure as EOF handed the writer a TRUNCATED list and the
    /// follow-up write erased every entry past the failure point — the
    /// "swallowed error wiped the index" shape this module's own comments
    /// record. An ABSENT file is still `Ok(empty)`; only a file that exists
    /// and cannot be read errs.
    ///
    /// # Errors
    ///
    /// Returns [`MemoryError::Io`] when the index file exists but cannot be
    /// read.
    fn read_index_checked(&self) -> Result<Vec<String>, MemoryError> {
        self.try_read_index()
    }

    fn try_read_index(&self) -> Result<Vec<String>, MemoryError> {
        let file = match std::fs::File::open(self.index_path()) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(MemoryError::Io(e)),
        };
        // Read at most one byte beyond the cap: the excess proves the
        // file is oversized without loading all of it. Raw BYTES then a
        // lossy decode (batch-review fix, 2026-10-05): `read_to_string`
        // errors out with InvalidData when the cap cuts a multi-byte
        // UTF-8 character, and swallowing that error left `content` EMPTY
        // — an `append` on top of such a read wrote the empty index back,
        // wiping every previously indexed topic. CJK descriptions make
        // that cut the common case, not the edge.
        let mut bytes = Vec::new();
        let mut capped = file.take(READ_INDEX_MAX_BYTES as u64 + 1);
        capped.read_to_end(&mut bytes).map_err(MemoryError::Io)?;
        Ok(String::from_utf8_lossy(&bytes)
            .lines()
            .filter(|l| !l.is_empty())
            .map(String::from)
            .collect())
    }

    /// Writes the index, pruning when it would exceed the caps.
    ///
    /// Returns the number of pruned lines so the callers can surface the
    /// eviction — the write-side counterpart of the read-time truncation
    /// WARNING (contract 025 revision, review MEM-5). The pruned lines'
    /// topic files stay on disk; only their index lines are gone.
    ///
    /// Pruning drops leading lines. For an index built by [`append`] that is
    /// insertion order, but the settle rebuilds the lines from a NAME-SORTED
    /// topic listing: there the dropped slice is the alphabetically first
    /// entries, not the oldest. Callers must not describe the eviction as an
    /// age signal.
    ///
    /// # Errors
    ///
    /// Returns an error when the write fails.
    pub fn write_index_capped(&self, lines: &[String]) -> Result<usize, MemoryError> {
        let mut lines = lines.to_vec();
        let mut bytes: usize = lines.iter().map(|l| l.len() + 1).sum();
        let mut pruned = 0usize;
        // The prune is a head drain (third-party review 2026-10-05,
        // MEM-N8): per-line front removal shifts the whole tail once per
        // pruned line — O(n²) on a capped-but-large input. Draining a
        // slice cursor moves each surviving line at most once.
        let mut drop_total = 0usize;
        while lines.len() - drop_total > INDEX_MAX_LINES || bytes > INDEX_MAX_BYTES {
            if drop_total >= lines.len() {
                break;
            }
            // Prune the leading line; its topic file stays on disk. The
            // settle's name-sorted rebuild makes this the alphabetically
            // first entry, so it is a position drop, never an age signal.
            bytes = bytes.saturating_sub(lines[drop_total].len() + 1);
            drop_total += 1;
            pruned += 1;
        }
        lines.drain(..drop_total);
        let mut content = lines.join("\n");
        if !content.is_empty() {
            content.push('\n');
        }
        // Byte-identical content skips the write entirely. The settle faces
        // rebuild the index from the topic files on EVERY invocation —
        // including the startup repair (`repair_index_on_startup` in
        // shadow-core), which would otherwise rewrite an already-correct
        // `MEMORY.md` on every session start: mtime churn on a file the
        // operator/tools may watch, and a needless rename per launch.
        // Skipping is observationally free (the file already holds exactly
        // these bytes) and keeps the "never touched unless the derived value
        // changed" property the topic-file normalization already has.
        if std::fs::read(self.index_path()).is_ok_and(|existing| existing == content.as_bytes()) {
            return Ok(pruned);
        }
        atomic_write(&self.index_path(), content.as_bytes())?;
        Ok(pruned)
    }

    /// Lists topic files up to the scan ceiling.
    ///
    /// Beyond [`SCAN_MAX_FILES`] the listing is truncated (contract 025's
    /// recall scan ceiling): such files get no manifest, no extraction
    /// knowledge and no settle coverage. Review MEM-6 refined this face —
    /// the drop is no longer UNOBSERVABLE: [`Self::topic_files_capped`]
    /// reports the dropped count and the settle rebuild diagnoses it. The cap equals the index line cap, but the TWO ORDERS
    /// DIFFER — this scan truncates alphabetically while `append`'s eviction
    /// prunes by insertion order — so plain append accumulation past 200
    /// files reaches it without any hand-pruning: the newest files (whose
    /// index lines eviction kept) sort last and drop out of every scan. Any
    /// settle rebuild then writes index lines for the scanned files only,
    /// silently dropping the beyond-cap files' lines. Stores are expected to
    /// stay under the ceiling; growth past it is the operator's signal to
    /// consolidate (contract 025's `/dream`).
    #[must_use]
    pub fn topic_files(&self) -> Vec<PathBuf> {
        self.topic_files_capped().0
    }

    /// The topic files up to the scan ceiling, plus how many entries beyond
    /// it were dropped (batch 4c2, third-party review MEM-6): the ceiling
    /// itself stays (contract 025's documented scan cap), but the drop
    /// stops being SILENT — the settle rebuild diagnoses the count instead
    /// of quietly writing an index that lost the beyond-cap files' lines.
    #[must_use]
    pub fn topic_files_capped(&self) -> (Vec<PathBuf>, usize) {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return (Vec::new(), 0);
        };
        let mut files: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name().is_some_and(|name| {
                    let name = name.to_string_lossy();
                    name.ends_with(".md") && name != INDEX_FILE && !name.starts_with('.')
                })
            })
            .collect();
        files.sort();
        let dropped = files.len().saturating_sub(SCAN_MAX_FILES);
        files.truncate(SCAN_MAX_FILES);
        (files, dropped)
    }
}

/// Topic-file scan ceiling (contract 025).
pub const SCAN_MAX_FILES: usize = 200;

/// The read-time truncation result (contract 180, the CC
/// `truncateEntrypointContent` face): what the prompt layer should inject
/// and which cap (if any) fired.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexTruncation {
    /// The content to inject: the trimmed index when under both caps, the
    /// line-truncated form, or the byte-truncated form cut at the last
    /// newline before the cap.
    pub content: String,
    /// Line count of the ORIGINAL index.
    pub line_count: usize,
    /// Byte count of the ORIGINAL index.
    pub byte_count: usize,
    /// The line cap fired.
    pub was_line_truncated: bool,
    /// The byte cap fired (checked against the ORIGINAL byte count — long
    /// lines are the failure mode the byte cap targets, so post-line-
    /// truncation size would understate the warning).
    pub was_byte_truncated: bool,
}

impl IndexTruncation {
    /// The warning line appended to the injected content when a cap fired
    /// (model-visible: the model can tell the user the index needs
    /// tightening, instead of silently losing its tail). Empty when no cap
    /// fired.
    #[must_use]
    pub fn warning(&self) -> String {
        if !self.was_line_truncated && !self.was_byte_truncated {
            return String::new();
        }
        let reason = if self.was_byte_truncated && !self.was_line_truncated {
            format!(
                "{} bytes (limit: {INDEX_MAX_BYTES}) — index entries are too long",
                self.byte_count
            )
        } else if self.was_line_truncated && !self.was_byte_truncated {
            format!("{} lines (limit: {INDEX_MAX_LINES})", self.line_count)
        } else {
            format!("{} lines and {} bytes", self.line_count, self.byte_count)
        };
        format!(
            "> WARNING: {INDEX_FILE} is {reason}. Only part of it was loaded. \
Keep index entries to one line under ~200 chars; move detail into topic files."
        )
    }
}

/// Read-time dual-cap truncation of the index content (contract 180, CC
/// `truncateEntrypointContent` aligned): line-truncate first (a natural
/// boundary), then byte-truncate at the last newline before the cap so the
/// cut never lands mid-line. The write-time `write_index_capped` stays as
/// the hard backstop; this face makes a cap firing VISIBLE to the model.
#[must_use]
pub fn truncate_index(raw: &str) -> IndexTruncation {
    let trimmed = raw.trim();
    // An empty index has ZERO lines, not one: the `[""]` singleton of
    // `"".split('\n')` is a splitting artifact, never a line (review MEM-7).
    if trimmed.is_empty() {
        return IndexTruncation {
            content: String::new(),
            line_count: 0,
            byte_count: 0,
            was_line_truncated: false,
            was_byte_truncated: false,
        };
    }
    let content_lines: Vec<&str> = trimmed.split('\n').collect();
    let line_count = content_lines.len();
    let byte_count = trimmed.len();

    let was_line_truncated = line_count > INDEX_MAX_LINES;
    let was_byte_truncated = byte_count > INDEX_MAX_BYTES;

    if !was_line_truncated && !was_byte_truncated {
        return IndexTruncation {
            content: trimmed.to_owned(),
            line_count,
            byte_count,
            was_line_truncated,
            was_byte_truncated,
        };
    }

    let mut truncated = if was_line_truncated {
        content_lines[..INDEX_MAX_LINES].join("\n")
    } else {
        trimmed.to_owned()
    };
    if truncated.len() > INDEX_MAX_BYTES {
        // The cap offset must land on a UTF-8 character boundary: index
        // lines are user/LLM-written text (CJK common), so byte 25KiB can
        // fall inside a multi-byte char. `floor_char_boundary` is unstable;
        // walk back at most 3 bytes (the longest UTF-8 sequence) to the
        // nearest boundary, then cut at the last newline of that safe
        // prefix (contract 160 revision, multibyte-safe fix).
        let mut cap = INDEX_MAX_BYTES;
        while cap > 0 && !truncated.is_char_boundary(cap) {
            cap -= 1;
        }
        let cut_at = truncated[..cap].rfind('\n').map_or(cap, |idx| idx);
        truncated.truncate(cut_at);
    }

    IndexTruncation {
        content: truncated,
        line_count,
        byte_count,
        was_line_truncated,
        was_byte_truncated,
    }
}

#[cfg(test)]
mod tests;
