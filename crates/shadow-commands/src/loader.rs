//! Markdown custom-command loading (REQ-SHADOW-043-COMMANDS).
//!
//! The single source for reading a commands directory: one top-level `.md`
//! file per command, the file stem naming the command, the frontmatter
//! split through the shared single source (`description` feeds the menu,
//! every other key is ignored in v1), and the body after the frontmatter
//! riding as the prompt template. Directory derivation and the register
//! order (built-ins protected, global → project → Lua) belong to the host
//! assembly — this module only produces the payloads.

use std::path::Path;

/// One markdown command file's payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkdownCommand {
    /// The command name (the file stem, without the `.md` suffix).
    pub name: String,
    /// The menu description (the frontmatter `description` key; empty when
    /// the file declared none).
    pub description: String,
    /// The prompt template (the body after the frontmatter).
    pub body: String,
}

/// The outcome of scanning one commands directory.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct MarkdownScan {
    /// The command payloads in name order (deterministic for the register
    /// order the host applies).
    pub commands: Vec<MarkdownCommand>,
    /// Per-file diagnostics: unreadable files and files whose stem cannot
    /// name a command. Each names the file.
    pub warnings: Vec<String>,
}

/// Scans one directory for top-level `*.md` command files. Subdirectories
/// are never descended into; a stem carrying whitespace or a control
/// character cannot name a command and is skipped with a warning. The scan
/// is deterministic: payloads sort by name regardless of directory order.
#[must_use]
pub fn scan_markdown_commands(dir: &Path) -> MarkdownScan {
    let mut scan = MarkdownScan::default();
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            scan.warnings.push(format!(
                "{}: unreadable commands directory: {error}",
                dir.display()
            ));
            return scan;
        }
    };
    for entry in entries {
        // The sibling loaders' AG-4 discipline: an iteration error is a
        // named warning, never a silently partial listing.
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                scan.warnings.push(format!(
                    "{}: directory entry unreadable: {error}",
                    dir.display()
                ));
                continue;
            }
        };
        let path = entry.path();
        let is_markdown = path.extension().is_some_and(|ext| ext == "md");
        // `is_file` follows symlinks (a dotfiles-style `ln -s` into the
        // commands directory loads like any other file).
        if !is_markdown || !path.is_file() {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
            scan.warnings.push(format!(
                "{}: command file name is not valid UTF-8, skipped",
                path.display()
            ));
            continue;
        };
        if let Some(problem) = invalid_command_name_reason(stem) {
            scan.warnings.push(format!(
                "{path}: command name rejected ({problem}), skipped",
                path = path.display()
            ));
            continue;
        }
        let content = match std::fs::read_to_string(&path) {
            Ok(content) => content,
            Err(error) => {
                scan.warnings
                    .push(format!("{}: unreadable: {error}", path.display()));
                continue;
            }
        };
        let (description, body) = split_description(&content);
        scan.commands.push(MarkdownCommand {
            name: stem.to_owned(),
            description,
            body,
        });
    }
    scan.commands.sort_by(|a, b| a.name.cmp(&b.name));
    scan
}

/// The reason a name cannot name a command, if any. A name is a command
/// token: non-empty, no whitespace, no control characters (the same token
/// [`crate::parse_command_line`] splits on whitespace — a name with
/// whitespace could never be invoked). The markdown loader applies it to
/// file stems; the Lua registration path applies the same check to
/// `register_command` names (one shape rule for both command sources).
#[must_use]
pub fn invalid_command_name_reason(stem: &str) -> Option<&'static str> {
    if stem.is_empty() {
        return Some("empty name");
    }
    if stem.chars().any(char::is_whitespace) {
        return Some("name contains whitespace");
    }
    if stem.chars().any(char::is_control) {
        return Some("name contains a control character");
    }
    None
}

/// Splits the frontmatter off one command file and takes the `description`
/// key (a `key: value` line scan, the shared frontmatter convention). Any
/// other key is ignored in v1; without frontmatter the whole file is the
/// body and the description stays empty.
fn split_description(content: &str) -> (String, String) {
    let Some((frontmatter, body)) = shadow_frontmatter::split(content) else {
        return (String::new(), content.to_owned());
    };
    let description = frontmatter.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        (key.trim() == "description").then(|| value.trim().to_owned())
    });
    (description.unwrap_or_default(), body.to_owned())
}

