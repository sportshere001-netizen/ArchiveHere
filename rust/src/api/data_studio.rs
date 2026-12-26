// rust/src/api/data_studio.rs
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use blake3::Hasher as Blake3Hasher;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use sha2::{Digest, Sha256, Sha512};
use zeroize::Zeroize;

use crate::api::archiver::{
    disk_reserve_bytes, emit_final_status, get_available_disk_bytes, get_device_safety_profile,
    IoGovernor, PowerMode, TaskProgress, CANCEL_FLAG,
};
use crate::frb_generated::StreamSink;

const VAULT_MAGIC: &[u8; 4] = b"AHV2";
const PBKDF2_ROUNDS: u32 = 600_000;
const VAULT_CHUNK_SIZE: usize = 1024 * 1024; // 1 MB authenticated chunks

#[derive(Debug, Clone)]
pub struct FileInspectionReport {
    pub file_name: String,
    pub size_bytes: u64,
    pub detected_type: String,
    pub magic_hex: String,
    pub hex_preview: String,
    pub is_incomplete_download: bool,
    pub is_text_editable: bool,
    pub recommendation: String,
}

#[derive(Debug, Clone)]
pub struct FileHashReport {
    pub file_name: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub sha512: String,
    pub blake3: String,
    pub elapsed_ms: u64,
    pub matches_expected: Option<bool>,
}

#[derive(Debug, Clone, Copy)]
pub enum DataTextOp {
    FormatJson,
    MinifyJson,
    JsonToCsv,
    CsvToJson,
    SortAndDedupeLines,
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn format_hex_dump(bytes: &[u8]) -> String {
    let mut out = String::new();
    for (row_idx, chunk) in bytes.chunks(16).enumerate() {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{:04X}: ", row_idx * 16);
        for b in chunk {
            let _ = write!(&mut out, "{b:02X} ");
        }
        for _ in chunk.len()..16 {
            out.push_str("   ");
        }
        out.push_str(" | ");
        for b in chunk {
            if b.is_ascii_graphic() || *b == b' ' {
                out.push(*b as char);
            } else {
                out.push('.');
            }
        }
        out.push('\n');
    }
    out
}

fn build_chunk_aad(chunk_idx: u64, is_final: bool) -> [u8; 9] {
    let mut aad = [0u8; 9];
    aad[0..8].copy_from_slice(&chunk_idx.to_le_bytes());
    aad[8] = if is_final { 1 } else { 0 };
    aad
}

/// Deep binary Magic-Byte & Hex Inspector for ANY file type.
pub fn inspect_file_deep(file_path: String) -> Result<FileInspectionReport, String> {
    let res = catch_unwind(AssertUnwindSafe(|| {
        let path = Path::new(&file_path);
        let meta = fs::metadata(path).map_err(|e| format!("Cannot read file metadata: {e}"))?;
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| file_path.clone());
        let lower = file_name.to_ascii_lowercase();
        let is_incomplete = lower.ends_with(".crdownload")
            || lower.ends_with(".part")
            || lower.ends_with(".opdownload")
            || lower.ends_with(".tmp");

        let mut f = File::open(path).map_err(|e| format!("Cannot open file: {e}"))?;
        let mut buf = [0u8; 256];
        let n = f.read(&mut buf).map_err(|e| format!("Read error: {e}"))?;
        let slice = &buf[..n];

        let magic_hex = bytes_to_hex(&slice[..n.min(16)]);
        let hex_preview = format_hex_dump(slice);

        let (detected_type, is_text) = if n >= 4 && slice[0..4] == [0x50, 0x4B, 0x03, 0x04] {
            ("ZIP Archive / Office / APK Container", false)
        } else if n >= 6 && slice[0..6] == [0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C] {
            ("7-Zip (.7z) Archive", false)
        } else if n >= 6 && &slice[0..6] == b"Rar!\x1A\x07" {
            ("RAR Archive (v4/v5)", false)
        } else if n >= 4 && slice[0..4] == [0x28, 0xB5, 0x2F, 0xFD] {
            ("Zstandard (.zst) Compressed Stream", false)
        } else if n >= 2 && slice[0..2] == [0x1F, 0x8B] {
            ("GZIP (.gz) Compressed Stream", false)
        } else if n >= 4 && (&slice[0..4] == VAULT_MAGIC || &slice[0..4] == b"AHV1") {
            ("ArchiveHere Encrypted Vault (.ahvault)", false)
        } else if n >= 4 && &slice[0..4] == b"%PDF" {
            ("PDF Document", false)
        } else if n >= 8 && slice[0..8] == [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A] {
            ("PNG Image", false)
        } else if n >= 3 && slice[0..3] == [0xFF, 0xD8, 0xFF] {
            ("JPEG Image", false)
        } else if n >= 4 && slice[0..4] == [0x1A, 0x45, 0xDF, 0xA3] {
            ("Matroska Video (.mkv / .webm)", false)
        } else if n >= 12 && &slice[4..8] == b"ftyp" {
            ("MP4 / QuickTime Media (.mp4 / .mov)", false)
        } else if n >= 16 && &slice[0..16] == b"SQLite format 3\0" {
            ("SQLite 3 Database", false)
        } else if n >= 2 && &slice[0..2] == b"MZ" {
            ("Windows Executable / DLL (PE)", false)
        } else if std::str::from_utf8(slice).is_ok() && !slice.contains(&0) {
            ("UTF-8 Text / JSON / CSV / Code / Log", true)
        } else {
            ("Generic Binary Data", false)
        };

        let recommendation = if is_incomplete {
            format!(
                "Incomplete browser download detected (header looks like: {detected_type}). Wait for the download to finish before extracting or editing."
            )
        } else if is_text {
            "Safe to open in the Structured Data Editor (JSON/CSV/Log formatter & atomic saver)."
                .into()
        } else {
            "Use Hash Verifier, File Splitter/Joiner, Archive Compressor, or Encrypted Vault."
                .into()
        };

        Ok(FileInspectionReport {
            file_name,
            size_bytes: meta.len(),
            detected_type: detected_type.to_string(),
            magic_hex,
            hex_preview,
            is_incomplete_download: is_incomplete,
            is_text_editable: is_text && meta.len() <= 10 * 1024 * 1024,
            recommendation,
        })
    }));

