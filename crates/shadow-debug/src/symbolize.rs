//! Offline symbolization for diagnostics bundles.
//!
//! Release binaries ship `strip = "symbols"` (a deliberate distribution
//! choice), so a bundle records **module-relative offsets**, never bare
//! runtime addresses. This module turns those offsets back into function
//! names and source lines by shelling out to the platform's `addr2line`.
//!
//! ## Why offsets, and why `addr2line`
//!
//! The binary is a PIE, so the same function sits at a different absolute
//! address on every run. Measured on the probe: three runs of one function gave
//! `0x55f2c3e2ff30`, `0x55c2ba837f30`, `0x55a814100f30`. An absolute address in
//! a bundle is therefore worthless once the process exits. The offset from the
//! module's load base is stable — the same function measured `0x14b00` on two
//! runs whose absolute addresses differed — and it addresses the same
//! instruction in the build artifact.
//!
//! `addr2line` is used because it reads `.debug_line`/`.debug_info` directly
//! and is present wherever a debugger is; no symbol-table parsing of our own.
//!
//! ## The matching build
//!
//! Resolution succeeds only against the build that PRODUCED the offsets, and
//! that build must carry line tables:
//!
//! ```text
//! cargo build --profile symbolized -p shadow-cli
//! shadow doctor symbols --bundle <incident dir> --binary target/symbolized/shadow
//! ```
//!
//! The shipped `release` binary has no `.debug_info` at all (verified), so
//! resolving against it yields `??` for every frame. That is reported as a
//! per-frame miss, not an error: a bundle from an unknown build is still
//! readable as offsets.
//!
//! ## Windows
//!
//! Two Windows-specific facts are handled here, both measured on a real PE32+
//! built with `rust-lld` rather than taken from documentation:
//!
//! 1. **The offset needs rebasing.** A bundle offset is `runtime - module_base`,
//!    i.e. an RVA; a PE's DWARF is keyed by VA (`ImageBase + RVA`). Feeding the
//!    RVA in yielded `??`, the VA yielded the function. [`crate::pe`] reads that
//!    `ImageBase` from the artifact's own header.
//! 2. **The tool may differ.** GNU `addr2line` DOES read PE/COFF+DWARF (this
//!    binutils lists `pei-x86-64`), so the same code path covers Windows-GNU
//!    builds. An `msvc` build carries no DWARF at all — its line tables are in
//!    the `.pdb` — so `llvm-symbolizer` is used when GNU `addr2line` is absent,
//!    because it is the tool that understands a PDB. An `msvc` artifact read by
//!    GNU `addr2line` reports every frame unresolved; that is the accurate
//!    answer, not a silent wrong symbol.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

/// One frame's resolution result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolizedFrame {
    /// The `module+0xoffset` coordinate as written in the bundle.
    pub coordinate: String,
    /// The resolved function name, when the build carries one.
    pub function: Option<String>,
    /// `file:line`, when the build carries line tables.
    pub location: Option<String>,
}

impl SymbolizedFrame {
    /// One display line: `coordinate  function at location`.
    #[must_use]
    pub fn render(&self) -> String {
        match (&self.function, &self.location) {
            (Some(function), Some(location)) => {
                format!("{}  {function} at {location}", self.coordinate)
            }
            (Some(function), None) => format!("{}  {function}", self.coordinate),
            (None, _) => format!(
                "{}  <unresolved: build has no symbols for this offset>",
                self.coordinate
            ),
        }
    }
}

/// One `module+0xoffset` pair parsed out of a rendered stack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Coordinate {
    /// The module path as it appeared in the bundle.
    pub module: String,
    /// The byte offset.
    pub offset: u64,
}

/// Extracts every `module+0xoffset` coordinate from a rendered stack block.
///
/// Deliberately a text scan: the bundle's stack section is human-facing text
/// (`crash.txt`), so the parser accepts exactly the shape [`super::hot_stack`]
/// writes and ignores everything else. A bundle written by an older build has
/// no coordinates and yields an empty list rather than an error.
#[must_use]
pub fn parse_coordinates(text: &str) -> Vec<Coordinate> {
    let mut found = Vec::new();
    for line in text.lines() {
        // Only frame rows carry coordinates; the header and the truncation
        // note do not, and neither do older bundles (bare addresses).
        let trimmed = line.trim_start();
        if !trimmed.starts_with('#') {
            continue;
        }
        if let Some(coordinate) = coordinate_in(line) {
            found.push(coordinate);
        }
    }
    found
}

