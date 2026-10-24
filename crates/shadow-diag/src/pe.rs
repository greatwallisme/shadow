//! The minimal PE/COFF header reader the Windows symbolization path needs.
//!
//! ## Why this exists at all
//!
//! A diagnostics bundle records `module+0xOFFSET` where the offset is
//! `runtime_address - module_base` — on Windows that is the **RVA** (relative
//! virtual address), because `GetModuleHandleExW(FROM_ADDRESS)` returns the
//! module's load base.
//!
//! A PE file's DWARF (and its `.pdb`) records **VA**s, i.e. `ImageBase + RVA`,
//! where `ImageBase` is a number from the optional header, not the runtime load
//! address. Measured on a real PE32+ produced by `rust-lld` (ImageBase
//! `0x140000000`, `.text` at `0x140001000`):
//!
//! | address fed to `addr2line -e tiny.exe` | result |
//! |---|---|
//! | `0x1000` (the RVA) | `??` / `??:0` |
//! | `0x140001000` (the VA) | `__rustc::rust_begin_unwind` at `tiny.rs:4` |
//!
//! So the RVA in a bundle is NOT a valid argument for the symbolizer until the
//! image base from the artifact's own header is added back. That is the only
//! reason this module parses a PE header.
//!
//! ## Scope
//!
//! Only what is needed: `IMAGE_DOS_HEADER` → `IMAGE_NT_HEADERS` → the optional
//! header's `ImageBase`. No sections, no debug directory, no PDB handling — the
//! PDB is pointed at by the symbolizer, not by us. Every read is bounds-checked
//! and every failure returns `None`: a bundle from an unknown artifact must
//! degrade to "unresolved", never to a wrong address.

/// The DOS magic every PE file starts with (`MZ`).
const DOS_MAGIC: [u8; 2] = *b"MZ";
/// The NT signature that follows `IMAGE_DOS_HEADER::e_lfanew` (`PE\0\0`).
const NT_SIGNATURE: [u8; 4] = *b"PE\0\0";
/// `IMAGE_FILE_MACHINE_AMD64`.
const MACHINE_AMD64: u16 = 0x8664;
/// `IMAGE_FILE_MACHINE_ARM64`.
const MACHINE_ARM64: u16 = 0xaa64;
/// `IMAGE_FILE_MACHINE_I386`.
const MACHINE_I386: u16 = 0x014c;
/// `IMAGE_FILE_MACHINE_ARMNT` (32-bit ARM).
const MACHINE_ARMNT: u16 = 0x01c4;

/// Whether these bytes start like a PE image.
#[must_use]
pub fn is_pe(bytes: &[u8]) -> bool {
    bytes.len() >= 2 && bytes[0..2] == DOS_MAGIC
}

/// The image base recorded in a PE artifact's optional header.
///
/// Returns `None` for anything that is not a well-formed PE, and for a PE whose
/// header is truncated: callers must treat `None` as "do not rebase", which
/// keeps a malformed artifact from producing plausible-but-wrong symbols.
#[must_use]
pub fn image_base(bytes: &[u8]) -> Option<u64> {
    if !is_pe(bytes) {
        return None;
    }
    // IMAGE_DOS_HEADER::e_lfanew is a little-endian i32 at offset 0x3c: the
    // file offset of the NT headers.
    let e_lfanew = u32::from_le_bytes(read_array::<4>(bytes, 0x3c)?);
    let nt = usize::try_from(e_lfanew).ok()?;
    if bytes.get(nt..nt + 4)? != NT_SIGNATURE {
        return None;
    }
    // IMAGE_FILE_HEADER follows the signature: Machine(2) NumberOfSections(2)
    // TimeDateStamp(4) PointerToSymbolTable(4) NumberOfSymbols(4)
    // SizeOfOptionalHeader(2) Characteristics(2).
    let file_header = nt + 4;
    let size_of_optional = usize::from(u16::from_le_bytes(read_array::<2>(
        bytes,
        file_header + 16,
    )?));
    let optional = file_header + 20;
    // The optional header must actually be there before its magic is read.
    bytes.get(optional..optional + size_of_optional)?;
    let magic = u16::from_le_bytes(read_array::<2>(bytes, optional)?);
    match magic {
        // PE32 (0x10b): the base is a 4-byte field, widened as unsigned.
        0x010b => {
            let raw = u32::from_le_bytes(read_array::<4>(bytes, optional + 28)?);
            Some(u64::from(raw))
        }
        // PE32+ (0x20b): the base is an 8-byte field.
        0x020b => Some(u64::from_le_bytes(read_array::<8>(bytes, optional + 24)?)),
        // ROM images and unknown magics carry no usable base.
        _ => None,
    }
}

/// The machine word of a PE artifact, for diagnostics that explain why a
/// rebase did not happen.
#[must_use]
pub fn machine(bytes: &[u8]) -> Option<u16> {
    if !is_pe(bytes) {
        return None;
    }
    let e_lfanew = u32::from_le_bytes(read_array::<4>(bytes, 0x3c)?);
    let nt = usize::try_from(e_lfanew).ok()?;
    if bytes.get(nt..nt + 4)? != NT_SIGNATURE {
        return None;
    }
    Some(u16::from_le_bytes(read_array::<2>(bytes, nt + 4)?))
}