    match res {
        Ok(inner) => inner,
        Err(_) => Err("Inspector safely caught an unexpected read error.".into()),
    }
}

/// Computes SHA-256, SHA-512, and BLAKE3 in a single cancellable streaming pass.
pub fn compute_file_hashes(
    file_path: String,
    expected_hash: Option<String>,
    mode: PowerMode,
) -> Result<FileHashReport, String> {
    CANCEL_FLAG.store(false, Ordering::SeqCst);
    let res = catch_unwind(AssertUnwindSafe(|| {
        let start = std::time::Instant::now();
        let profile = get_device_safety_profile(mode);
        let buf_bytes = profile.buffer_size_kb * 1024;

        let path = Path::new(&file_path);
        let size_bytes = fs::metadata(path)
            .map(|m| m.len())
            .map_err(|e| format!("Cannot read file: {e}"))?;
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| file_path.clone());

        let mut reader = BufReader::with_capacity(
            buf_bytes,
            File::open(path).map_err(|e| format!("Cannot open file: {e}"))?,
        );
        let mut buf = vec![0u8; buf_bytes];

        let mut sha256 = Sha256::new();
        let mut sha512 = Sha512::new();
        let mut blake3_hasher = Blake3Hasher::new();

        loop {
            if CANCEL_FLAG.load(Ordering::Relaxed) {
                return Err("Hashing cancelled safely by user.".into());
            }
            let n = reader.read(&mut buf).map_err(|e| format!("Read error: {e}"))?;
            if n == 0 {
                break;
            }
            sha256.update(&buf[..n]);
            sha512.update(&buf[..n]);
            blake3_hasher.update(&buf[..n]);
        }

        let s256 = bytes_to_hex(&sha256.finalize());
        let s512 = bytes_to_hex(&sha512.finalize());
        let b3 = blake3_hasher.finalize().to_hex().to_string();

        let matches_expected = expected_hash
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|exp| {
                let low = exp.to_ascii_lowercase();
                low == s256 || low == s512 || low == b3
            });

        Ok(FileHashReport {
            file_name,
            size_bytes,
            sha256: s256,
            sha512: s512,
            blake3: b3,
            elapsed_ms: start.elapsed().as_millis() as u64,
            matches_expected,
        })
    }));

    match res {
        Ok(inner) => inner,
        Err(_) => Err("Hash engine safely intercepted an unexpected I/O fault.".into()),
    }
}

