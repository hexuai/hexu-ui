//! Pure-Rust Win32 `.res` resource builder for `hexu-ui-windows-x64.exe`.
//!
//! Emits a standard 32-bit Windows resource file containing:
//! - `RT_ICON` (3) and `RT_GROUP_ICON` (14) with PNG-compressed multi-resolution icons
//!   (`16x16` through `256x256`, supported natively by Windows Vista and newer).
//! - `RT_VERSION` (16) with `VS_FIXEDFILEINFO`, `StringFileInfo` (`040904B0`), and `VarFileInfo`.
//! - `RT_MANIFEST` (24) with `asInvoker` UAC, Windows 10/11 compatibility, `PerMonitorV2` DPI
//!   awareness, and `longPathAware`.

pub const RT_ICON: u16 = 3;
pub const RT_GROUP_ICON: u16 = 14;
pub const RT_VERSION: u16 = 16;
pub const RT_MANIFEST: u16 = 24;

pub const ICON_SIZES: [u32; 6] = [16, 32, 48, 64, 128, 256];

const LANG_EN_US: u16 = 0x0409;
const CODEPAGE_UNICODE: u16 = 0x04B0;

const MEM_ICON: u16 = 0x1010;
const MEM_GROUP_ICON: u16 = 0x1030;
const MEM_VERSION: u16 = 0x0030;
const MEM_MANIFEST: u16 = 0x0030;

const VS_FFI_SIGNATURE: u32 = 0xFEEF_04BD;
const VS_FFI_STRUCVERSION: u32 = 0x0001_0000;
const VS_FFI_FILEFLAGSMASK: u32 = 0x0000_003F;
const VOS_NT_WINDOWS32: u32 = 0x0004_0004;
const VFT_APP: u32 = 0x0000_0001;

const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

/// Metadata embedded in `VS_VERSION_INFO` and the application manifest.
#[derive(Clone, Copy, Debug)]
pub struct VersionMeta<'a> {
    pub version: &'a str,
    pub company_name: &'a str,
    pub product_name: &'a str,
    pub file_description: &'a str,
    pub internal_name: &'a str,
    pub original_filename: &'a str,
}

impl<'a> VersionMeta<'a> {
    pub const fn hexu_ui(version: &'a str) -> Self {
        Self {
            version,
            company_name: "hexu",
            product_name: "hexu",
            file_description: "hexu Desktop UI",
            internal_name: "hexu-ui",
            original_filename: "hexu-ui-windows-x64.exe",
        }
    }
}

/// Parses up to four numeric components (`major.minor.patch.build`) from a version string such as
/// `0.23.0` or `0.23.0-hexu-9`.
pub fn parse_version_quad(version: &str) -> [u16; 4] {
    let core = version.split(['-', '+']).next().unwrap_or(version);
    let mut quad = [0u16; 4];
    for (slot, part) in quad.iter_mut().zip(core.split('.')) {
        *slot = part.parse::<u16>().unwrap_or(0);
    }
    quad
}

/// Extracts `(width, height)` from a PNG IHDR chunk and checks that the image fits in a Win32 icon.
pub fn parse_png_dimensions(png: &[u8]) -> Result<(u32, u32), String> {
    if png.len() < 24 || &png[..8] != PNG_MAGIC || &png[12..16] != b"IHDR" {
        return Err("icon payload is not a valid PNG".into());
    }
    let width = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
    let height = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
    if width == 0 || height == 0 || width > 256 || height > 256 {
        return Err(format!("PNG icon dimensions {width}x{height} out of range 1..=256"));
    }
    Ok((width, height))
}