/// The machine word as a human name, when it is one this project builds.
#[must_use]
pub fn machine_name(machine: u16) -> Option<&'static str> {
    match machine {
        MACHINE_AMD64 => Some("x86_64"),
        MACHINE_ARM64 => Some("aarch64"),
        MACHINE_I386 => Some("i686"),
        MACHINE_ARMNT => Some("armv7"),
        _ => None,
    }
}

/// Reads `N` bytes at `offset`, or `None` when the slice is too short.
fn read_array<const N: usize>(bytes: &[u8], offset: usize) -> Option<[u8; N]> {
    let end = offset.checked_add(N)?;
    let slice = bytes.get(offset..end)?;
    let mut out = [0u8; N];
    out.copy_from_slice(slice);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a minimal, well-formed PE32+ header: DOS header, NT signature,
    /// file header, and an optional header carrying `IMAGE_BASE`.
    ///
    /// Constructed byte by byte rather than stored as a binary fixture because
    /// the whole point of the parser is byte layout — a fixture the test cannot
    /// read is no better than a magic number.
    fn pe32_plus(image_base: u64) -> Vec<u8> {
        // e_lfanew = 0x40 (the conventional value: right after the DOS stub).
        let mut bytes = vec![0u8; 0x40 + 4 + 20 + 240];
        bytes[0..2].copy_from_slice(&DOS_MAGIC);
        bytes[0x3c..0x40].copy_from_slice(&0x40u32.to_le_bytes());
        bytes[0x40..0x44].copy_from_slice(&NT_SIGNATURE);
        // IMAGE_FILE_HEADER at 0x44.
        bytes[0x44..0x46].copy_from_slice(&MACHINE_AMD64.to_le_bytes());
        bytes[0x44 + 16..0x44 + 18].copy_from_slice(&240u16.to_le_bytes()); // SizeOfOptionalHeader
        // Optional header at 0x58: PE32+ magic, ImageBase at +24.
        bytes[0x58..0x5a].copy_from_slice(&0x020bu16.to_le_bytes());
        bytes[0x58 + 24..0x58 + 32].copy_from_slice(&image_base.to_le_bytes());
        bytes
    }

    /// The same shape, but PE32 (magic 0x10b, 4-byte ImageBase at +28).
    fn pe32(image_base: u32) -> Vec<u8> {
        let mut bytes = vec![0u8; 0x40 + 4 + 20 + 224];
        bytes[0..2].copy_from_slice(&DOS_MAGIC);
        bytes[0x3c..0x40].copy_from_slice(&0x40u32.to_le_bytes());
        bytes[0x40..0x44].copy_from_slice(&NT_SIGNATURE);
        bytes[0x44..0x46].copy_from_slice(&MACHINE_I386.to_le_bytes());
        bytes[0x44 + 16..0x44 + 18].copy_from_slice(&224u16.to_le_bytes());
        bytes[0x58..0x5a].copy_from_slice(&0x010bu16.to_le_bytes());
        bytes[0x58 + 28..0x58 + 32].copy_from_slice(&image_base.to_le_bytes());
        bytes
    }

    #[test]
    fn test_image_base_reads_pe32_plus() {
        // The value measured on the real `rust-lld` artifact.
        let bytes = pe32_plus(0x1_4000_0000);
        assert!(is_pe(&bytes));
        assert_eq!(image_base(&bytes), Some(0x1_4000_0000));
        assert_eq!(machine(&bytes), Some(MACHINE_AMD64));
        assert_eq!(machine_name(MACHINE_AMD64), Some("x86_64"));
    }

    #[test]
    fn test_image_base_reads_pe32() {
        let bytes = pe32(0x0040_0000);
        assert_eq!(image_base(&bytes), Some(0x0040_0000));
        assert_eq!(machine(&bytes), Some(MACHINE_I386));
    }

    #[test]
    fn test_elf_and_garbage_yield_none() {
        // The ELF path must not be mistaken for a PE: the linux tests resolve
        // through the same function.
        let elf = b"\x7fELF\x02\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00";
        assert!(!is_pe(elf));
        assert_eq!(image_base(elf), None);
        assert_eq!(image_base(b""), None);
        assert_eq!(image_base(b"MZ"), None);
        assert_eq!(machine(b"not a pe at all"), None);
    }

    #[test]
    fn test_truncated_header_yields_none_not_a_wrong_base() {
        // A header cut off mid-ImageBase must not be read as some smaller
        // value: the caller would then rebase by the wrong amount and print a
        // confidently wrong symbol.
        let full = pe32_plus(0x1_4000_0000);
        for cut in [0x40, 0x44, 0x50, 0x5a, 0x60, 0x68] {
            assert_eq!(
                image_base(&full[..cut]),
                None,
                "a header truncated at {cut:#x} must not yield a base"
            );
        }
    }

    #[test]
    fn test_optional_header_beyond_the_file_yields_none() {
        // SizeOfOptionalHeader claims more than the file holds.
        let mut bytes = pe32_plus(0x1_4000_0000);
        bytes[0x44 + 16..0x44 + 18].copy_from_slice(&0xffffu16.to_le_bytes());
        assert_eq!(image_base(&bytes), None);
    }
}