/// The placeholder `ModuleSite` uses when the loader cannot name the module.
///
/// Such a frame has NO known module, so its offset is not a coordinate into
/// any artifact. Resolving it against the executable would silently produce a
/// WRONG name (measured: `<no module>+0x1000` resolved to an unrelated
/// function that happened to sit at that offset in the binary). These frames
/// are reported as unresolved with a reason instead.
pub const UNKNOWN_MODULE: &str = "<no module>";

/// Extracts one coordinate from a frame row.
///
/// `hot_stack::render` writes TWO shapes and both must be understood:
///
/// - symbolized build: `#0  name at file:line  [module+0xOFFSET]`
/// - stripped build:   `#0  module+0xOFFSET`  (no brackets)
///
/// The stripped shape is the one a shipped artifact produces, so missing it
/// would make the offline path useless exactly where it is needed.
fn coordinate_in(line: &str) -> Option<Coordinate> {
    // Prefer the bracketed segment (the symbolized shape), falling back to the
    // tail of the row (the offset-only shape).
    // Drop the `#N` frame-number prefix first: after `#` comes the row index
    // (`1`), then whitespace, then the content. Trimming whitespace alone
    // leaves the index glued to the module path, so the digits go too.
    let body = line
        .rsplit_once('#')
        .map_or(line, |(_, tail)| tail)
        .trim_start()
        .trim_start_matches(|c: char| c.is_ascii_digit())
        .trim_start();
    let candidate = match body.rfind('[') {
        Some(start) => body[start..].find(']').and_then(|relative_end| {
            let close = start + relative_end;
            (close > start + 1).then(|| &body[start + 1..close])
        }),
        None => Some(body),
    }?;
    let (module, offset) = candidate.rsplit_once("+0x")?;
    // `<no module>` contains a space, so the module is everything left of
    // `+0x`, trimmed — never a whitespace-split token.
    let module = module.trim();
    let offset = u64::from_str_radix(offset.trim(), 16).ok()?;
    Some(Coordinate {
        module: module.to_owned(),
        offset,
    })
}