/// Builds a complete 32-bit Win32 `.res` file for `hexu-ui.exe`.
pub fn build_res(icons: &[&[u8]], meta: &VersionMeta<'_>) -> Result<Vec<u8>, String> {
    if icons.is_empty() {
        return Err("at least one PNG icon is required".into());
    }
    if icons.len() > u16::MAX as usize {
        return Err("too many icon entries".into());
    }

    let mut dimensions = Vec::with_capacity(icons.len());
    for png in icons {
        dimensions.push(parse_png_dimensions(png)?);
    }

    let mut res = Vec::with_capacity(
        icons.iter().map(|bytes| bytes.len() + 64).sum::<usize>() + 2048,
    );

    // 32-byte empty resource header identifying a 32-bit Win32 `.res` file.
    write_resource(&mut res, 0, 0, 0, 0, &[]);

    for (index, png) in icons.iter().enumerate() {
        let icon_id = (index + 1) as u16;
        write_resource(&mut res, RT_ICON, icon_id, MEM_ICON, LANG_EN_US, png);
    }

    let group_icon = build_group_icon(icons, &dimensions);
    write_resource(&mut res, RT_GROUP_ICON, 1, MEM_GROUP_ICON, LANG_EN_US, &group_icon);

    let version_info = build_version_info(meta);
    write_resource(&mut res, RT_VERSION, 1, MEM_VERSION, LANG_EN_US, &version_info);

    let manifest = build_manifest(meta);
    write_resource(&mut res, RT_MANIFEST, 1, MEM_MANIFEST, LANG_EN_US, manifest.as_bytes());

    Ok(res)
}

fn write_resource(
    out: &mut Vec<u8>,
    type_id: u16,
    name_id: u16,
    memory_flags: u16,
    language_id: u16,
    data: &[u8],
) {
    let data_size = u32::try_from(data.len()).expect("resource payload fits in u32");
    let header_size: u32 = 32;
    out.extend_from_slice(&data_size.to_le_bytes());
    out.extend_from_slice(&header_size.to_le_bytes());
    // Numeric TYPE ordinal: 0xFFFF followed by type_id.
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&type_id.to_le_bytes());
    // Numeric NAME ordinal: 0xFFFF followed by name_id.
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&name_id.to_le_bytes());
    // DataVersion (4), MemoryFlags (2), LanguageId (2), Version (4), Characteristics (4).
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&memory_flags.to_le_bytes());
    out.extend_from_slice(&language_id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(data);
    pad_dword(out);
}

fn build_group_icon(icons: &[&[u8]], dimensions: &[(u32, u32)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(6 + icons.len() * 14);
    // GRPICONDIR: idReserved (0), idType (1 = ICON), idCount.
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&(icons.len() as u16).to_le_bytes());
    // Packed 14-byte GRPICONDIRENTRY records.
    for (index, (png, &(width, height))) in icons.iter().zip(dimensions).enumerate() {
        let b_width = if width >= 256 { 0 } else { width as u8 };
        let b_height = if height >= 256 { 0 } else { height as u8 };
        let bytes_in_res = u32::try_from(png.len()).expect("icon PNG fits in u32");
        let n_id = (index + 1) as u16;
        out.push(b_width);
        out.push(b_height);
        out.push(0); // bColorCount (0 for >= 8bpp)
        out.push(0); // bReserved
        out.extend_from_slice(&1u16.to_le_bytes()); // wPlanes
        out.extend_from_slice(&32u16.to_le_bytes()); // wBitCount
        out.extend_from_slice(&bytes_in_res.to_le_bytes());
        out.extend_from_slice(&n_id.to_le_bytes());
    }
    out
}

fn build_version_info(meta: &VersionMeta<'_>) -> Vec<u8> {
    let [major, minor, patch, build] = parse_version_quad(meta.version);
    let version_ms = (u32::from(major) << 16) | u32::from(minor);
    let version_ls = (u32::from(patch) << 16) | u32::from(build);

    let mut fixed = Vec::with_capacity(52);
    for field in [
        VS_FFI_SIGNATURE,
        VS_FFI_STRUCVERSION,
        version_ms,
        version_ls,
        version_ms,
        version_ls,
        VS_FFI_FILEFLAGSMASK,
        0, // dwFileFlags
        VOS_NT_WINDOWS32,
        VFT_APP,
        0, // dwFileSubtype
        0, // dwFileDateMS
        0, // dwFileDateLS
    ] {
        fixed.extend_from_slice(&field.to_le_bytes());
    }

    let strings = [
        ("CompanyName", meta.company_name),
        ("FileDescription", meta.file_description),
        ("FileVersion", meta.version),
        ("InternalName", meta.internal_name),
        ("OriginalFilename", meta.original_filename),
        ("ProductName", meta.product_name),
        ("ProductVersion", meta.version),
    ];

    let mut string_table = Vec::new();
    write_version_block(&mut string_table, "040904B0", 1, 0, &[], |buf| {
        for (key, value) in strings {
            pad_dword(buf);
            let value_utf16 = encode_utf16_nul(value);
            let value_words = u16::try_from(value_utf16.len() / 2).expect("string value fits");
            write_version_block(buf, key, 1, value_words, &value_utf16, |_| {});
        }
    });

    let mut string_file_info = Vec::new();
    write_version_block(&mut string_file_info, "StringFileInfo", 1, 0, &[], |buf| {
        buf.extend_from_slice(&string_table);
    });

    let mut translation = Vec::with_capacity(4);
    translation.extend_from_slice(&LANG_EN_US.to_le_bytes());
    translation.extend_from_slice(&CODEPAGE_UNICODE.to_le_bytes());

    let mut var_file_info = Vec::new();
    write_version_block(&mut var_file_info, "VarFileInfo", 1, 0, &[], |buf| {
        write_version_block(buf, "Translation", 0, 4, &translation, |_| {});
    });

    let mut root = Vec::new();
    write_version_block(&mut root, "VS_VERSION_INFO", 0, 52, &fixed, |buf| {
        buf.extend_from_slice(&string_file_info);
        pad_dword(buf);
        buf.extend_from_slice(&var_file_info);
    });
    root
}