#[cfg(test)]
mod tests {
    use super::{MarkdownCommand, scan_markdown_commands};
    use std::fs;
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Creates a unique temp root and returns a guard that removes it on
    /// drop (the crate's shared temp-root pattern).
    fn temp_root() -> (std::path::PathBuf, TempRootGuard) {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("shadow-commands-loader-{}-{n}", std::process::id()));
        fs::create_dir_all(&dir).expect("dir creates");
        (dir.clone(), TempRootGuard { path: dir })
    }

    /// Removes a temp root on drop.
    struct TempRootGuard {
        path: std::path::PathBuf,
    }

    impl Drop for TempRootGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn test_scan_markdown_commands_loads_dir() {
        let (root, _guard) = temp_root();
        fs::write(root.join("deploy.md"), "deploy the service").expect("writes");
        fs::write(
            root.join("review.md"),
            "---\ndescription: Review the diff\n---\nreview body",
        )
        .expect("writes");
        let scan = scan_markdown_commands(&root);
        assert!(
            scan.warnings.is_empty(),
            "clean directory scans without warnings: {:?}",
            scan.warnings
        );
        assert_eq!(
            scan.commands,
            vec![
                MarkdownCommand {
                    name: "deploy".to_owned(),
                    description: String::new(),
                    body: "deploy the service".to_owned(),
                },
                MarkdownCommand {
                    name: "review".to_owned(),
                    description: "Review the diff".to_owned(),
                    body: "review body".to_owned(),
                },
            ],
            "both payloads carry stem, description and body in name order"
        );
    }

    #[test]
    fn test_scan_markdown_commands_skips_invalid_names() {
        let (root, _guard) = temp_root();
        fs::write(root.join("has space.md"), "body").expect("writes");
        fs::write(root.join("valid.md"), "body").expect("writes");
        let scan = scan_markdown_commands(&root);
        assert_eq!(
            scan.commands.len(),
            1,
            "only the valid file lands: {:?}",
            scan.commands
        );
        assert_eq!(scan.commands[0].name, "valid");
        assert_eq!(scan.warnings.len(), 1, "one warning: {:?}", scan.warnings);
        assert!(
            scan.warnings[0].contains("has space.md") && scan.warnings[0].contains("whitespace"),
            "the warning names the file and the reason: {:?}",
            scan.warnings
        );
    }

    #[test]
    fn test_scan_markdown_command_frontmatter_description() {
        let (root, _guard) = temp_root();
        fs::write(
            root.join("check.md"),
            "---\ndescription: Check status\ntools: [bash]\n---\ncheck the build",
        )
        .expect("writes");
        let scan = scan_markdown_commands(&root);
        let command = scan.commands.first().expect("one command");
        assert_eq!(command.description, "Check status");
        assert_eq!(
            command.body, "check the build",
            "the body is the content after the frontmatter"
        );
    }

    #[test]
    fn test_scan_markdown_commands_ignores_subdirectories_and_extensions() {
        let (root, _guard) = temp_root();
        fs::create_dir(root.join("nested")).expect("dir creates");
        fs::write(root.join("nested/inner.md"), "body").expect("writes");
        fs::write(root.join("notes.txt"), "body").expect("writes");
        let scan = scan_markdown_commands(&root);
        assert!(
            scan.commands.is_empty() && scan.warnings.is_empty(),
            "subdirectories and non-markdown files never load: {:?}",
            scan.commands
        );
    }

    #[test]
    fn test_scan_markdown_commands_missing_dir_is_a_warning() {
        let scan = scan_markdown_commands(Path::new("/nonexistent/shadow-commands-loader"));
        assert!(scan.commands.is_empty());
        assert_eq!(
            scan.warnings.len(),
            1,
            "an unreadable directory warns: {:?}",
            scan.warnings
        );
    }

    /// A dotfiles-style symlink into the commands directory loads like any
    /// other file (the scan follows links; `DirEntry::file_type` would not).
    #[cfg(unix)]
    #[test]
    fn test_scan_markdown_commands_follows_symlinks() {
        let (root, _guard) = temp_root();
        let (elsewhere, _guard2) = temp_root();
        fs::write(elsewhere.join("deploy.md"), "linked body").expect("writes");
        std::os::unix::fs::symlink(elsewhere.join("deploy.md"), root.join("deploy.md"))
            .expect("symlink creates");
        let scan = scan_markdown_commands(&root);
        assert_eq!(
            scan.commands.len(),
            1,
            "the symlinked command loads: {:?}",
            scan.warnings
        );
        assert_eq!(scan.commands[0].name, "deploy");
        assert_eq!(scan.commands[0].body, "linked body");
    }
}