/// The base name a bundle's module path shares with the local artifact.
///
/// Bundles record the path the loader reported, which is often relative
/// (`./target/symbolized/shadow`) or an absolute path from the machine that
/// produced it. Comparing base names is what lets a bundle travel between
/// machines.
#[must_use]
pub fn same_artifact(bundle_module: &str, candidate: &Path) -> bool {
    let bundle_name = Path::new(bundle_module)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned());
    let candidate_name = candidate
        .file_name()
        .map(|name| name.to_string_lossy().into_owned());
    match (bundle_name, candidate_name) {
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

/// Resolves one bundle offset against `binary` via a symbolizer.
///
/// ## The PE rebase, and why it is not optional
///
/// A bundle's offset is `runtime_address - module_base`; on Windows that is the
/// **RVA**. A PE artifact's DWARF/PDB records **VA**s, i.e. `ImageBase + RVA`
/// with `ImageBase` taken from the optional header — a constant baked into the
/// file, unrelated to where the loader put it. Measured on a real PE32+
/// (ImageBase `0x140000000`, `.text` at `0x140001000`):
///
/// | argument | result |
/// |---|---|
/// | `0x1000` (RVA) | `??` / `??:0` |
/// | `0x140001000` (VA) | `__rustc::rust_begin_unwind` at `tiny.rs:4` |
///
/// So a PE artifact's offset is rebased by its own `ImageBase` before the
/// symbolizer sees it. ELF needs no such step: its offsets are file offsets
/// already (measured: the same logic returned the right function on Linux).
#[must_use]
pub fn resolve_offset(binary: &Path, offset: u64) -> (Option<String>, Option<String>) {
    let argument = match image_base_of(binary) {
        Some(base) => base.saturating_add(offset),
        None => offset,
    };
    run_symbolizer(binary, argument)
}

/// The `ImageBase` a PE artifact records, or `None` for ELF (and for any file
/// whose header cannot be read).
///
/// Reading only the first 4 KiB: the DOS header, the NT signature, the file
/// header and the optional header all live there on every Windows image (the
/// measured artifact's `e_lfanew` is `0x40`, and even a large DOS stub keeps
/// `e_lfanew` far below 4 KiB).
#[must_use]
pub fn image_base_of(binary: &Path) -> Option<u64> {
    use std::io::Read as _;
    let mut file = std::fs::File::open(binary).ok()?;
    let mut head = vec![0u8; 4096];
    let read = file.read(&mut head).ok()?;
    head.truncate(read);
    crate::pe::image_base(&head)
}

/// Runs the platform symbolizer once and parses its two-line answer.
fn run_symbolizer(binary: &Path, address: u64) -> (Option<String>, Option<String>) {
    let Some(tool) = symbolizer() else {
        return (None, None);
    };
    let output = Command::new(tool)
        .arg("-e")
        .arg(binary)
        .arg("-f") // function name
        .arg("-C") // demangle
        .arg(format!("0x{address:x}"))
        .output();
    let Ok(output) = output else {
        return (None, None);
    };
    if !output.status.success() {
        return (None, None);
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut lines = text.lines();
    let function = lines.next().map(str::trim).filter(|line| *line != "??");
    let location = lines
        .next()
        .map(str::trim)
        .filter(|line| !line.is_empty() && *line != "??:0")
        // addr2line reports `path:line (discriminator N)` for some builds.
        .map(|line| match line.find(" (discriminator") {
            Some(index) => line[..index].to_owned(),
            None => line.to_owned(),
        });
    (
        function.map(str::to_owned),
        location.filter(|line| !line.is_empty()),
    )
}

/// The symbolizer this host can run.
///
/// ## Which tool, and why the order matters
///
/// GNU `addr2line` reads the DWARF that Rust's `windows-gnu` target embeds AND
/// the DWARF that ELF uses, so when it resolves the artifact there is nothing
/// more to choose: one code path covers Linux and Windows-GNU.
///
/// It CANNOT read a `.pdb` — measured: `addr2line -e probe.pdb` answers
/// `cannot get addresses from archive`. A `windows-msvc` build carries no DWARF
/// at all (its line tables live in the PDB), so such an artifact is only
/// resolvable through `llvm-symbolizer`, the tool LLVM-based Windows toolchains
/// ship. It is therefore the fallback rather than the second choice by taste.
///
/// ## The behaviour when the artifact cannot be resolved
///
/// When neither tool is present, or the present tool has no information for an
/// address, this returns no function and the frame renders
/// `<unresolved: build has no symbols for this offset>`. That is deliberate:
/// printing a symbol from a different artifact, or a nearest-neighbour symbol,
/// would be worse than admitting the gap.
fn symbolizer() -> Option<&'static str> {
    for candidate in ["addr2line", "llvm-symbolizer"] {
        // A PATH probe with `--version` (cheap, 0 exit for both tools).
        let ok = Command::new(candidate)
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        if ok {
            return Some(candidate);
        }
    }
    None
}

/// Resolves every coordinate in a rendered stack block.
///
/// `binary_override` lets an operator point at a specific artifact; otherwise
/// each coordinate's own module path is used when it resolves to a real file.
#[must_use]
pub fn symbolize_block(text: &str, binary_override: Option<&Path>) -> Vec<SymbolizedFrame> {
    parse_coordinates(text)
        .into_iter()
        .map(|coordinate| {
            // A frame whose module the loader could not name has no artifact
            // to resolve against; guessing one invents a wrong symbol.
            let candidate = if coordinate.module == UNKNOWN_MODULE {
                None
            } else {
                binary_override
                    .map(Path::to_path_buf)
                    .or_else(|| Some(PathBuf::from(&coordinate.module)))
            };
            let (function, location) = match candidate.as_deref() {
                Some(path) if path.exists() => resolve_offset(path, coordinate.offset),
                _ => (None, None),
            };
            SymbolizedFrame {
                coordinate: format!("{}+0x{:x}", coordinate.module, coordinate.offset),
                function,
                location,
            }
        })
        .collect()
}

/// Renders a symbolized block with a header naming the build used.
#[must_use]
pub fn render_symbolized(text: &str, binary_override: Option<&Path>) -> String {
    let frames = symbolize_block(text, binary_override);
    let mut out = String::new();
    let build = binary_override.map_or_else(
        || String::from("<per-frame module path>"),
        |path| path.display().to_string(),
    );
    let _ = writeln!(out, "symbolized against: {build}");
    if frames.is_empty() {
        let _ = writeln!(
            out,
            "  no `module+0xoffset` coordinates found — the bundle predates \
             module-relative offsets, or carries no stack section"
        );
        return out;
    }
    for frame in &frames {
        let _ = writeln!(out, "  {}", frame.render());
    }
    let unresolved = frames
        .iter()
        .filter(|frame| frame.function.is_none())
        .count();
    if unresolved > 0 {
        let _ = writeln!(
            out,
            "  ({unresolved}/{} frames unresolved — build without line tables \
             for those offsets, e.g. the stripped release artifact)",
            frames.len()
        );
    }
    out
}

#[cfg(test)]
#[allow(
    clippy::fn_to_numeric_cast_any,
    clippy::fn_to_numeric_cast,
    reason = "the tests need a function's own code address to feed the rebase and symbolizer paths; casting a fn item to usize is the only way to obtain one in stable Rust"
)]
mod tests {
    use super::*;