pub fn read_text_file_safe(file_path: String, max_kb: u64) -> Result<String, String> {
    let meta = fs::metadata(&file_path).map_err(|e| format!("Cannot access file: {e}"))?;
    let limit = max_kb.clamp(64, 10240) * 1024;
    if meta.len() > limit {
        return Err(format!(
            "File is {:.2} MB (above safe {} KB in-memory editor cap). Use File Splitter or Hasher instead.",
            meta.len() as f64 / (1024.0 * 1024.0),
            max_kb
        ));
    }
    fs::read_to_string(&file_path)
        .map_err(|e| format!("File is not valid UTF-8 text (binary file): {e}"))
}

pub fn save_text_file_atomic(file_path: String, content: String) -> Result<String, String> {
    let tmp = format!("{file_path}.archivehere.tmp");
    fs::write(&tmp, content.as_bytes()).map_err(|e| format!("Write failed: {e}"))?;
    fs::rename(&tmp, &file_path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("Atomic save failed: {e}")
    })?;
    Ok(format!("Saved atomically ({} bytes).", content.len()))
}

pub fn process_structured_text(input: String, op: DataTextOp) -> Result<String, String> {
    match op {
        DataTextOp::FormatJson => {
            let val: serde_json::Value =
                serde_json::from_str(&input).map_err(|e| format!("Invalid JSON: {e}"))?;
            serde_json::to_string_pretty(&val).map_err(|e| format!("Format error: {e}"))
        }
        DataTextOp::MinifyJson => {
            let val: serde_json::Value =
                serde_json::from_str(&input).map_err(|e| format!("Invalid JSON: {e}"))?;
            serde_json::to_string(&val).map_err(|e| format!("Minify error: {e}"))
        }
        DataTextOp::JsonToCsv => {
            let val: serde_json::Value =
                serde_json::from_str(&input).map_err(|e| format!("Invalid JSON: {e}"))?;
            let arr = val
                .as_array()
                .ok_or_else(|| "JSON must be an array of objects to convert to CSV.".to_string())?;
            if arr.is_empty() {
                return Ok(String::new());
            }

            let mut headers_set = BTreeSet::new();
            for item in arr {
                if let Some(obj) = item.as_object() {
                    for k in obj.keys() {
                        headers_set.insert(k.clone());
                    }
                }
            }
            let headers: Vec<String> = headers_set.into_iter().collect();

            let mut wtr = csv::Writer::from_writer(Vec::new());
            wtr.write_record(&headers)
                .map_err(|e| format!("CSV header error: {e}"))?;

            for item in arr {
                let row: Vec<String> = headers
                    .iter()
                    .map(|h| match item.get(h) {
                        Some(serde_json::Value::String(s)) => s.clone(),
                        Some(serde_json::Value::Null) | None => String::new(),
                        Some(other) => other.to_string(),
                    })
                    .collect();
                wtr.write_record(&row)
                    .map_err(|e| format!("CSV row error: {e}"))?;
            }

            let data = wtr.into_inner().map_err(|e| format!("CSV flush error: {e}"))?;
            String::from_utf8(data).map_err(|e| format!("UTF-8 error: {e}"))
        }
        DataTextOp::CsvToJson => {
            let mut rdr = csv::Reader::from_reader(input.as_bytes());
            let headers: Vec<String> = rdr
                .headers()
                .map_err(|e| format!("Invalid CSV headers: {e}"))?
                .iter()
                .map(|s| s.to_string())
                .collect();

            let mut rows = Vec::new();
            for rec in rdr.records() {
                let record = rec.map_err(|e| format!("CSV parse error: {e}"))?;
                let mut map = serde_json::Map::new();
                for (i, h) in headers.iter().enumerate() {
                    let val = record.get(i).unwrap_or("").to_string();
                    map.insert(h.clone(), serde_json::Value::String(val));
                }
                rows.push(serde_json::Value::Object(map));
            }
            serde_json::to_string_pretty(&rows).map_err(|e| format!("JSON encode error: {e}"))
        }
        DataTextOp::SortAndDedupeLines => {
            let unique: BTreeSet<&str> = input.lines().collect();
            Ok(unique.into_iter().collect::<Vec<_>>().join("\n"))
        }
    }
}