fn write_version_block(
    out: &mut Vec<u8>,
    key: &str,
    w_type: u16,
    w_value_length: u16,
    value: &[u8],
    children: impl FnOnce(&mut Vec<u8>),
) {
    let start = out.len();
    out.extend_from_slice(&0u16.to_le_bytes()); // wLength placeholder
    out.extend_from_slice(&w_value_length.to_le_bytes());
    out.extend_from_slice(&w_type.to_le_bytes());
    out.extend_from_slice(&encode_utf16_nul(key));
    pad_dword(out);
    if !value.is_empty() {
        out.extend_from_slice(value);
        pad_dword(out);
    }
    let before_children = out.len();
    children(out);
    // If there are no children and no value padding was needed after a string value, keep exact end
    // of the string value so sibling padding stays outside wLength.
    if out.len() == before_children && !value.is_empty() && w_type == 1 {
        let unpadded = start
            + 6
            + encode_utf16_nul(key).len()
            + align_up(6 + encode_utf16_nul(key).len())
            + value.len();
        out.truncate(unpadded);
    }
    let length = u16::try_from(out.len() - start).expect("version block fits in u16");
    out[start..start + 2].copy_from_slice(&length.to_le_bytes());
}

fn build_manifest(meta: &VersionMeta<'_>) -> String {
    let [major, minor, patch, build] = parse_version_quad(meta.version);
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity type="win32" name="ai.hexu.app" version="{major}.{minor}.{patch}.{build}" processorArchitecture="*"/>
  <description>{}</description>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}}"/>
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
    </windowsSettings>
  </application>
</assembly>
"#,
        meta.file_description
    )
}