    /// A stack block exactly as `hot_stack` renders it.
    const BLOCK: &str = "hot thread stack (innermost first):
  #0  shadow_debug::hot_stack::unix::on_capture_signal at /src/hot_stack.rs:212  [/opt/shadow+0x1b9374]
  #1  /lib/x86_64-linux-gnu/libc.so.6+0x3fd70
  #2  <no module>+0x1000
  ... truncated at 64 frames
";

    #[test]
    fn test_parse_coordinates_reads_every_frame() {
        let coordinates = parse_coordinates(BLOCK);
        assert_eq!(coordinates.len(), 3, "one coordinate per frame line");
        assert_eq!(coordinates[0].module, "/opt/shadow");
        assert_eq!(coordinates[0].offset, 0x1b_9374);
        assert_eq!(coordinates[1].module, "/lib/x86_64-linux-gnu/libc.so.6");
        assert_eq!(coordinates[2].module, "<no module>");
        assert_eq!(coordinates[2].offset, 0x1000);
    }

    #[test]
    fn test_parse_coordinates_ignores_bundles_without_offsets() {
        // An older bundle recorded bare addresses: nothing to symbolize, and
        // that must read as "no coordinates", not as a parse failure.
        let old = "hot thread stack:\n  #0  0x55f2c3e2ff30\n  #1  0x55f2c3e30000\n";
        assert!(
            parse_coordinates(old).is_empty(),
            "bare addresses are not coordinates"
        );
    }

    #[test]
    fn test_parse_coordinates_survives_absent_stack_section() {
        assert!(parse_coordinates("").is_empty());
        assert!(parse_coordinates("alert: spin_suspected\ncpu_milli_pct: 100000").is_empty());
    }

    #[test]
    fn test_same_artifact_compares_base_names() {
        assert!(same_artifact(
            "/opt/shadow",
            Path::new("target/symbolized/shadow")
        ));
        assert!(same_artifact(
            "./target/symbolized/shadow",
            Path::new("/home/x/target/symbolized/shadow")
        ));
        assert!(!same_artifact(
            "/lib/x86_64-linux-gnu/libc.so.6",
            Path::new("target/symbolized/shadow")
        ));
    }

    #[test]
    fn test_render_symbolized_reports_unresolved_counts() {
        // A stripped artifact resolves nothing; the report must say so per
        // frame AND total it, so a reader never mistakes `??` for "no frames".
        let text = render_symbolized(BLOCK, Some(Path::new("/nonexistent/artifact")));
        assert!(text.contains("symbolized against: /nonexistent/artifact"));
        assert!(
            text.contains("3/3 frames unresolved"),
            "an unresolvable block must total the misses: {text}"
        );
        assert!(
            text.contains("<unresolved"),
            "each unresolved frame must say so inline: {text}"
        );
    }

    #[test]
    fn test_render_symbolized_explains_an_empty_bundle() {
        let text = render_symbolized("nothing here", None);
        assert!(
            text.contains("no `module+0xoffset` coordinates found"),
            "an offset-less bundle needs an explanation, not a blank report: {text}"
        );
    }

