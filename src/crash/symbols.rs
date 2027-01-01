//! Pure-Rust symbol lookup against the zstd-compressed `.hexu_ui_sym` ELF section.
//!
//! When Linux release builds pack symbols with `scripts/hexu-ui-pack-symbols.ts`, uncompressed
//! `.symtab`/`.strtab` are stripped while demangled function ranges stay in `.hexu_ui_sym`
//! (non-ALLOC, so zero bytes are mapped at startup).

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

pub const SECTION_NAME: &[u8] = b".hexu_ui_sym";
pub const MAGIC: &[u8] = b"TPSYM1\0\0";
const MAX_COMPRESSED: u64 = 32 << 20;
const MAX_UNCOMPRESSED: u64 = 128 << 20;

#[derive(Debug, PartialEq, Eq)]
struct Entry {
    addr: u64,
    size: u64,
    name: String,
}

fn read_u16_le(buf: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes(buf.get(off..off + 2)?.try_into().ok()?))
}

fn read_u32_le(buf: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(buf.get(off..off + 4)?.try_into().ok()?))
}

fn read_u64_le(buf: &[u8], off: usize) -> Option<u64> {
    Some(u64::from_le_bytes(buf.get(off..off + 8)?.try_into().ok()?))
}

fn read_uvarint(buf: &[u8], pos: &mut usize) -> Option<u64> {
    let mut val = 0u64;
    let mut shift = 0u32;
    loop {
        let byte = *buf.get(*pos)?;
        *pos += 1;
        val |= u64::from(byte & 0x7f).checked_shl(shift)?;
        if byte & 0x80 == 0 {
            return Some(val);
        }
        shift += 7;
        if shift >= 64 {
            return None;
        }
    }
}

/// Reads the raw `.hexu_ui_sym` section bytes from a 64-bit little-endian ELF file without loading
/// the entire binary into memory.
fn read_elf_section(path: &Path, target: &[u8]) -> Option<Vec<u8>> {
    let mut file = File::open(path).ok()?;
    let mut ehdr = [0u8; 64];
    file.read_exact(&mut ehdr).ok()?;
    if &ehdr[0..4] != b"\x7fELF" || ehdr[4] != 2 || ehdr[5] != 1 {
        return None;
    }
    let e_shoff = read_u64_le(&ehdr, 40)?;
    let e_shentsize = usize::from(read_u16_le(&ehdr, 58)?);
    let e_shnum = usize::from(read_u16_le(&ehdr, 60)?);
    let e_shstrndx = usize::from(read_u16_le(&ehdr, 62)?);
    if e_shentsize < 64 || e_shnum == 0 || e_shstrndx >= e_shnum {
        return None;
    }
    let table_len = e_shentsize.checked_mul(e_shnum)?;
    let mut table = vec![0u8; table_len];
    file.seek(SeekFrom::Start(e_shoff)).ok()?;
    file.read_exact(&mut table).ok()?;

    let sh_entry = |idx: usize| -> Option<(u32, u64, u64)> {
        let base = idx.checked_mul(e_shentsize)?;
        let name_off = read_u32_le(&table, base)?;
        let sh_offset = read_u64_le(&table, base + 24)?;
        let sh_size = read_u64_le(&table, base + 32)?;
        Some((name_off, sh_offset, sh_size))
    };

    let (_, str_off, str_size) = sh_entry(e_shstrndx)?;
    if str_size > (1 << 20) {
        return None;
    }
    let mut shstrtab = vec![0u8; usize::try_from(str_size).ok()?];
    file.seek(SeekFrom::Start(str_off)).ok()?;
    file.read_exact(&mut shstrtab).ok()?;

    for idx in 0..e_shnum {
        let (name_off, sh_offset, sh_size) = sh_entry(idx)?;
        let start = usize::try_from(name_off).ok()?;
        let rest = shstrtab.get(start..)?;
        let end = rest.iter().position(|&b| b == 0)?;
        if &rest[..end] == target {
            if sh_size == 0 || sh_size > MAX_COMPRESSED {
                return None;
            }
            let mut data = vec![0u8; usize::try_from(sh_size).ok()?];
            file.seek(SeekFrom::Start(sh_offset)).ok()?;
            file.read_exact(&mut data).ok()?;
            return Some(data);
        }
    }
    None
}

fn decode_table(raw: &[u8]) -> Option<Vec<Entry>> {
    if raw.get(..MAGIC.len())? != MAGIC {
        return None;
    }
    let count = usize::try_from(read_u32_le(raw, MAGIC.len())?).ok()?;
    let mut pos = MAGIC.len() + 4;
    let mut addr = 0u64;
    let mut entries = Vec::with_capacity(count.min(200_000));
    for _ in 0..count {
        let delta = read_uvarint(raw, &mut pos)?;
        addr = addr.checked_add(delta)?;
        let size = read_uvarint(raw, &mut pos)?;
        let name_len = usize::try_from(read_uvarint(raw, &mut pos)?).ok()?;
        let name_bytes = raw.get(pos..pos.checked_add(name_len)?)?;
        pos += name_len;
        let name = String::from_utf8(name_bytes.to_vec()).ok()?;
        entries.push(Entry { addr, size, name });
    }
    Some(entries)
}

fn lookup(entries: &[Entry], offset: u64) -> Option<String> {
    let idx = entries.partition_point(|entry| entry.addr <= offset);
    let entry = entries.get(idx.checked_sub(1)?)?;
    if entry.size == 0 || offset < entry.addr.saturating_add(entry.size) {
        Some(entry.name.clone())
    } else {
        None
    }
}