fn encode_utf16_nul(text: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity((text.len() + 1) * 2);
    for unit in text.encode_utf16().chain(std::iter::once(0)) {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

fn align_up(len: usize) -> usize {
    (4 - (len % 4)) % 4
}

fn pad_dword(out: &mut Vec<u8>) {
    let pad = align_up(out.len());
    out.resize(out.len() + pad, 0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    #[derive(Debug)]
    struct ParsedResource<'a> {
        type_id: u16,
        name_id: u16,
        memory_flags: u16,
        language_id: u16,
        data: &'a [u8],
    }

    #[derive(Debug, PartialEq, Eq)]
    struct GroupIconEntry {
        width: u32,
        height: u32,
        planes: u16,
        bit_count: u16,
        bytes_in_res: u32,
        id: u16,
    }

    #[derive(Debug)]
    struct ParsedVersionInfo {
        file_version: [u16; 4],
        product_version: [u16; 4],
        file_os: u32,
        file_type: u32,
        strings: BTreeMap<String, String>,
        translation: (u16, u16),
    }

    fn read_u16(bytes: &[u8], offset: usize) -> Result<u16, String> {
        let slice = bytes.get(offset..offset + 2).ok_or("unexpected EOF reading u16")?;
        Ok(u16::from_le_bytes([slice[0], slice[1]]))
    }

    fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, String> {
        let slice = bytes.get(offset..offset + 4).ok_or("unexpected EOF reading u32")?;
        Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
    }

    fn parse_res(bytes: &[u8]) -> Result<Vec<ParsedResource<'_>>, String> {
        if bytes.len() < 32 {
            return Err("file too short for 32-bit .res signature".into());
        }
        let mut cursor = 0;
        let mut entries = Vec::new();
        while cursor < bytes.len() {
            if cursor % 4 != 0 {
                return Err(format!("misaligned resource header at {cursor}"));
            }
            let data_size = read_u32(bytes, cursor)? as usize;
            let header_size = read_u32(bytes, cursor + 4)? as usize;
            if header_size != 32 {
                return Err(format!("unexpected header size {header_size} at {cursor}"));
            }
            if read_u16(bytes, cursor + 8)? != 0xFFFF || read_u16(bytes, cursor + 12)? != 0xFFFF {
                return Err(format!("expected numeric TYPE/NAME ordinals at {cursor}"));
            }
            let type_id = read_u16(bytes, cursor + 10)?;
            let name_id = read_u16(bytes, cursor + 14)?;
            let memory_flags = read_u16(bytes, cursor + 20)?;
            let language_id = read_u16(bytes, cursor + 22)?;
            let data_start = cursor + header_size;
            let data_end = data_start + data_size;
            let data = bytes.get(data_start..data_end).ok_or("resource payload truncated")?;
            entries.push(ParsedResource {
                type_id,
                name_id,
                memory_flags,
                language_id,
                data,
            });
            cursor = data_end + align_up(data_end);
        }
        let first = entries.first().ok_or("missing leading empty header")?;
        if first.type_id != 0 || first.name_id != 0 || !first.data.is_empty() {
            return Err("invalid 32-bit .res leading null header".into());
        }
        Ok(entries.into_iter().skip(1).collect())
    }

    fn parse_group_icon(data: &[u8]) -> Result<Vec<GroupIconEntry>, String> {
        if data.len() < 6 {
            return Err("GRPICONDIR truncated".into());
        }
        if read_u16(data, 0)? != 0 || read_u16(data, 2)? != 1 {
            return Err("invalid GRPICONDIR header".into());
        }
        let count = usize::from(read_u16(data, 4)?);
        if data.len() != 6 + count * 14 {
            return Err(format!("unexpected GRPICONDIR size {}", data.len()));
        }
        let mut entries = Vec::with_capacity(count);
        for index in 0..count {
            let base = 6 + index * 14;
            let width = if data[base] == 0 { 256 } else { u32::from(data[base]) };
            let height = if data[base + 1] == 0 { 256 } else { u32::from(data[base + 1]) };
            entries.push(GroupIconEntry {
                width,
                height,
                planes: read_u16(data, base + 4)?,
                bit_count: read_u16(data, base + 6)?,
                bytes_in_res: read_u32(data, base + 8)?,
                id: read_u16(data, base + 12)?,
            });
        }
        Ok(entries)
    }

    fn read_utf16_nul(bytes: &[u8], offset: usize) -> Result<(String, usize), String> {
        let mut units = Vec::new();
        let mut pos = offset;
        loop {
            let unit = read_u16(bytes, pos)?;
            pos += 2;
            if unit == 0 {
                break;
            }
            units.push(unit);
        }
        let text = String::from_utf16(&units).map_err(|_| "invalid UTF-16 string")?;
        Ok((text, pos))
    }

    fn parse_version_info(data: &[u8]) -> Result<ParsedVersionInfo, String> {
        let total_len = usize::from(read_u16(data, 0)?);
        let value_len = usize::from(read_u16(data, 2)?);
        let w_type = read_u16(data, 4)?;
        if total_len != data.len() || value_len != 52 || w_type != 0 {
            return Err("invalid VS_VERSIONINFO header".into());
        }
        let (key, pos) = read_utf16_nul(data, 6)?;
        if key != "VS_VERSION_INFO" {
            return Err(format!("unexpected root key {key:?}"));
        }
        let fixed_at = pos + align_up(pos);
        if read_u32(data, fixed_at)? != VS_FFI_SIGNATURE {
            return Err("invalid VS_FIXEDFILEINFO signature".into());
        }
        let fv_ms = read_u32(data, fixed_at + 8)?;
        let fv_ls = read_u32(data, fixed_at + 12)?;
        let pv_ms = read_u32(data, fixed_at + 16)?;
        let pv_ls = read_u32(data, fixed_at + 20)?;
        let file_os = read_u32(data, fixed_at + 32)?;
        let file_type = read_u32(data, fixed_at + 36)?;

        let mut cursor = fixed_at + value_len;
        cursor += align_up(cursor);
        let mut strings = BTreeMap::new();
        let mut translation = None;

        while cursor < total_len {
            let block_len = usize::from(read_u16(data, cursor)?);
            let block_end = cursor + block_len;
            let (child_key, child_pos) = read_utf16_nul(data, cursor + 6)?;
            let mut sub = child_pos + align_up(child_pos);
            match child_key.as_str() {
                "StringFileInfo" => {
                    let table_len = usize::from(read_u16(data, sub)?);
                    let table_end = sub + table_len;
                    let (table_key, table_pos) = read_utf16_nul(data, sub + 6)?;
                    if table_key != "040904B0" {
                        return Err(format!("unexpected StringTable key {table_key:?}"));
                    }
                    let mut entry = table_pos + align_up(table_pos);
                    while entry < table_end {
                        let entry_len = usize::from(read_u16(data, entry)?);
                        let entry_val_words = usize::from(read_u16(data, entry + 2)?);
                        let entry_type = read_u16(data, entry + 4)?;
                        if entry_type != 1 {
                            return Err("expected text String entry".into());
                        }
                        let (k, k_end) = read_utf16_nul(data, entry + 6)?;
                        let v_start = k_end + align_up(k_end);
                        let (v, v_end) = read_utf16_nul(data, v_start)?;
                        if (v_end - v_start) / 2 != entry_val_words {
                            return Err(format!("String {k:?} wValueLength mismatch"));
                        }
                        strings.insert(k, v);
                        entry += entry_len;
                        entry += align_up(entry);
                    }
                }
                "VarFileInfo" => {
                    while sub < block_end {
                        let var_len = usize::from(read_u16(data, sub)?);
                        let var_val_bytes = usize::from(read_u16(data, sub + 2)?);
                        let var_type = read_u16(data, sub + 4)?;
                        let (k, k_end) = read_utf16_nul(data, sub + 6)?;
                        if k == "Translation" {
                            if var_type != 0 || var_val_bytes != 4 {
                                return Err("invalid Translation Var header".into());
                            }
                            let val_at = k_end + align_up(k_end);
                            translation = Some((read_u16(data, val_at)?, read_u16(data, val_at + 2)?));
                        }
                        sub += var_len;
                        sub += align_up(sub);
                    }
                }
                other => return Err(format!("unexpected child block {other:?}")),
            }
            cursor = block_end + align_up(block_end);
        }

        Ok(ParsedVersionInfo {
            file_version: [(fv_ms >> 16) as u16, fv_ms as u16, (fv_ls >> 16) as u16, fv_ls as u16],
            product_version: [(pv_ms >> 16) as u16, pv_ms as u16, (pv_ls >> 16) as u16, pv_ls as u16],
            file_os,
            file_type,
            strings,
            translation: translation.ok_or("missing VarFileInfo Translation")?,
        })
    }

    fn load_repo_icons() -> Vec<Vec<u8>> {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/icons");
        ICON_SIZES
            .iter()
            .map(|size| std::fs::read(root.join(format!("{size}x{size}/hexu.png"))).expect("icon PNG exists"))
            .collect()
    }

    #[test]
    fn builds_valid_windows_res_with_icons_version_and_manifest() {
        let icon_files = load_repo_icons();
        let icon_slices: Vec<&[u8]> = icon_files.iter().map(Vec::as_slice).collect();
        let version = env!("CARGO_PKG_VERSION");
        let meta = VersionMeta::hexu_ui(version);

        let res_bytes = build_res(&icon_slices, &meta).expect("build .res");
        let resources = parse_res(&res_bytes).expect("parse .res");

        // 6 RT_ICON + 1 RT_GROUP_ICON + 1 RT_VERSION + 1 RT_MANIFEST.
        assert_eq!(resources.len(), ICON_SIZES.len() + 3);
        for resource in &resources {
            assert_eq!(resource.language_id, LANG_EN_US);
        }

        let icons: Vec<&ParsedResource<'_>> =
            resources.iter().filter(|r| r.type_id == RT_ICON).collect();
        assert_eq!(icons.len(), ICON_SIZES.len());
        for (index, (icon, expected_png)) in icons.iter().zip(&icon_files).enumerate() {
            assert_eq!(icon.name_id, (index + 1) as u16);
            assert_eq!(icon.memory_flags, MEM_ICON);
            assert_eq!(icon.data, expected_png.as_slice());
        }

        let group_res = resources
            .iter()
            .find(|r| r.type_id == RT_GROUP_ICON && r.name_id == 1)
            .expect("RT_GROUP_ICON present");
        let group = parse_group_icon(group_res.data).expect("parse RT_GROUP_ICON");
        assert_eq!(group.len(), ICON_SIZES.len());
        for (index, (entry, &size)) in group.iter().zip(&ICON_SIZES).enumerate() {
            assert_eq!(
                *entry,
                GroupIconEntry {
                    width: size,
                    height: size,
                    planes: 1,
                    bit_count: 32,
                    bytes_in_res: icon_files[index].len() as u32,
                    id: (index + 1) as u16,
                }
            );
        }

        let version_res = resources
            .iter()
            .find(|r| r.type_id == RT_VERSION && r.name_id == 1)
            .expect("RT_VERSION present");
        let parsed_version = parse_version_info(version_res.data).expect("parse RT_VERSION");
        let expected_quad = parse_version_quad(version);
        assert_eq!(parsed_version.file_version, expected_quad);
        assert_eq!(parsed_version.product_version, expected_quad);
        assert_eq!(parsed_version.file_os, VOS_NT_WINDOWS32);
        assert_eq!(parsed_version.file_type, VFT_APP);
        assert_eq!(parsed_version.translation, (LANG_EN_US, CODEPAGE_UNICODE));
        assert_eq!(parsed_version.strings.get("ProductName").map(String::as_str), Some("hexu"));
        assert_eq!(
            parsed_version.strings.get("FileDescription").map(String::as_str),
            Some("hexu Desktop UI")
        );
        assert_eq!(
            parsed_version.strings.get("OriginalFilename").map(String::as_str),
            Some("hexu-ui-windows-x64.exe")
        );
        assert_eq!(parsed_version.strings.get("FileVersion").map(String::as_str), Some(version));
        assert_eq!(parsed_version.strings.get("ProductVersion").map(String::as_str), Some(version));

        let manifest_res = resources
            .iter()
            .find(|r| r.type_id == RT_MANIFEST && r.name_id == 1)
            .expect("RT_MANIFEST present");
        let manifest = std::str::from_utf8(manifest_res.data).expect("UTF-8 manifest");
        let quad_text = format!(
            "{}.{}.{}.{}",
            expected_quad[0], expected_quad[1], expected_quad[2], expected_quad[3]
        );
        assert!(manifest.contains(&format!("version=\"{quad_text}\"")));
        assert!(manifest.contains("level=\"asInvoker\""));
        assert!(manifest.contains(">PerMonitorV2<"));
        assert!(manifest.contains(">true/pm<"));
        assert!(manifest.contains("<longPathAware"));
        assert!(manifest.contains("{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"));
    }

    #[test]
    fn parses_version_quads_and_rejects_corrupt_inputs() {
        assert_eq!(parse_version_quad("0.23.0"), [0, 23, 0, 0]);
        assert_eq!(parse_version_quad("1.2.3.4"), [1, 2, 3, 4]);
        assert_eq!(parse_version_quad("0.23.0-hexu-9"), [0, 23, 0, 0]);

        assert!(build_res(&[], &VersionMeta::hexu_ui("0.23.0")).is_err());
        assert!(build_res(&[b"not a png"], &VersionMeta::hexu_ui("0.23.0")).is_err());

        // Planted fault check: corrupting the leading header or VS_FIXEDFILEINFO signature fails parsing.
        let icon_files = load_repo_icons();
        let icon_slices: Vec<&[u8]> = icon_files.iter().map(Vec::as_slice).collect();
        let mut corrupt_header = build_res(&icon_slices, &VersionMeta::hexu_ui("0.23.0")).unwrap();
        corrupt_header[4] = 0;
        assert!(parse_res(&corrupt_header).is_err());

        let mut corrupt_version = build_version_info(&VersionMeta::hexu_ui("0.23.0"));
        corrupt_version[40] ^= 0xFF;
        assert!(parse_version_info(&corrupt_version).is_err());
    }
}