    #[test]
    fn test_unknown_module_is_never_resolved_against_the_executable() {
        // Measured defect: `<no module>+0x1000` resolved to `mi_stats_get_json_from`
        // because offset 0x1000 happens to be a real function in the binary.
        // A frame with no named module has NO artifact, so resolving it invents
        // a plausible, wrong answer — worse than saying "unresolved".
        let me = std::env::current_exe().expect("test binary path");
        let block = "hot stack:\n  #0  <no module>+0x1000\n";
        let frames = symbolize_block(block, Some(&me));
        assert_eq!(frames.len(), 1);
        assert!(
            frames[0].function.is_none(),
            "a module-less frame must not be resolved against the executable: {frames:?}"
        );
    }

    #[test]
    fn test_stripped_shape_without_brackets_is_parsed() {
        // The SHIPPED artifact's shape: no symbols, so `render` writes the
        // offset alone with no brackets. This is the shape the offline path
        // exists for, so it must parse.
        let block =
            "hot stack:\n  #0  ./target/release/shadow+0x1b9374\n  #1  /lib/libc.so.6+0x3fd70\n";
        let coordinates = parse_coordinates(block);
        assert_eq!(coordinates.len(), 2, "both stripped rows must parse");
        assert_eq!(coordinates[0].module, "./target/release/shadow");
        assert_eq!(coordinates[0].offset, 0x1b_9374);
        assert_eq!(coordinates[1].module, "/lib/libc.so.6");
    }