fn decompress_zstd(compressed: &[u8]) -> Option<Vec<u8>> {
    let mut decoder = ruzstd::decoding::StreamingDecoder::new(compressed).ok()?;
    let mut out = Vec::new();
    io::Read::take(&mut decoder, MAX_UNCOMPRESSED)
        .read_to_end(&mut out)
        .ok()?;
    Some(out)
}

/// Resolves ELF virtual address offsets against `.hexu_ui_sym` inside `program`.
/// Returns `None` if the binary has no `.hexu_ui_sym` section (allowing fallback to `addr2line`).
pub fn resolve(program: &Path, offsets: &[u64]) -> Option<Vec<Option<String>>> {
    let compressed = read_elf_section(program, SECTION_NAME)?;
    let raw = decompress_zstd(&compressed)?;
    let entries = decode_table(&raw)?;
    Some(offsets.iter().map(|&offset| lookup(&entries, offset)).collect())
}

/// Returns the ASLR load bias of the main executable on Linux (0 for non-PIE).
#[cfg(target_os = "linux")]
pub fn self_load_bias() -> Option<u64> {
    unsafe extern "C" fn callback(
        info: *mut libc::dl_phdr_info,
        _size: usize,
        data: *mut libc::c_void,
    ) -> libc::c_int {
        // The first visited object is always the main executable.
        unsafe {
            *(data.cast::<Option<u64>>()) = Some((*info).dlpi_addr);
        }
        1
    }
    let mut out: Option<u64> = None;
    unsafe {
        libc::dl_iterate_phdr(Some(callback), (&raw mut out).cast());
    }
    out
}

#[cfg(not(target_os = "linux"))]
pub fn self_load_bias() -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_uvarint(out: &mut Vec<u8>, mut val: u64) {
        loop {
            let mut byte = (val & 0x7f) as u8;
            val >>= 7;
            if val != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if val == 0 {
                break;
            }
        }
    }

    fn encode_table(entries: &[(u64, u64, &str)]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        let mut prev = 0u64;
        for &(addr, size, name) in entries {
            write_uvarint(&mut out, addr - prev);
            prev = addr;
            write_uvarint(&mut out, size);
            write_uvarint(&mut out, name.len() as u64);
            out.extend_from_slice(name.as_bytes());
        }
        out
    }

    #[test]
    fn decodes_and_binary_searches_symbol_boundaries() {
        let raw = encode_table(&[
            (0x1000, 0x20, "hexu_ui::alpha"),
            (0x1040, 0x10, "hexu_ui::beta"),
            (0x2000, 0x0, "hexu_ui::unsized"),
        ]);
        let entries = decode_table(&raw).expect("valid table");
        assert_eq!(lookup(&entries, 0x0fff), None);
        assert_eq!(lookup(&entries, 0x1000).as_deref(), Some("hexu_ui::alpha"));
        assert_eq!(lookup(&entries, 0x101f).as_deref(), Some("hexu_ui::alpha"));
        assert_eq!(lookup(&entries, 0x1020), None);
        assert_eq!(lookup(&entries, 0x1045).as_deref(), Some("hexu_ui::beta"));
        assert_eq!(lookup(&entries, 0x2050).as_deref(), Some("hexu_ui::unsized"));
    }

    #[test]
    fn rejects_corrupt_or_truncated_tables() {
        assert!(decode_table(b"").is_none());
        assert!(decode_table(b"BADMAGIC\x00\x00\x00\x00").is_none());
        let raw = encode_table(&[(0x1000, 0x20, "hexu_ui::alpha")]);
        assert!(decode_table(&raw[..raw.len() - 1]).is_none());
    }

    #[test]
    fn reads_synthetic_elf64_hexu_ui_sym_section() {
        let dir = std::env::temp_dir().join(format!("hexu-ui-sym-test-{}", crate::browser::new_uuid_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("fake.elf");
        let shstrtab = b"\0.shstrtab\0.hexu_ui_sym\0";
        let payload = b"test-payload";
        let mut elf = vec![0u8; 64];
        elf[0..4].copy_from_slice(b"\x7fELF");
        elf[4] = 2; // ELF64
        elf[5] = 1; // little-endian
        let str_off = elf.len() as u64;
        elf.extend_from_slice(shstrtab);
        let pay_off = elf.len() as u64;
        elf.extend_from_slice(payload);
        let shoff = elf.len() as u64;
        // 3 section headers: NULL, .shstrtab, .hexu_ui_sym
        let mut sh = [0u8; 64 * 3];
        // section 1: .shstrtab
        sh[64..68].copy_from_slice(&1u32.to_le_bytes());
        sh[64 + 24..64 + 32].copy_from_slice(&str_off.to_le_bytes());
        sh[64 + 32..64 + 40].copy_from_slice(&(shstrtab.len() as u64).to_le_bytes());
        // section 2: .hexu_ui_sym
        sh[128..132].copy_from_slice(&11u32.to_le_bytes());
        sh[128 + 24..128 + 32].copy_from_slice(&pay_off.to_le_bytes());
        sh[128 + 32..128 + 40].copy_from_slice(&(payload.len() as u64).to_le_bytes());
        elf.extend_from_slice(&sh);
        elf[40..48].copy_from_slice(&shoff.to_le_bytes());
        elf[58..60].copy_from_slice(&64u16.to_le_bytes());
        elf[60..62].copy_from_slice(&3u16.to_le_bytes());
        elf[62..64].copy_from_slice(&1u16.to_le_bytes());
        std::fs::write(&path, elf).unwrap();
        assert_eq!(read_elf_section(&path, SECTION_NAME).as_deref(), Some(payload.as_slice()));
        assert_eq!(read_elf_section(&path, b".missing"), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reports_self_load_bias_on_linux() {
        assert!(self_load_bias().is_some());
    }
}