pub fn split_file_to_chunks(
    input_path: String,
    output_dir: String,
    chunk_size_mb: u64,
    mode: PowerMode,
    disk_guard_enabled: bool,
    sink: StreamSink<TaskProgress>,
) {
    CANCEL_FLAG.store(false, Ordering::SeqCst);
    let profile = get_device_safety_profile(mode);
    let buf_bytes = profile.buffer_size_kb * 1024;
    let mut governor = IoGovernor::new(disk_guard_enabled);

    let result = catch_unwind(AssertUnwindSafe(|| -> Result<Vec<String>, String> {
        let src = Path::new(&input_path);
        let total_size = fs::metadata(src)
            .map(|m| m.len())
            .map_err(|e| format!("Cannot read input file: {e}"))?;
        let chunk_limit = chunk_size_mb.max(1) * 1024 * 1024;

        let out_root = PathBuf::from(&output_dir);
        fs::create_dir_all(&out_root).map_err(|e| format!("Cannot create folder: {e}"))?;

        let avail = get_available_disk_bytes(&out_root);
        if total_size.saturating_add(disk_reserve_bytes()) > avail {
            return Err("Low storage protection: Not enough free disk space for split chunks.".into());
        }

        let base_name = src
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "data.bin".into());

        let mut reader = BufReader::with_capacity(
            buf_bytes,
            File::open(src).map_err(|e| format!("Cannot open file: {e}"))?,
        );
        let mut buf = vec![0u8; buf_bytes];
        let mut total_written = 0u64;
        let mut part_idx = 1u64;
        let total_parts = total_size.div_ceil(chunk_limit).max(1);

        while total_written < total_size {
            if CANCEL_FLAG.load(Ordering::Relaxed) {
                return Err("Split cancelled safely by user.".into());
            }
            let part_name = format!("{base_name}.part{part_idx:03}");
            let part_path = out_root.join(&part_name);
            let mut writer = BufWriter::with_capacity(
                buf_bytes,
                File::create(&part_path).map_err(|e| format!("Write error: {e}"))?,
            );

            let mut part_written = 0u64;
            while part_written < chunk_limit {
                if CANCEL_FLAG.load(Ordering::Relaxed) {
                    return Err("Split cancelled safely by user.".into());
                }
                let to_read = (chunk_limit - part_written).min(buf.len() as u64) as usize;
                let n = reader
                    .read(&mut buf[..to_read])
                    .map_err(|e| format!("Read error: {e}"))?;
                if n == 0 {
                    break;
                }
                writer
                    .write_all(&buf[..n])
                    .map_err(|e| format!("Write error: {e}"))?;
                part_written += n as u64;
                total_written += n as u64;

                if governor.on_bytes_written(total_written, &mut writer) {
                    let pct = (total_written as f64 / total_size.max(1) as f64) * 100.0;
                    let _ = sink.add(TaskProgress {
                        stage: format!("Splitting File ({part_idx}/{total_parts})"),
                        current_file: part_name.clone(),
                        files_done: part_idx,
                        total_files: total_parts,
                        bytes_processed: total_written,
                        total_bytes_expected: total_size,
                        percent: pct.clamp(0.0, 99.9),
                        current_speed_mb_s: governor.ema_speed_mb_s,
                        peak_speed_mb_s: governor.peak_speed_mb_s,
                        eta_seconds: governor.estimate_eta_seconds(total_written, total_size),
                        io_status: governor.io_status.clone(),
                        is_finished: false,
                        error_message: None,
                        skipped_warnings: vec![],
                    });
                }
            }
            let _ = writer.flush();
            part_idx += 1;
        }
        Ok(vec![])
    }));

    emit_final_status(result, output_dir, &governor, &sink);
}