    /// Builds a real PE32+ artifact by invoking `rust-lld` on a COFF object.
    ///
    /// Returns `None` when this host cannot produce one (no Windows std, no
    /// `rust-lld`): the caller then SKIPS, which is honest — the alternative is
    /// a test that passes without ever touching a PE.
    /// Removes the probe directory at the end of the test.
    ///
    /// The probe builds real artifacts in the temp dir; without this every run
    /// leaves ~84 KiB behind. Measured: 55 accumulated directories, which on a
    /// 2 GiB tmpfs is how a disk ran out mid-session.
    struct ProbeDir(PathBuf);
    impl Drop for ProbeDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn build_pe_probe() -> Option<(PathBuf, ProbeDir)> {
        let rustlib_lld = std::env::var_os("SHADOW_PE_PROBE_LLD").map(PathBuf::from);
        let lld = rustlib_lld.or_else(|| {
            let output = Command::new("rustc")
                .arg("--print")
                .arg("sysroot")
                .output()
                .ok()?;
            let sysroot = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            let host = std::env::var("SHADOW_PE_PROBE_HOST")
                .unwrap_or_else(|_| "x86_64-unknown-linux-gnu".to_owned());
            let candidate = PathBuf::from(sysroot)
                .join("lib/rustlib")
                .join(host)
                .join("bin/rust-lld");
            candidate.exists().then_some(candidate)
        })?;
        let dir = std::env::temp_dir().join(format!("shadow-pe-probe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).ok()?;
        let source = dir.join("probe.rs");
        std::fs::write(
            &source,
            "#![no_std]\n#![no_main]\n#[panic_handler]\nfn ph(_: &core::panic::PanicInfo) -> ! { loop {} }\n\
             #[no_mangle]\npub extern \"C\" fn pe_probe_marker() -> i32 { 0x2a }\n\
             #[no_mangle]\npub extern \"C\" fn pe_probe_entry() -> i32 { pe_probe_marker() }\n",
        )
        .ok()?;
        let object = dir.join("probe.o");
        let target = std::env::var("SHADOW_PE_PROBE_TARGET")
            .unwrap_or_else(|_| "x86_64-pc-windows-gnu".to_owned());
        let status = Command::new("rustc")
            .arg("--target")
            .arg(&target)
            .arg("--crate-type")
            .arg("bin")
            .arg("--emit=obj")
            .arg("-C")
            .arg("debuginfo=2")
            .arg("-C")
            .arg("panic=abort")
            .arg("-o")
            .arg(&object)
            .arg(&source)
            .output()
            .ok()?;
        if !status.status.success() {
            return None;
        }
        let exe = dir.join("probe.exe");
        let linked = Command::new(&lld)
            .arg("-flavor")
            .arg("link")
            .arg("/entry:pe_probe_entry")
            .arg("/subsystem:console")
            .arg("/nodefaultlib")
            .arg("/debug")
            .arg(format!("/out:{}", exe.display()))
            .arg(&object)
            .output()
            .ok()?;
        if !linked.status.success() || !exe.exists() {
            return None;
        }
        let _ = object;
        let dir = ProbeDir(dir);
        Some((exe, dir))
    }

    #[test]
    fn test_pe_offset_needs_the_image_base_rebase() {
        // The measured contract: a bundle's Windows offset is an RVA, and a PE's
        // DWARF is keyed by VA. Feeding the RVA straight through yields `??`;
        // adding the artifact's own ImageBase yields the function. This test
        // fails if the rebase is removed, and it fails if the rebase is applied
        // twice — both directions are checked.
        let Some((exe, _guard)) = build_pe_probe() else {
            println!("SKIPPED: this host cannot build a PE probe (no rust-lld/COFF target)");
            return;
        };
        assert!(
            crate::pe::is_pe(&std::fs::read(&exe).expect("read pe")),
            "probe is a PE"
        );
        let base = image_base_of(&exe).expect("a PE carries an ImageBase");
        assert!(base > 0, "a PE ImageBase is populated: {base:#x}");

        // Find a real code RVA from the PE's symbol table via `nm` on the
        // artifact itself; fall back to the section start when nm is absent.
        let rva = pe_code_rva(&exe).expect("the probe has a .text RVA");

        let (raw_function, _) = run_symbolizer(&exe, rva);
        assert!(
            raw_function.is_none(),
            "the un-rebased RVA must NOT resolve (that is why the rebase exists): {raw_function:?}"
        );
        let (rebased_function, rebased_location) = resolve_offset(&exe, rva);
        assert!(
            rebased_function.is_some(),
            "the rebased offset must resolve: base={base:#x} rva={rva:#x}"
        );
        assert!(
            rebased_location.is_some(),
            "a line-tables-only build carries locations: {rebased_location:?}"
        );
    }

    /// The RVA of the artifact's first code byte, read from the PE headers.
    fn pe_code_rva(path: &Path) -> Option<u64> {
        let bytes = std::fs::read(path).ok()?;
        // Reuse the header walk: e_lfanew, then the section table is the only
        // extra step. Kept local to the test so the production parser stays
        // minimal (it needs only ImageBase).
        let e_lfanew = u32::from_le_bytes(bytes.get(0x3c..0x40)?.try_into().ok()?) as usize;
        let file_header = e_lfanew + 4;
        let sections = u16::from_le_bytes(
            bytes
                .get(file_header + 2..file_header + 4)?
                .try_into()
                .ok()?,
        );
        let size_of_optional = u16::from_le_bytes(
            bytes
                .get(file_header + 16..file_header + 18)?
                .try_into()
                .ok()?,
        );
        let mut section = file_header + 20 + usize::from(size_of_optional);
        for _ in 0..sections {
            let name = bytes.get(section..section + 8)?;
            let virtual_size =
                u32::from_le_bytes(bytes.get(section + 8..section + 12)?.try_into().ok()?);
            let virtual_address =
                u32::from_le_bytes(bytes.get(section + 12..section + 16)?.try_into().ok()?);
            if virtual_size > 0 && name.starts_with(b".text") {
                return Some(u64::from(virtual_address));
            }
            section += 40; // IMAGE_SECTION_HEADER is 40 bytes
        }
        None
    }

    #[test]
    fn test_elf_needs_no_rebase() {
        // The mirror of the test above: an ELF artifact reports no ImageBase, so
        // resolve_offset must pass the offset through untouched. Without this,
        // a careless refactor could rebase ELF addresses too and silently break
        // the Linux path that was verified end to end.
        let me = std::env::current_exe().expect("test binary path");
        assert_eq!(
            image_base_of(&me),
            None,
            "an ELF artifact carries no PE ImageBase"
        );
    }

    #[test]
    fn test_resolve_offset_against_a_real_binary() {
        // End-to-end against this very test binary: resolve a known function's
        // own address and require its name back. This is the assertion that
        // proves the addr2line handshake actually works, rather than merely
        // running.
        fn resolvable_marker() -> usize {
            resolvable_marker as *const () as usize
        }
        let site = crate::hot_stack::locate(resolvable_marker())
            .expect("a live code address has a module");
        // The module path a running binary reports is load-relative; the file
        // on disk is this test executable.
        let me = std::env::current_exe().expect("test binary path");
        let (function, _location) = resolve_offset(&me, site.offset as u64);
        let function = function.expect("the test binary keeps its symbols");
        assert!(
            function.contains("resolvable_marker"),
            "offset {:#x} must resolve to its own function, got {function}",
            site.offset
        );
    }
}
