#![forbid(unsafe_code)]

//! Construction of a bounded PE32 analysis image from stable executable-section observations.

use goblin::pe::{PE, header::COFF_MACHINE_X86, section_table::IMAGE_SCN_MEM_EXECUTE};
use serde::Serialize;
use sha2::{Digest, Sha256};

const MAX_IMAGE_BYTES: usize = 256 * 1024 * 1024;
const READ_CHUNK_BYTES: usize = 64 * 1024;

/// Identifies the file and process address ranges copied into an analysis image.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ExecutableSection {
    /// PE section name as stored in the image.
    pub name: String,
    /// Relative virtual address of the section.
    pub rva: u32,
    /// Offset in the disk-format artifact.
    pub file_offset: u32,
    /// Number of bytes observed and copied.
    pub size: u32,
}

/// A disk-layout PE containing two matching observations of executable code.
pub(super) struct CapturedCode {
    /// The PE artifact bytes.
    pub bytes: Vec<u8>,
    /// SHA-256 of the unmodified disk image.
    pub source_sha256: String,
    /// SHA-256 of the resulting analysis artifact.
    pub artifact_sha256: String,
    /// Ranges copied from the owning process.
    pub sections: Vec<ExecutableSection>,
}

/// Construct an analysis artifact without publishing files or modifying the process.
///
/// - `disk`: Original PE file in disk layout.
/// - `loaded_base`: Actual mapped image base.
/// - `mapped_size`: Size of the mapped image obtained from module enumeration.
/// - `read`: Complete process-memory reader, called twice per executable section.
///
/// Returns the artifact and section metadata, or a bounded validation error.
pub(super) fn capture_code<F>(
    disk: &[u8],
    loaded_base: usize,
    mapped_size: usize,
    mut read: F,
) -> Result<CapturedCode, String>
where
    F: FnMut(usize, usize) -> Result<Vec<u8>, String>,
{
    if disk.len() > MAX_IMAGE_BYTES || mapped_size == 0 || mapped_size > MAX_IMAGE_BYTES {
        return Err("PE image exceeds capture limits".into());
    }
    let pe = PE::parse(disk).map_err(|e| format!("invalid disk PE: {e}"))?;
    if pe.is_64 || pe.header.coff_header.machine != COFF_MACHINE_X86 {
        return Err("capture requires a 32-bit x86 PE image".into());
    }
    let base = u32::try_from(loaded_base).map_err(|_| "loaded base exceeds PE32 address space")?;
    let optional = pe
        .header
        .optional_header
        .ok_or("missing PE optional header")?;
    let image_size = optional.windows_fields.size_of_image as usize;
    if image_size == 0 || image_size > mapped_size {
        return Err("disk PE image size does not match the mapped module".into());
    }
    let headers_size = optional.windows_fields.size_of_headers as usize;
    let image_base_offset = (pe.header.dos_header.pe_pointer as usize)
        .checked_add(24 + 28)
        .ok_or("PE header offset overflow")?;
    if image_base_offset
        .checked_add(4)
        .is_none_or(|end| end > disk.len() || end > headers_size)
    {
        return Err("PE image base lies outside file headers".into());
    }
    let mut sections = Vec::new();
    for section in &pe.sections {
        if section.characteristics & IMAGE_SCN_MEM_EXECUTE == 0 || section.size_of_raw_data == 0 {
            continue;
        }
        let start = section.pointer_to_raw_data as usize;
        let len = section.size_of_raw_data as usize;
        let end = start
            .checked_add(len)
            .ok_or("PE section file range overflow")?;
        let mem_end = (section.virtual_address as usize)
            .checked_add(len)
            .ok_or("PE section memory range overflow")?;
        if start < headers_size || end > disk.len() || mem_end > image_size {
            return Err("executable section extends beyond PE file or mapped image".into());
        }
        for other in &pe.sections {
            if std::ptr::eq(section, other) || other.size_of_raw_data == 0 {
                continue;
            }
            let other_start = other.pointer_to_raw_data as usize;
            let other_end = other_start
                .checked_add(other.size_of_raw_data as usize)
                .ok_or("PE section file range overflow")?;
            if start < other_end && other_start < end {
                return Err("executable section overlaps another PE section".into());
            }
        }
        if sections.iter().any(|other: &ExecutableSection| {
            let other_start = other.file_offset as usize;
            let other_end = other_start + other.size as usize;
            start < other_end && other_start < end
        }) {
            return Err("overlapping executable PE section file ranges".into());
        }
        sections.push(ExecutableSection {
            name: section.name().unwrap_or("<invalid>").to_string(),
            rva: section.virtual_address,
            file_offset: section.pointer_to_raw_data,
            size: section.size_of_raw_data,
        });
    }
    if sections.is_empty() {
        return Err("PE has no file-backed executable sections".into());
    }
    let mut output = disk.to_vec();
    output[image_base_offset..image_base_offset + 4].copy_from_slice(&base.to_le_bytes());
    for pass in 0..2 {
        for section in &sections {
            let mut offset = 0usize;
            let length = section.size as usize;
            while offset < length {
                let count = (length - offset).min(READ_CHUNK_BYTES);
                let address = loaded_base
                    .checked_add(section.rva as usize)
                    .and_then(|v| v.checked_add(offset))
                    .ok_or("section address overflow")?;
                let observed = read(address, count)?;
                if observed.len() != count {
                    return Err("executable section was only partially read".into());
                }
                let file_start = section.file_offset as usize + offset;
                let target = &mut output[file_start..file_start + count];
                if pass == 0 {
                    target.copy_from_slice(&observed);
                } else if target != observed {
                    return Err("executable section changed between observations".into());
                }
                offset += count;
            }
        }
    }
    Ok(CapturedCode {
        source_sha256: hex::encode(Sha256::digest(disk)),
        artifact_sha256: hex::encode(Sha256::digest(&output)),
        bytes: output,
        sections,
    })
}