pub fn join_split_files(
    part_paths: Vec<String>,
    output_file: String,
    mode: PowerMode,
    disk_guard_enabled: bool,
    sink: StreamSink<TaskProgress>,
) {
    CANCEL_FLAG.store(false, Ordering::SeqCst);
    let profile = get_device_safety_profile(mode);
    let buf_bytes = profile.buffer_size_kb * 1024;
    let mut governor = IoGovernor::new(disk_guard_enabled);

    let result = catch_unwind(AssertUnwindSafe(|| -> Result<Vec<String>, String> {
        let mut part_paths = part_paths;
        if part_paths.is_empty() {
            return Err("Select the split part files to join.".into());
        }
        part_paths.sort();

        let mut total_size = 0u64;
        for p in &part_paths {
            total_size = total_size.saturating_add(
                fs::metadata(p)
                    .map(|m| m.len())
                    .map_err(|e| format!("Cannot read '{p}': {e}"))?,
            );
        }

        if let Some(parent) = Path::new(&output_file).parent() {
            let avail = get_available_disk_bytes(parent);
            if total_size.saturating_add(disk_reserve_bytes()) > avail {
                return Err("Low storage protection: Not enough free disk space to join files.".into());
            }
        }

        let tmp = format!("{output_file}.archivehere.tmp");
        let mut writer = BufWriter::with_capacity(
            buf_bytes,
            File::create(&tmp).map_err(|e| format!("Cannot create output: {e}"))?,
        );
        let mut buf = vec![0u8; buf_bytes];
        let mut written = 0u64;
        let total_parts = part_paths.len() as u64;

        for (idx, part) in part_paths.iter().enumerate() {
            let mut reader = BufReader::with_capacity(
                buf_bytes,
                File::open(part).map_err(|e| format!("Open error: {e}"))?,
            );
            loop {
                if CANCEL_FLAG.load(Ordering::Relaxed) {
                    let _ = fs::remove_file(&tmp);
                    return Err("Join cancelled safely by user.".into());
                }
                let n = reader.read(&mut buf).map_err(|e| format!("Read error: {e}"))?;
                if n == 0 {
                    break;
                }
                writer
                    .write_all(&buf[..n])
                    .map_err(|e| format!("Write error: {e}"))?;
                written += n as u64;

                if governor.on_bytes_written(written, &mut writer) {
                    let pct = (written as f64 / total_size.max(1) as f64) * 100.0;
                    let _ = sink.add(TaskProgress {
                        stage: format!("Joining Parts ({}/{total_parts})", idx + 1),
                        current_file: part.clone(),
                        files_done: (idx + 1) as u64,
                        total_files: total_parts,
                        bytes_processed: written,
                        total_bytes_expected: total_size,
                        percent: pct.clamp(0.0, 99.9),
                        current_speed_mb_s: governor.ema_speed_mb_s,
                        peak_speed_mb_s: governor.peak_speed_mb_s,
                        eta_seconds: governor.estimate_eta_seconds(written, total_size),
                        io_status: governor.io_status.clone(),
                        is_finished: false,
                        error_message: None,
                        skipped_warnings: vec![],
                    });
                }
            }
        }
        writer.flush().map_err(|e| format!("Flush error: {e}"))?;
        drop(writer);
        fs::rename(&tmp, &output_file).map_err(|e| format!("Final save error: {e}"))?;
        Ok(vec![])
    }));

    emit_final_status(result, output_file, &governor, &sink);
}

fn derive_chunk_nonce(base: &[u8; 24], chunk_idx: u64) -> [u8; 24] {
    let mut nonce = *base;
    let idx_bytes = chunk_idx.to_le_bytes();
    for i in 0..8 {
        nonce[16 + i] ^= idx_bytes[i];
    }
    nonce
}

/// Hardened Vault Encryption: XChaCha20-Poly1305 + 600k PBKDF2-HMAC-SHA256 + AAD Chunk/EOF binding + RAM Zeroize.
pub fn vault_encrypt_file(
    input_path: String,
    output_path: String,
    password: String,
    mode: PowerMode,
    disk_guard_enabled: bool,
    sink: StreamSink<TaskProgress>,
) {
    CANCEL_FLAG.store(false, Ordering::SeqCst);
    let profile = get_device_safety_profile(mode);
    let buf_bytes = profile.buffer_size_kb * 1024;
    let mut governor = IoGovernor::new(disk_guard_enabled);

    let result = catch_unwind(AssertUnwindSafe(|| -> Result<Vec<String>, String> {
        let mut password = password;
        if password.len() < 8 {
            return Err("Vault password must be at least 8 characters for strong security.".into());
        }
        let total_size = fs::metadata(&input_path)
            .map(|m| m.len())
            .map_err(|e| format!("Cannot read file: {e}"))?;

        if let Some(parent) = Path::new(&output_path).parent() {
            let avail = get_available_disk_bytes(parent);
            if total_size.saturating_add(disk_reserve_bytes()) > avail {
                return Err(
                    "Low storage protection: Not enough free disk space for encrypted vault."
                        .into(),
                );
            }
        }

        let mut salt = [0u8; 16];
        let mut base_nonce = [0u8; 24];
        getrandom::getrandom(&mut salt).map_err(|e| format!("OS CSPRNG error: {e}"))?;
        getrandom::getrandom(&mut base_nonce).map_err(|e| format!("OS CSPRNG error: {e}"))?;

        let mut key = [0u8; 32];
        pbkdf2::pbkdf2_hmac::<Sha256>(password.as_bytes(), &salt, PBKDF2_ROUNDS, &mut key);
        password.zeroize();

        let cipher = XChaCha20Poly1305::new_from_slice(&key)
            .map_err(|_| "Cipher initialization failed.".to_string())?;
        key.zeroize();

        let tmp = format!("{output_path}.archivehere.tmp");
        let mut writer = BufWriter::with_capacity(
            buf_bytes,
            File::create(&tmp).map_err(|e| format!("Cannot create vault file: {e}"))?,
        );
        writer.write_all(VAULT_MAGIC).map_err(|e| format!("Header error: {e}"))?;
        writer.write_all(&salt).map_err(|e| format!("Salt write error: {e}"))?;
        writer
            .write_all(&base_nonce)
            .map_err(|e| format!("Nonce write error: {e}"))?;

        let mut reader = BufReader::with_capacity(
            buf_bytes,
            File::open(&input_path).map_err(|e| format!("Open error: {e}"))?,
        );
        let mut plain_buf = vec![0u8; VAULT_CHUNK_SIZE];
        let mut chunk_idx = 0u64;
        let mut total_processed = 0u64;

        loop {
            if CANCEL_FLAG.load(Ordering::Relaxed) {
                let _ = fs::remove_file(&tmp);
                return Err("Vault encryption cancelled by user.".into());
            }
            let n = reader
                .read(&mut plain_buf)
                .map_err(|e| format!("Read error: {e}"))?;
            if n == 0 {
                break;
            }
            let nonce_bytes = derive_chunk_nonce(&base_nonce, chunk_idx);
            let aad = build_chunk_aad(chunk_idx, false);
            let ciphertext = cipher
                .encrypt(
                    XNonce::from_slice(&nonce_bytes),
                    Payload {
                        msg: &plain_buf[..n],
                        aad: &aad,
                    },
                )
                .map_err(|_| "Encryption failure.".to_string())?;
            let ct_len = ciphertext.len() as u32;
            writer
                .write_all(&ct_len.to_le_bytes())
                .map_err(|e| format!("Write error: {e}"))?;
            writer
                .write_all(&ciphertext)
                .map_err(|e| format!("Write error: {e}"))?;

            chunk_idx += 1;
            total_processed += n as u64;

            if governor.on_bytes_written(total_processed, &mut writer) {
                let pct = (total_processed as f64 / total_size.max(1) as f64) * 100.0;
                let _ = sink.add(TaskProgress {
                    stage: "Encrypting Vault (XChaCha20-Poly1305 • 600k PBKDF2)".into(),
                    current_file: input_path.clone(),
                    files_done: 1,
                    total_files: 1,
                    bytes_processed: total_processed,
                    total_bytes_expected: total_size,
                    percent: pct.clamp(0.0, 99.9),
                    current_speed_mb_s: governor.ema_speed_mb_s,
                    peak_speed_mb_s: governor.peak_speed_mb_s,
                    eta_seconds: governor.estimate_eta_seconds(total_processed, total_size),
                    io_status: governor.io_status.clone(),
                    is_finished: false,
                    error_message: None,
                    skipped_warnings: vec![],
                });
            }
        }

        // Write authenticated EOF tag (blocks truncation & append attacks cryptographically)
        let eof_nonce = derive_chunk_nonce(&base_nonce, chunk_idx);
        let eof_aad = build_chunk_aad(chunk_idx, true);
        let eof_tag = cipher
            .encrypt(
                XNonce::from_slice(&eof_nonce),
                Payload {
                    msg: &[],
                    aad: &eof_aad,
                },
            )
            .map_err(|_| "EOF authentication tag error.".to_string())?;
        writer
            .write_all(&0u32.to_le_bytes())
            .map_err(|e| format!("EOF marker error: {e}"))?;
        writer
            .write_all(&eof_tag)
            .map_err(|e| format!("EOF tag write error: {e}"))?;

        writer.flush().map_err(|e| format!("Flush error: {e}"))?;
        drop(writer);
        fs::rename(&tmp, &output_path).map_err(|e| format!("Save error: {e}"))?;
        Ok(vec![])
    }));

    emit_final_status(result, output_path, &governor, &sink);
}