/// Captures and publishes the owning game's code and a separate provenance record.
///
/// - `game_pid`: Expected owning process identifier.
/// - `game_root`: Root of the current game installation.
///
/// Returns paths, digests and section mappings for the published artifact.
#[cfg(windows)]
pub(super) fn export_game_code(
    game_pid: u32,
    game_root: &std::path::Path,
) -> Result<serde_json::Value, String> {
    use std::fs::{File, OpenOptions};
    use std::io::{Read, Write};
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::path::{Component, Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    const FILE_SHARE_READ: u32 = 1;
    const FILE_SHARE_WRITE: u32 = 2;
    static NEXT_CAPTURE: AtomicU64 = AtomicU64::new(1);

    /// Hold each directory against replacement and reject reparse points.
    fn hold_directories(path: &Path) -> Result<Vec<File>, String> {
        if !path.is_absolute() {
            return Err("capture directory must be absolute".into());
        }
        let mut current = PathBuf::new();
        let mut held = Vec::new();
        for component in path.components() {
            match component {
                Component::Prefix(_) | Component::RootDir => current.push(component.as_os_str()),
                Component::Normal(name) => {
                    current.push(name);
                    let handle = OpenOptions::new()
                        .read(true)
                        .access_mode(0)
                        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                        .open(&current)
                        .map_err(|e| format!("cannot hold capture directory: {e}"))?;
                    let metadata = handle.metadata().map_err(|e| e.to_string())?;
                    if !metadata.is_dir()
                        || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
                    {
                        return Err(
                            "capture directory contains a reparse point or non-directory".into(),
                        );
                    }
                    held.push(handle);
                }
                _ => return Err("capture directory contains a non-normal path component".into()),
            }
        }
        Ok(held)
    }

    if game_pid != std::process::id() {
        return Err("capture is restricted to the owning process".into());
    }
    let exe =
        std::env::current_exe().map_err(|e| format!("cannot identify owning executable: {e}"))?;
    if !exe
        .file_name()
        .is_some_and(|s| s.eq_ignore_ascii_case("SimCity.exe"))
        || exe.parent().and_then(Path::parent) != Some(game_root)
    {
        return Err("owning executable does not match the game installation".into());
    }
    let logs_dir = game_root.join("simoder").join("logs");
    let _held_directories = hold_directories(&logs_dir)?;
    let _held_exe_directories = hold_directories(exe.parent().ok_or("executable has no parent")?)?;
    let source = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&exe)
        .map_err(|e| format!("cannot open game executable: {e}"))?;
    let meta = source.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file()
        || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || meta.len() > MAX_IMAGE_BYTES as u64
    {
        return Err("game executable is linked, invalid, or exceeds capture limits".into());
    }
    let mut disk = Vec::with_capacity(meta.len() as usize);
    (&source)
        .take((MAX_IMAGE_BYTES + 1) as u64)
        .read_to_end(&mut disk)
        .map_err(|e| e.to_string())?;
    if disk.len() as u64 != meta.len() {
        return Err("game executable changed during capture".into());
    }
    let modules = super::win32_live::enumerate_process_modules(game_pid)?;
    let mut matching = modules
        .iter()
        .filter(|module| module.name.eq_ignore_ascii_case("SimCity.exe"));
    let module = matching.next().ok_or("owning game module not found")?;
    if matching.next().is_some() || !module.path.eq_ignore_ascii_case(&exe.to_string_lossy()) {
        return Err("game module identity is ambiguous or differs from the executable".into());
    }
    let pe = PE::parse(&disk).map_err(|e| format!("invalid game executable: {e}"))?;
    let header_len = pe
        .header
        .optional_header
        .ok_or("missing PE optional header")?
        .windows_fields
        .size_of_headers as usize;
    if !(64..=1024 * 1024).contains(&header_len)
        || header_len > disk.len()
        || header_len > module.image_size as usize
    {
        return Err("game executable header size is invalid".into());
    }
    let image_base_offset = (pe.header.dos_header.pe_pointer as usize)
        .checked_add(24 + 28)
        .ok_or("PE header offset overflow")?;
    if image_base_offset
        .checked_add(4)
        .is_none_or(|end| end > header_len)
    {
        return Err("PE image base lies outside file headers".into());
    }
    for _ in 0..2 {
        let mut observed = Vec::with_capacity(header_len);
        while observed.len() < header_len {
            let address = module
                .base_address
                .checked_add(observed.len())
                .ok_or("header address overflow")?;
            let len = (header_len - observed.len()).min(READ_CHUNK_BYTES);
            observed.extend(super::win32_live::read_process_memory_checked(
                address, len,
            )?);
        }
        let base_bytes: [u8; 4] = observed[image_base_offset..image_base_offset + 4]
            .try_into()
            .map_err(|_| "invalid PE image base")?;
        let observed_base = u32::from_le_bytes(base_bytes) as usize;
        if observed_base != pe.image_base && observed_base != module.base_address {
            return Err("mapped module has an unexpected PE image base".into());
        }
        observed[image_base_offset..image_base_offset + 4]
            .copy_from_slice(&disk[image_base_offset..image_base_offset + 4]);
        if observed != disk[..header_len] {
            return Err("mapped module headers do not match disk executable headers".into());
        }
    }
    let captured = capture_code(
        &disk,
        module.base_address,
        module.image_size as usize,
        super::win32_live::read_process_memory_checked,
    )?;
    let after = super::win32_live::enumerate_process_modules(game_pid)?;
    if !after.iter().any(|entry| entry == module) {
        return Err("game module changed during capture".into());
    }
    let sequence = NEXT_CAPTURE
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
            value.checked_add(1)
        })
        .map_err(|_| "capture sequence exhausted")?;
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| "system clock predates the Unix epoch")?
        .as_nanos();
    let stem = format!(
        "game-code-{game_pid}-{timestamp}-{sequence}-{}",
        &captured.artifact_sha256[..16]
    );
    let artifact = logs_dir.join(format!("{stem}.exe"));
    let provenance = logs_dir.join(format!("{stem}.json"));
    let details = serde_json::json!({
        "schemaVersion": 1, "processId": game_pid,
        "observedAtUtc": super::format_utc_now(),
        "sourcePath": exe, "loadedBase": format!("0x{:08X}", module.base_address),
        "imageSize": module.image_size, "sourceSha256": captured.source_sha256,
        "artifactSha256": captured.artifact_sha256,
        "artifactPath": artifact, "provenancePath": provenance,
        "executableSections": captured.sections,
        "note": "Analysis image with stable observed executable sections; not a runnable image or process dump."
    });
    let encoded = serde_json::to_vec_pretty(&details).map_err(|e| e.to_string())?;
    let mut image_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(FILE_SHARE_READ)
        .open(&artifact)
        .map_err(|e| format!("cannot create capture artifact: {e}"))?;
    let mut created_provenance = false;
    let write_result = (|| -> Result<(), String> {
        image_file
            .write_all(&captured.bytes)
            .and_then(|_| image_file.sync_all())
            .map_err(|e| e.to_string())?;
        let mut manifest = OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(FILE_SHARE_READ)
            .open(&provenance)
            .map_err(|e| format!("cannot create capture provenance: {e}"))?;
        created_provenance = true;
        manifest
            .write_all(&encoded)
            .and_then(|_| manifest.sync_all())
            .map_err(|e| e.to_string())?;
        Ok(())
    })();
    if let Err(error) = write_result {
        drop(image_file);
        let _ = std::fs::remove_file(&artifact);
        if created_provenance {
            let _ = std::fs::remove_file(&provenance);
        }
        return Err(format!("capture publication failed: {error}"));
    }
    Ok(serde_json::json!({ "result": details }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Construct a minimal disk-layout x86 PE with one executable section.
    fn image() -> Vec<u8> {
        let mut bytes = vec![0u8; 0x400];
        bytes[0..2].copy_from_slice(b"MZ");
        bytes[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        bytes[0x80..0x84].copy_from_slice(b"PE\0\0");
        bytes[0x84..0x86].copy_from_slice(&0x14cu16.to_le_bytes());
        bytes[0x86..0x88].copy_from_slice(&1u16.to_le_bytes());
        bytes[0x94..0x96].copy_from_slice(&0xe0u16.to_le_bytes());
        let optional = 0x98;
        bytes[optional..optional + 2].copy_from_slice(&0x10bu16.to_le_bytes());
        bytes[optional + 28..optional + 32].copy_from_slice(&0x400000u32.to_le_bytes());
        bytes[optional + 56..optional + 60].copy_from_slice(&0x2000u32.to_le_bytes());
        bytes[optional + 60..optional + 64].copy_from_slice(&0x200u32.to_le_bytes());
        let section = optional + 0xe0;
        bytes[section..section + 8].copy_from_slice(b".text\0\0\0");
        bytes[section + 8..section + 12].copy_from_slice(&0x200u32.to_le_bytes());
        bytes[section + 12..section + 16].copy_from_slice(&0x1000u32.to_le_bytes());
        bytes[section + 16..section + 20].copy_from_slice(&0x200u32.to_le_bytes());
        bytes[section + 20..section + 24].copy_from_slice(&0x200u32.to_le_bytes());
        bytes[section + 36..section + 40].copy_from_slice(&0x60000020u32.to_le_bytes());
        bytes
    }

    /// Stable memory observations replace code while preserving disk-layout headers.
    #[test]
    fn captures_stable_code_and_updates_image_base() {
        let source = image();
        let result = capture_code(&source, 0x500000, 0x2000, |address, count| {
            assert_eq!(address, 0x501000);
            Ok(vec![0x90; count])
        })
        .unwrap();
        assert_eq!(&result.bytes[0x200..], &[0x90; 0x200]);
        assert_eq!(&result.bytes[0xb4..0xb8], &0x500000u32.to_le_bytes());
        assert_eq!(result.sections.len(), 1);
        assert_ne!(result.artifact_sha256, result.source_sha256);
    }

    /// Reject partial and changing process observations without producing an artifact.
    #[test]
    fn rejects_partial_or_changed_code() {
        let source = image();
        assert!(
            capture_code(&source, 0x500000, 0x2000, |_, count| Ok(vec![0; count - 1])).is_err()
        );
        let mut calls = 0;
        assert!(
            capture_code(&source, 0x500000, 0x2000, |_, count| {
                calls += 1;
                Ok(vec![calls; count])
            })
            .is_err()
        );
    }

    /// Reject invalid layouts and section ranges outside the mapped image.
    #[test]
    fn rejects_bad_images_and_ranges() {
        assert!(capture_code(&[0; 32], 0x500000, 0x2000, |_, _| unreachable!()).is_err());
        assert!(capture_code(&image(), 0x500000, 0x1000, |_, _| unreachable!()).is_err());
        let mut bad = image();
        bad[0x178 + 20..0x178 + 24].copy_from_slice(&0x100u32.to_le_bytes());
        assert!(capture_code(&bad, 0x500000, 0x2000, |_, _| unreachable!()).is_err());
    }

    /// Reject an executable section that overlaps a non-executable file range.
    #[test]
    fn rejects_section_aliases() {
        let mut bad = image();
        bad[0x86..0x88].copy_from_slice(&2u16.to_le_bytes());
        let section = 0x178 + 40;
        bad[section..section + 8].copy_from_slice(b".data\0\0\0");
        bad[section + 8..section + 12].copy_from_slice(&0x100u32.to_le_bytes());
        bad[section + 12..section + 16].copy_from_slice(&0x1800u32.to_le_bytes());
        bad[section + 16..section + 20].copy_from_slice(&0x100u32.to_le_bytes());
        bad[section + 20..section + 24].copy_from_slice(&0x200u32.to_le_bytes());
        bad[section + 36..section + 40].copy_from_slice(&0x40000040u32.to_le_bytes());
        assert!(capture_code(&bad, 0x500000, 0x2000, |_, _| unreachable!()).is_err());
    }

    /// Exercise actual x86 process capture and provenance publication in a disposable installation.
    #[cfg(all(windows, target_pointer_width = "32"))]
    #[test]
    fn exports_owning_process_to_disposable_installation() {
        use std::{fs, path::PathBuf, process::Command};
        const CHILD_ROOT: &str = "SIMODER_TEST_CODE_EXPORT_ROOT";
        if let Some(root) = std::env::var_os(CHILD_ROOT) {
            let root = PathBuf::from(root);
            let result = export_game_code(std::process::id(), &root).unwrap();
            let data = &result["result"];
            let artifact = PathBuf::from(data["artifactPath"].as_str().unwrap());
            let provenance = PathBuf::from(data["provenancePath"].as_str().unwrap());
            let bytes = fs::read(&artifact).unwrap();
            assert_eq!(
                hex::encode(Sha256::digest(&bytes)),
                data["artifactSha256"].as_str().unwrap()
            );
            let saved: serde_json::Value =
                serde_json::from_slice(&fs::read(provenance).unwrap()).unwrap();
            assert_eq!(saved, *data);
            assert!(!data["executableSections"].as_array().unwrap().is_empty());
            let second = export_game_code(std::process::id(), &root).unwrap();
            assert_ne!(second["result"]["artifactPath"], data["artifactPath"]);
            assert!(artifact.exists());
            return;
        }
        let install = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let root = install.path();
        fs::create_dir(root.join("SimCity")).unwrap();
        fs::create_dir_all(root.join("simoder/logs")).unwrap();
        let child = root.join("SimCity/SimCity.exe");
        fs::copy(std::env::current_exe().unwrap(), &child).unwrap();
        let status = Command::new(child)
            .env(CHILD_ROOT, root)
            .args([
                "--exact",
                "host::code_export::tests::exports_owning_process_to_disposable_installation",
                "--nocapture",
            ])
            .status()
            .unwrap();
        assert!(status.success(), "child capture process failed: {status}");
    }
}