/// Hardened Vault Decryption (supports AHV2 authenticated EOF + backward-compatible AHV1).
pub fn vault_decrypt_file(
    input_path: String,
    output_path: String,
    password: String,
    mode: PowerMode,
    disk_guard_enabled: bool,
    sink: StreamSink<TaskProgress>,
) {
    CANCEL_FLAG.store(false, Ordering::SeqCst);
    let profile = get_device_safety_profile(mode);
    let buf_bytes = profile.buffer_size_kb * 1024;
    let mut governor = IoGovernor::new(disk_guard_enabled);

    let result = catch_unwind(AssertUnwindSafe(|| -> Result<Vec<String>, String> {
        let mut password = password;
        let total_size = fs::metadata(&input_path)
            .map(|m| m.len())
            .map_err(|e| format!("Cannot read vault file: {e}"))?;

        if let Some(parent) = Path::new(&output_path).parent() {
            let avail = get_available_disk_bytes(parent);
            if total_size.saturating_add(disk_reserve_bytes()) > avail {
                return Err(
                    "Low storage protection: Not enough free disk space to decrypt vault.".into(),
                );
            }
        }

        let mut reader = BufReader::with_capacity(
            buf_bytes,
            File::open(&input_path).map_err(|e| format!("Cannot open vault: {e}"))?,
        );

        let mut magic = [0u8; 4];
        reader
            .read_exact(&mut magic)
            .map_err(|_| "Not a valid ArchiveHere Vault (.ahvault) file.".to_string())?;
        let is_v2 = match &magic {
            b"AHV2" => true,
            b"AHV1" => false,
            _ => return Err("Invalid vault header (expected AHV2 or AHV1).".into()),
        };

        let mut salt = [0u8; 16];
        let mut base_nonce = [0u8; 24];
        reader
            .read_exact(&mut salt)
            .map_err(|_| "Corrupted vault salt.".to_string())?;
        reader
            .read_exact(&mut base_nonce)
            .map_err(|_| "Corrupted vault nonce.".to_string())?;

        let mut key = [0u8; 32];
        let rounds = if is_v2 { PBKDF2_ROUNDS } else { 100_000 };
        pbkdf2::pbkdf2_hmac::<Sha256>(password.as_bytes(), &salt, rounds, &mut key);
        password.zeroize();

        let cipher = XChaCha20Poly1305::new_from_slice(&key)
            .map_err(|_| "Cipher initialization failed.".to_string())?;
        key.zeroize();

        let tmp = format!("{output_path}.archivehere.tmp");
        let mut writer = BufWriter::with_capacity(
            buf_bytes,
            File::create(&tmp).map_err(|e| format!("Cannot create output: {e}"))?,
        );

        let mut chunk_idx = 0u64;
        let mut total_processed = 44u64;

        loop {
            if CANCEL_FLAG.load(Ordering::Relaxed) {
                let _ = fs::remove_file(&tmp);
                return Err("Decryption cancelled safely by user.".into());
            }
            let mut len_bytes = [0u8; 4];
            reader.read_exact(&mut len_bytes).map_err(|_| {
                let _ = fs::remove_file(&tmp);
                "Truncated or tampered vault file (missing EOF sentinel).".to_string()
            })?;
            let ct_len = u32::from_le_bytes(len_bytes) as usize;
            if ct_len == 0 {
                if is_v2 {
                    let mut eof_tag = [0u8; 16];
                    reader.read_exact(&mut eof_tag).map_err(|_| {
                        let _ = fs::remove_file(&tmp);
                        "Tampered vault: missing authenticated EOF tag.".to_string()
                    })?;
                    let eof_nonce = derive_chunk_nonce(&base_nonce, chunk_idx);
                    let eof_aad = build_chunk_aad(chunk_idx, true);
                    cipher
                        .decrypt(
                            XNonce::from_slice(&eof_nonce),
                            Payload {
                                msg: &eof_tag,
                                aad: &eof_aad,
                            },
                        )
                        .map_err(|_| {
                            let _ = fs::remove_file(&tmp);
                            "Vault EOF authentication failed: file was truncated or tampered."
                                .to_string()
                        })?;
                    let mut extra = [0u8; 1];
                    if reader.read(&mut extra).unwrap_or(0) != 0 {
                        let _ = fs::remove_file(&tmp);
                        return Err("Tampered vault: unexpected trailing bytes after EOF.".into());
                    }
                }
                break;
            }
            if ct_len > VAULT_CHUNK_SIZE + 1024 {
                let _ = fs::remove_file(&tmp);
                return Err("Security block: Invalid chunk length in vault file.".into());
            }

            let mut ct_buf = vec![0u8; ct_len];
            reader.read_exact(&mut ct_buf).map_err(|_| {
                let _ = fs::remove_file(&tmp);
                "Unexpected EOF inside vault chunk.".to_string()
            })?;

            let nonce_bytes = derive_chunk_nonce(&base_nonce, chunk_idx);
            let decrypt_res = if is_v2 {
                let aad = build_chunk_aad(chunk_idx, false);
                cipher.decrypt(
                    XNonce::from_slice(&nonce_bytes),
                    Payload {
                        msg: ct_buf.as_slice(),
                        aad: &aad,
                    },
                )
            } else {
                cipher.decrypt(XNonce::from_slice(&nonce_bytes), ct_buf.as_slice())
            };

            let plaintext = decrypt_res.map_err(|_| {
                let _ = fs::remove_file(&tmp);
                "Decryption failed: Wrong password or file has been tampered with.".to_string()
            })?;

            writer
                .write_all(&plaintext)
                .map_err(|e| format!("Disk write error: {e}"))?;
            chunk_idx += 1;
            total_processed += (ct_len + 4) as u64;

            if governor.on_bytes_written(total_processed, &mut writer) {
                let pct = (total_processed as f64 / total_size.max(1) as f64) * 100.0;
                let _ = sink.add(TaskProgress {
                    stage: "Decrypting Vault (Authenticated)".into(),
                    current_file: output_path.clone(),
                    files_done: 1,
                    total_files: 1,
                    bytes_processed: total_processed,
                    total_bytes_expected: total_size,
                    percent: pct.clamp(0.0, 99.9),
                    current_speed_mb_s: governor.ema_speed_mb_s,
                    peak_speed_mb_s: governor.peak_speed_mb_s,
                    eta_seconds: governor.estimate_eta_seconds(total_processed, total_size),
                    io_status: governor.io_status.clone(),
                    is_finished: false,
                    error_message: None,
                    skipped_warnings: vec![],
                });
            }
        }

        writer.flush().map_err(|e| format!("Flush error: {e}"))?;
        drop(writer);
        fs::rename(&tmp, &output_path).map_err(|e| format!("Save error: {e}"))?;
        Ok(vec![])
    }));

    emit_final_status(result, output_path, &governor, &sink);
}
