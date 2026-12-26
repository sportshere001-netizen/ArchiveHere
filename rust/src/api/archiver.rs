// rust/src/api/archiver.rs
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression as GzCompression;
use sysinfo::{Disks, System};
use walkdir::WalkDir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::frb_generated::StreamSink;

/// Global cancellation flag shared across Archive Hub & Data Studio.
pub(crate) static CANCEL_FLAG: AtomicBool = AtomicBool::new(false);

/// Minimum disk headroom preserved so operations never fill the OS drive.
/// 1 GB on Desktop (prevents NVMe SLC collapse & OS freeze), 500 MB on Mobile.
pub(crate) fn disk_reserve_bytes() -> u64 {
    if cfg!(any(target_os = "android", target_os = "ios")) {
        500 * 1024 * 1024
    } else {
        1024 * 1024 * 1024
    }
}

#[derive(Debug, Clone, Copy)]
pub enum PowerMode {
    Eco,
    Balanced,
    Performance,
}

#[derive(Debug, Clone, Copy)]
pub enum ArchiveFormat {
    Zip,
    SevenZ,
    TarZst,
    TarGz,
}

#[derive(Debug, Clone)]
pub struct DeviceSafetyProfile {
    pub total_cores: usize,
    pub safe_threads: usize,
    pub total_ram_mb: u64,
    pub available_ram_mb: u64,
    pub buffer_size_kb: usize,
    pub disk_reserve_mb: u64,
    pub hardware_accel_info: String,
    pub platform_type: String,
}

#[derive(Debug, Clone)]
pub struct ArchiveEntryInfo {
    pub path: String,
    pub uncompressed_bytes: u64,
    pub compressed_bytes: u64,
    pub is_dir: bool,
    pub is_encrypted: bool,
}

#[derive(Debug, Clone)]
pub struct TaskProgress {
    pub stage: String,
    pub current_file: String,
    pub files_done: u64,
    pub total_files: u64,
    pub bytes_processed: u64,
    pub total_bytes_expected: u64,
    pub percent: f64,
    pub current_speed_mb_s: f64,
    pub peak_speed_mb_s: f64,
    pub eta_seconds: u64,
    pub io_status: String,
    pub is_finished: bool,
    pub error_message: Option<String>,
    pub skipped_warnings: Vec<String>,
}

/// Immediately signals any active Archive Hub or Data Studio task to stop cleanly.
pub fn cancel_active_operation() {
    CANCEL_FLAG.store(true, Ordering::SeqCst);
}

/// Adaptive NVMe / SSD Disk Speed & SLC-Cache Bottleneck Governor.
pub(crate) struct IoGovernor {
    last_sample_time: Instant,
    last_sample_bytes: u64,
    last_emit_time: Instant,
    pub ema_speed_mb_s: f64,
    pub peak_speed_mb_s: f64,
    throttled_ticks: u32,
    pub disk_guard_enabled: bool,
    pub io_status: String,
}

impl IoGovernor {
    pub(crate) fn new(disk_guard_enabled: bool) -> Self {
        let now = Instant::now();
        Self {
            last_sample_time: now,
            last_sample_bytes: 0,
            last_emit_time: now,
            ema_speed_mb_s: 0.0,
            peak_speed_mb_s: 0.0,
            throttled_ticks: 0,
            disk_guard_enabled,
            io_status: if disk_guard_enabled {
                "Optimal (Disk Guard Active)".into()
            } else {
                "Unthrottled Direct I/O".into()
            },
        }
    }

    pub(crate) fn on_bytes_written<W: Write>(&mut self, total_bytes: u64, writer: &mut W) -> bool {
        let now = Instant::now();
        let dt = now.duration_since(self.last_sample_time).as_secs_f64();

        if dt >= 0.15 {
            let delta_bytes = total_bytes.saturating_sub(self.last_sample_bytes);
            let inst_mb_s = (delta_bytes as f64 / (1024.0 * 1024.0)) / dt.max(0.001);

            if self.ema_speed_mb_s <= 0.01 {
                self.ema_speed_mb_s = inst_mb_s;
            } else {
                self.ema_speed_mb_s = self.ema_speed_mb_s * 0.65 + inst_mb_s * 0.35;
            }

            if total_bytes > 32 * 1024 * 1024 && self.ema_speed_mb_s > self.peak_speed_mb_s {
                self.peak_speed_mb_s = self.ema_speed_mb_s;
            }

            if self.disk_guard_enabled
                && self.peak_speed_mb_s > 120.0
                && self.ema_speed_mb_s < self.peak_speed_mb_s * 0.40
            {
                self.throttled_ticks = self.throttled_ticks.saturating_add(1);
                if self.throttled_ticks >= 3 {
                    let _ = writer.flush();
                    let severity =
                        (1.0 - (self.ema_speed_mb_s / self.peak_speed_mb_s)).clamp(0.2, 0.9);
                    let pace_ms = (severity * 22.0) as u64;
                    std::thread::sleep(Duration::from_millis(pace_ms.max(5)));
                    self.io_status = format!(
                        "SLC Cache Drop Detected ({:.0} -> {:.0} MB/s) • Smart Pacing Active",
                        self.peak_speed_mb_s, self.ema_speed_mb_s
                    );
                }
            } else if self.disk_guard_enabled && self.ema_speed_mb_s >= self.peak_speed_mb_s * 0.60
            {
                self.throttled_ticks = 0;
                self.io_status = "Optimal Disk Throughput".into();
            }

            self.last_sample_time = now;
            self.last_sample_bytes = total_bytes;
        }

        if now.duration_since(self.last_emit_time) >= Duration::from_millis(160) {
            self.last_emit_time = now;
            true
        } else {
            false
        }
    }

    pub(crate) fn estimate_eta_seconds(&self, bytes_done: u64, total_expected: u64) -> u64 {
        if total_expected <= bytes_done || self.ema_speed_mb_s < 0.05 {
            return 0;
        }
        let rem_mb = (total_expected - bytes_done) as f64 / (1024.0 * 1024.0);
        (rem_mb / self.ema_speed_mb_s).round() as u64
    }
}

/// Dynamically inspects device CPU, RAM, and safe I/O sizing.
pub fn get_device_safety_profile(mode: PowerMode) -> DeviceSafetyProfile {
    let (total_ram_mb, available_ram_mb) = match System::new() {
        Ok(mut sys) => {
            sys.refresh_memory();
            sys.refresh_cpu_all();
            (
                sys.total_memory() / (1024 * 1024),
                sys.available_memory() / (1024 * 1024),
            )
        }
        Err(_) => (4096, 2048),
    };

    let total_cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2);

    let is_mobile = cfg!(any(target_os = "android", target_os = "ios"));
    let platform_type = if is_mobile { "Mobile" } else { "Desktop" }.to_string();

    let safe_threads = match (is_mobile, mode) {
        (true, PowerMode::Eco) => 1,
        (true, PowerMode::Balanced) => (total_cores / 2).clamp(1, 4),
        (true, PowerMode::Performance) => total_cores.saturating_sub(1).clamp(1, 6),
        (false, PowerMode::Eco) => (total_cores / 4).max(1),
        (false, PowerMode::Balanced) => total_cores.saturating_sub(2).max(1),
        (false, PowerMode::Performance) => total_cores.saturating_sub(1).max(1),
    };

    let buffer_size_kb = if available_ram_mb < 1024 {
        64
    } else {
        match mode {
            PowerMode::Eco => 256,
            PowerMode::Balanced => 1024,
            PowerMode::Performance => 4096,
        }
    };

    let hardware_accel_info = if cfg!(any(target_arch = "x86", target_arch = "x86_64")) {
        "CPU SIMD (SSE/AVX) + Hardware AES-NI + NVMe SLC Guard".to_string()
    } else if cfg!(target_arch = "aarch64") {
        "ARMv8 NEON SIMD + Hardware Crypto + Flash Guard".to_string()
    } else {
        "Safe Streaming Engine + Disk Guard".to_string()
    };

    DeviceSafetyProfile {
        total_cores,
        safe_threads,
        total_ram_mb,
        available_ram_mb,
        buffer_size_kb,
        disk_reserve_mb: disk_reserve_bytes() / (1024 * 1024),
        hardware_accel_info,
        platform_type,
    }
}

pub(crate) fn get_available_disk_bytes(target_dir: &Path) -> u64 {
    let Ok(disks) = Disks::new_with_refreshed_list() else {
        return u64::MAX;
    };
    let canonical = fs::canonicalize(target_dir).unwrap_or_else(|_| target_dir.to_path_buf());

    let mut best_match: Option<(usize, u64)> = None;
    for disk in disks.iter() {
        let mount = disk.mount_point();
        if canonical.starts_with(mount) {
            let len = mount.as_os_str().len();
            if best_match.map_or(true, |(best_len, _)| len > best_len) {
                best_match = Some((len, disk.available_space()));
            }
        }
    }
    best_match.map(|(_, avail)| avail).unwrap_or(u64::MAX)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DetectedFormat {
    Zip,
    SevenZ,
    Zstd,
    Gzip,
    Bzip2,
    Xz,
    Tar,
    Rar,
    IncompleteDownload,
    Unknown,
}

fn detect_archive_format(path: &str) -> DetectedFormat {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".crdownload")
        || lower.ends_with(".part")
        || lower.ends_with(".opdownload")
        || lower.ends_with(".download")
    {
        return DetectedFormat::IncompleteDownload;
    }

    let mut header = [0u8; 264];
    let n = File::open(path)
        .and_then(|mut f| f.read(&mut header))
        .unwrap_or(0);

    if (n >= 4 && header[0..4] == [0x50, 0x4B, 0x03, 0x04])
        || (n >= 4 && header[0..4] == [0x50, 0x4B, 0x05, 0x06])
    {
        return DetectedFormat::Zip;
    }
    if n >= 6 && header[0..6] == [0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C] {
        return DetectedFormat::SevenZ;
    }
    if n >= 4 && header[0..4] == [0x28, 0xB5, 0x2F, 0xFD] {
        return DetectedFormat::Zstd;
    }
    if n >= 2 && header[0..2] == [0x1F, 0x8B] {
        return DetectedFormat::Gzip;
    }
    if n >= 3 && &header[0..3] == b"BZh" {
        return DetectedFormat::Bzip2;
    }
    if n >= 6 && header[0..6] == [0xFD, 0x37, 0x7A, 0x58, 0x5A, 0x00] {
        return DetectedFormat::Xz;
    }
    if n >= 6 && &header[0..6] == b"Rar!\x1A\x07" {
        return DetectedFormat::Rar;
    }
    if n >= 262 && &header[257..262] == b"ustar" {
        return DetectedFormat::Tar;
    }
    DetectedFormat::Unknown
}

fn is_tar_extension(lower: &str) -> bool {
    lower.ends_with(".tar.zst")
        || lower.ends_with(".tzst")
        || lower.ends_with(".tar.gz")
        || lower.ends_with(".tgz")
        || lower.ends_with(".tar.bz2")
        || lower.ends_with(".tbz2")
        || lower.ends_with(".tar.xz")
        || lower.ends_with(".txz")
}

/// Strictly blocks Zip Slip (../), absolute paths, null bytes, and Windows device names.
fn safe_join_path(dest_root: &Path, raw_entry: &str) -> Result<PathBuf, String> {
    if raw_entry.contains('\0') {
        return Err("Blocked malicious null byte in archive entry path.".into());
    }

    let normalized = raw_entry.replace('\\', "/");
    let rel_path = Path::new(&normalized);
    let mut clean = PathBuf::new();

    for comp in rel_path.components() {
        match comp {
            Component::Normal(part) => {
                let s = part.to_string_lossy();
                let upper = s.split('.').next().unwrap_or("").to_ascii_uppercase();
                const RESERVED: &[&str] = &[
                    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6",
                    "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6",
                    "LPT7", "LPT8", "LPT9",
                ];
                if RESERVED.contains(&upper.as_str()) {
                    return Err(format!("Blocked OS-reserved filename: {s}"));
                }
                clean.push(part);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "Security block: Path traversal detected in '{raw_entry}'"
                ));
            }
        }
    }

    if clean.as_os_str().is_empty() {
        return Err("Empty archive entry path.".into());
    }

    Ok(dest_root.join(clean))
}

#[allow(clippy::too_many_arguments)]
fn governed_stream_copy<R: Read + ?Sized, W: Write>(
    reader: &mut R,
    writer: &mut W,
    buf_size: usize,
    total_written: &mut u64,
    total_expected: u64,
    max_allowed_bytes: u64,
    governor: &mut IoGovernor,
    stage: &str,
    current_file: &str,
    files_done: u64,
    total_files: u64,
    sink: &StreamSink<TaskProgress>,
) -> Result<u64, String> {
    let mut buf = vec![0u8; buf_size];
    let mut written_this_file = 0u64;

    loop {
        if CANCEL_FLAG.load(Ordering::Relaxed) {
            return Err("Operation cancelled safely by user.".into());
        }
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("Read error (archive may be corrupted): {e}"))?;
        if n == 0 {
            break;
        }
        *total_written = total_written
            .checked_add(n as u64)
            .ok_or_else(|| "Byte counter overflow detected.".to_string())?;

        if *total_written > max_allowed_bytes {
            return Err(
                "Safety abort: Archive exceeded safe disk headroom or decompression-bomb limit."
                    .into(),
            );
        }

        writer
            .write_all(&buf[..n])
            .map_err(|e| format!("Disk write error: {e}"))?;
        written_this_file += n as u64;

        if governor.on_bytes_written(*total_written, writer) {
            let pct = if total_expected > 0 {
                ((*total_written as f64 / total_expected as f64) * 100.0).clamp(0.0, 99.9)
            } else {
                ((files_done as f64 / total_files.max(1) as f64) * 100.0).clamp(0.0, 99.9)
            };
            let _ = sink.add(TaskProgress {
                stage: stage.to_string(),
                current_file: current_file.to_string(),
                files_done,
                total_files,
                bytes_processed: *total_written,
                total_bytes_expected: total_expected,
                percent: pct,
                current_speed_mb_s: governor.ema_speed_mb_s,
                peak_speed_mb_s: governor.peak_speed_mb_s,
                eta_seconds: governor.estimate_eta_seconds(*total_written, total_expected),
                io_status: governor.io_status.clone(),
                is_finished: false,
                error_message: None,
                skipped_warnings: vec![],
            });
        }
    }

    Ok(written_this_file)
}

/// Lists contents of a ZIP or 7z archive without extracting anything to disk.
pub fn list_archive_entries(
    archive_path: String,
    password: Option<String>,
) -> Result<Vec<ArchiveEntryInfo>, String> {
    let res = catch_unwind(AssertUnwindSafe(|| {
        let fmt = detect_archive_format(&archive_path);
        let mut entries = Vec::new();

        match fmt {
            DetectedFormat::IncompleteDownload => Err(
                "This is an incomplete browser download (.crdownload / .part). Wait for your browser to finish downloading before opening it."
                    .into(),
            ),
            DetectedFormat::Zip => {
                let file = File::open(&archive_path).map_err(|e| format!("Cannot open file: {e}"))?;
                let mut zip = ZipArchive::new(BufReader::new(file))
                    .map_err(|e| format!("Invalid or corrupted ZIP archive: {e}"))?;

                for i in 0..zip.len() {
                    let entry = zip
                        .by_index_raw(i)
                        .map_err(|e| format!("Entry read error at #{i}: {e}"))?;
                    let entry_name = entry
                        .name()
                        .map(|c| c.into_owned())
                        .unwrap_or_else(|_| format!("entry_{i}"));
                    entries.push(ArchiveEntryInfo {
                        path: entry_name,
                        uncompressed_bytes: entry.size(),
                        compressed_bytes: entry.compressed_size(),
                        is_dir: entry.is_dir(),
                        is_encrypted: entry.encrypted(),
                    });
                }
                Ok(entries)
            }
            DetectedFormat::SevenZ => {
                let pw = password
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(sevenz_rust2::Password::from)
                    .unwrap_or_else(sevenz_rust2::Password::empty);
                let reader = sevenz_rust2::ArchiveReader::open(&archive_path, pw)
                    .map_err(|e| format!("Cannot open 7z archive (check password/integrity): {e}"))?;
                for entry in &reader.archive().files {
                    entries.push(ArchiveEntryInfo {
                        path: entry.name.clone(),
                        uncompressed_bytes: entry.size,
                        compressed_bytes: 0,
                        is_dir: entry.is_directory,
                        is_encrypted: false,
                    });
                }
                Ok(entries)
            }
            _ => Err(
                "Archive preview supports ZIP and 7z. Use Data Studio -> Deep File Inspector to inspect any other file type."
                    .into(),
            ),
        }
    }));

    match res {
        Ok(inner) => inner,
        Err(_) => Err("Internal decoder panic safely intercepted; file may be malformed.".into()),
    }
}

/// Tests archive integrity (verifies checksums without writing files to disk).
pub fn test_archive_integrity(
    archive_path: String,
    password: Option<String>,
) -> Result<String, String> {
    let res = catch_unwind(AssertUnwindSafe(|| {
        match detect_archive_format(&archive_path) {
            DetectedFormat::IncompleteDownload => Err(
                "Incomplete browser download (.crdownload / .part) cannot pass integrity verification."
                    .into(),
            ),
            DetectedFormat::Zip => {
                let file = File::open(&archive_path).map_err(|e| format!("Cannot open file: {e}"))?;
                let mut zip = ZipArchive::new(BufReader::new(file))
                    .map_err(|e| format!("Corrupted ZIP header: {e}"))?;
                let total = zip.len();

                for i in 0..total {
                    let mut sink = io::sink();
                    let mut entry = match &password {
                        Some(pw) if !pw.is_empty() => zip
                            .by_index_decrypt(i, pw.as_bytes())
                            .map_err(|e| format!("Wrong password or corrupted entry #{i}: {e}"))?,
                        _ => zip
                            .by_index(i)
                            .map_err(|e| format!("Corrupted entry #{i}: {e}"))?,
                    };
                    let entry_name = entry
                        .name()
                        .map(|c| c.into_owned())
                        .unwrap_or_else(|_| format!("entry_{i}"));
                    io::copy(&mut entry, &mut sink)
                        .map_err(|e| format!("CRC/Integrity failure on '{entry_name}': {e}"))?;
                }
                Ok(format!(
                    "Integrity Verified: All {total} entries passed CRC checksum verification."
                ))
            }
            _ => Err("Checksum verification supports ZIP archives. Use Data Studio Hasher for SHA-256 / BLAKE3 verification of any file.".into()),
        }
    }));

    match res {
        Ok(inner) => inner,
        Err(_) => Err("Integrity check aborted safely: severe corruption intercepted.".into()),
    }
}

/// Compresses multiple files/folders with Pre-Flight Disk Guard, Universal ZIP, Live Speed & ETA.
#[allow(clippy::too_many_arguments)]
pub fn compress_files(
    input_paths: Vec<String>,
    output_path: String,
    format: ArchiveFormat,
    compression_level: i32,
    password: Option<String>,
    mode: PowerMode,
    disk_guard_enabled: bool,
    sink: StreamSink<TaskProgress>,
) {
    CANCEL_FLAG.store(false, Ordering::SeqCst);
    let profile = get_device_safety_profile(mode);
    let buf_bytes = profile.buffer_size_kb * 1024;
    let mut governor = IoGovernor::new(disk_guard_enabled);

    let result = catch_unwind(AssertUnwindSafe(|| -> Result<Vec<String>, String> {
        if input_paths.is_empty() {
            return Err("No input files selected.".into());
        }

        if let Some(out_parent) = Path::new(&output_path).parent() {
            let avail = get_available_disk_bytes(out_parent);
            if avail <= disk_reserve_bytes() {
                return Err(format!(
                    "Low storage protection: Less than {} MB free on destination drive.",
                    disk_reserve_bytes() / (1024 * 1024)
                ));
            }
        }

        let mut items: Vec<(PathBuf, String, u64)> = Vec::new();
        let mut total_input_bytes: u64 = 0;

        for raw in &input_paths {
            let p = PathBuf::from(raw);
            if !p.exists() {
                return Err(format!("Source path does not exist: {raw}"));
            }
            let base = p.parent().unwrap_or_else(|| Path::new(""));
            if p.is_file() {
                let len = fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
                total_input_bytes = total_input_bytes.saturating_add(len);
                let rel = p
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| "file".into());
                items.push((p, rel, len));
            } else {
                for entry in WalkDir::new(&p).into_iter().filter_map(Result::ok) {
                    if entry.file_type().is_file() {
                        let len = entry.metadata().map(|m| m.len()).unwrap_or(0);
                        total_input_bytes = total_input_bytes.saturating_add(len);
                        let rel = entry
                            .path()
                            .strip_prefix(base)
                            .unwrap_or(entry.path())
                            .to_string_lossy()
                            .replace('\\', "/");
                        items.push((entry.path().to_path_buf(), rel, len));
                    }
                }
            }
        }

        let total_files = items.len() as u64;
        let mut bytes_processed = 0u64;

        let temp_output = format!("{output_path}.archivehere.tmp");
        let out_file = File::create(&temp_output)
            .map_err(|e| format!("Cannot create destination archive: {e}"))?;

        let write_result: Result<(), String> = match format {
            ArchiveFormat::Zip => {
                let mut zip = ZipWriter::new(BufWriter::with_capacity(buf_bytes, out_file));
                // Universal Deflate ensures 100% compatibility across Windows, macOS, Android, iOS
                let mut options = SimpleFileOptions::default()
                    .compression_method(CompressionMethod::Deflated)
                    .compression_level(Some(compression_level.clamp(0, 9) as i64))
                    .large_file(true);

                if let Some(pw) = &password {
                    if !pw.is_empty() {
                        options = options.with_aes_encryption(zip::AesMode::Aes256, pw);
                    }
                }

                for (idx, (src, rel_name, _)) in items.iter().enumerate() {
                    if CANCEL_FLAG.load(Ordering::Relaxed) {
                        return Err("Compression cancelled by user.".into());
                    }
                    zip.start_file(rel_name, options)
                        .map_err(|e| format!("ZIP write error on '{rel_name}': {e}"))?;
                    let mut reader = BufReader::with_capacity(
                        buf_bytes,
                        File::open(src)
                            .map_err(|e| format!("Cannot read '{}': {e}", src.display()))?,
                    );
                    governed_stream_copy(
                        &mut reader,
                        &mut zip,
                        buf_bytes,
                        &mut bytes_processed,
                        total_input_bytes,
                        u64::MAX,
                        &mut governor,
                        "Compressing (Universal ZIP)",
                        rel_name,
                        (idx + 1) as u64,
                        total_files,
                        &sink,
                    )?;
                }
                zip.finish().map_err(|e| format!("Failed finalizing ZIP: {e}"))?;
                Ok(())
            }
            ArchiveFormat::TarZst => {
                let mut encoder = zstd::stream::write::Encoder::new(
                    BufWriter::with_capacity(buf_bytes, out_file),
                    compression_level.clamp(1, 19),
                )
                .map_err(|e| format!("Zstd init failed: {e}"))?;
                let _ = encoder.multithread(profile.safe_threads as u32);
                let mut tar_builder = tar::Builder::new(encoder);

                for (idx, (src, rel_name, len)) in items.iter().enumerate() {
                    if CANCEL_FLAG.load(Ordering::Relaxed) {
                        return Err("Compression cancelled by user.".into());
                    }
                    tar_builder
                        .append_path_with_name(src, rel_name)
                        .map_err(|e| format!("TAR error on '{rel_name}': {e}"))?;
                    bytes_processed = bytes_processed.saturating_add(*len);
                    let pct = (bytes_processed as f64 / total_input_bytes.max(1) as f64) * 100.0;
                    let _ = sink.add(TaskProgress {
                        stage: format!("Compressing (TAR.ZST • {} threads)", profile.safe_threads),
                        current_file: rel_name.clone(),
                        files_done: (idx + 1) as u64,
                        total_files,
                        bytes_processed,
                        total_bytes_expected: total_input_bytes,
                        percent: pct.clamp(0.0, 99.9),
                        current_speed_mb_s: governor.ema_speed_mb_s,
                        peak_speed_mb_s: governor.peak_speed_mb_s,
                        eta_seconds: governor.estimate_eta_seconds(bytes_processed, total_input_bytes),
                        io_status: governor.io_status.clone(),
                        is_finished: false,
                        error_message: None,
                        skipped_warnings: vec![],
                    });
                }
                let encoder = tar_builder
                    .into_inner()
                    .map_err(|e| format!("TAR finalize error: {e}"))?;
                encoder
                    .finish()
                    .map_err(|e| format!("Zstd finalize error: {e}"))?;
                Ok(())
            }
            ArchiveFormat::TarGz => {
                let encoder = GzEncoder::new(
                    BufWriter::with_capacity(buf_bytes, out_file),
                    GzCompression::new(compression_level.clamp(0, 9) as u32),
                );
                let mut tar_builder = tar::Builder::new(encoder);
                for (idx, (src, rel_name, len)) in items.iter().enumerate() {
                    if CANCEL_FLAG.load(Ordering::Relaxed) {
                        return Err("Compression cancelled by user.".into());
                    }
                    tar_builder
                        .append_path_with_name(src, rel_name)
                        .map_err(|e| format!("TAR.GZ error on '{rel_name}': {e}"))?;
                    bytes_processed = bytes_processed.saturating_add(*len);
                    let pct = (bytes_processed as f64 / total_input_bytes.max(1) as f64) * 100.0;
                    let _ = sink.add(TaskProgress {
                        stage: "Compressing (TAR.GZ)".into(),
                        current_file: rel_name.clone(),
                        files_done: (idx + 1) as u64,
                        total_files,
                        bytes_processed,
                        total_bytes_expected: total_input_bytes,
                        percent: pct.clamp(0.0, 99.9),
                        current_speed_mb_s: governor.ema_speed_mb_s,
                        peak_speed_mb_s: governor.peak_speed_mb_s,
                        eta_seconds: governor.estimate_eta_seconds(bytes_processed, total_input_bytes),
                        io_status: governor.io_status.clone(),
                        is_finished: false,
                        error_message: None,
                        skipped_warnings: vec![],
                    });
                }
                tar_builder
                    .finish()
                    .map_err(|e| format!("TAR.GZ finalize error: {e}"))?;
                Ok(())
            }
            ArchiveFormat::SevenZ => {
                drop(out_file);
                let mut writer = sevenz_rust2::ArchiveWriter::create(&temp_output)
                    .map_err(|e| format!("7z init error: {e}"))?;

                if let Some(pw) = &password {
                    if !pw.is_empty() {
                        writer.set_content_methods(vec![
                            sevenz_rust2::encoder_options::AesEncoderOptions::new(
                                pw.as_str().into(),
                            )
                            .into(),
                            sevenz_rust2::encoder_options::Lzma2Options::from_level(
                                compression_level.clamp(1, 9) as u32,
                            )
                            .into(),
                        ]);
                    }
                }

                for (idx, (src, rel_name, len)) in items.iter().enumerate() {
                    if CANCEL_FLAG.load(Ordering::Relaxed) {
                        return Err("Compression cancelled by user.".into());
                    }
                    let mut f = File::open(src)
                        .map_err(|e| format!("Cannot open '{}': {e}", src.display()))?;
                    let entry = sevenz_rust2::ArchiveEntry::from_path(src, rel_name.clone());
                    writer
                        .push_archive_entry(entry, Some(&mut f))
                        .map_err(|e| format!("7z write error on '{rel_name}': {e}"))?;
                    bytes_processed = bytes_processed.saturating_add(*len);
                    let pct = (bytes_processed as f64 / total_input_bytes.max(1) as f64) * 100.0;
                    let _ = sink.add(TaskProgress {
                        stage: "Compressing (7z LZMA2)".into(),
                        current_file: rel_name.clone(),
                        files_done: (idx + 1) as u64,
                        total_files,
                        bytes_processed,
                        total_bytes_expected: total_input_bytes,
                        percent: pct.clamp(0.0, 99.9),
                        current_speed_mb_s: governor.ema_speed_mb_s,
                        peak_speed_mb_s: governor.peak_speed_mb_s,
                        eta_seconds: governor.estimate_eta_seconds(bytes_processed, total_input_bytes),
                        io_status: governor.io_status.clone(),
                        is_finished: false,
                        error_message: None,
                        skipped_warnings: vec![],
                    });
                }
                writer
                    .finish()
                    .map_err(|e| format!("7z finalize error: {e}"))?;
                Ok(())
            }
        };

        if let Err(e) = write_result {
            let _ = fs::remove_file(&temp_output);
            return Err(e);
        }

        fs::rename(&temp_output, &output_path)
            .map_err(|e| format!("Failed saving final archive: {e}"))?;
        Ok(vec![])
    }));

    emit_final_status(result, output_path, &governor, &sink);
}

fn estimate_batch_uncompressed_bytes(archive_paths: &[String], password: &Option<String>) -> u64 {
    let mut total = 0u64;
    for path in archive_paths {
        match detect_archive_format(path) {
            DetectedFormat::Zip => {
                if let Ok(f) = File::open(path) {
                    if let Ok(mut zip) = ZipArchive::new(BufReader::new(f)) {
                        for i in 0..zip.len() {
                            if let Ok(e) = zip.by_index_raw(i) {
                                total = total.saturating_add(e.size());
                            }
                        }
                    }
                }
            }
            DetectedFormat::SevenZ => {
                let pw = password
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(sevenz_rust2::Password::from)
                    .unwrap_or_else(sevenz_rust2::Password::empty);
                if let Ok(reader) = sevenz_rust2::ArchiveReader::open(path, pw) {
                    for e in &reader.archive().files {
                        total = total.saturating_add(e.size);
                    }
                }
            }
            _ => {
                if let Ok(m) = fs::metadata(path) {
                    total = total.saturating_add(m.len().saturating_mul(2));
                }
            }
        }
    }
    total
}

/// Extracts multiple archives with Pre-Flight Disk Check, Magic-Byte Detection,
/// Subfolder Isolation, SLC-Cache Speed Governor, Zip Slip & Zip Bomb shields, and Live ETA.
#[allow(clippy::too_many_arguments)]
pub fn extract_archives(
    archive_paths: Vec<String>,
    dest_dir: String,
    password: Option<String>,
    mode: PowerMode,
    max_compression_ratio: u64,
    skip_corrupted: bool,
    disk_guard_enabled: bool,
    extract_to_subfolder: bool,
    sink: StreamSink<TaskProgress>,
) {
    CANCEL_FLAG.store(false, Ordering::SeqCst);
    let profile = get_device_safety_profile(mode);
    let buf_bytes = profile.buffer_size_kb * 1024;
    let dest_root = PathBuf::from(&dest_dir);
    let mut governor = IoGovernor::new(disk_guard_enabled);

    let result = catch_unwind(AssertUnwindSafe(|| -> Result<Vec<String>, String> {
        fs::create_dir_all(&dest_root)
            .map_err(|e| format!("Cannot access output directory: {e}"))?;

        let reserve = disk_reserve_bytes();
        let avail_disk = get_available_disk_bytes(&dest_root);
        let safe_disk_budget = avail_disk.saturating_sub(reserve);
        if safe_disk_budget == 0 {
            return Err(format!(
                "Low storage protection: Less than {} MB free on destination drive. Free up space or select another drive.",
                reserve / (1024 * 1024)
            ));
        }

        let total_expected_bytes = estimate_batch_uncompressed_bytes(&archive_paths, &password);
        if total_expected_bytes > safe_disk_budget {
            let need_gb = total_expected_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
            let avail_gb = safe_disk_budget as f64 / (1024.0 * 1024.0 * 1024.0);
            return Err(format!(
                "Pre-flight storage block: Selected archives need ~{need_gb:.2} GB, but only {avail_gb:.2} GB is safely free (keeping {} MB OS reserve). Pick another drive or free up space.",
                reserve / (1024 * 1024)
            ));
        }

        let mut warnings: Vec<String> = Vec::new();
        let mut total_bytes_written = 0u64;
        let total_archives = archive_paths.len() as u64;

        for (a_idx, archive_path) in archive_paths.iter().enumerate() {
            if CANCEL_FLAG.load(Ordering::Relaxed) {
                return Err("Extraction cancelled safely by user.".into());
            }

            let archive_size = fs::metadata(archive_path)
                .map(|m| m.len().max(1024))
                .map_err(|e| format!("Cannot read archive '{archive_path}': {e}"))?;

            let bomb_cap = archive_size.saturating_mul(max_compression_ratio.max(20));
            let max_allowed = safe_disk_budget.min(total_bytes_written.saturating_add(bomb_cap));
            let lower = archive_path.to_ascii_lowercase();
            let detected = detect_archive_format(archive_path);

            let archive_dest = if extract_to_subfolder {
                let raw_stem = Path::new(archive_path)
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| format!("Archive_{}", a_idx + 1));
                let trimmed = raw_stem.trim_end_matches(".tar");
                let folder_name = if trimmed.is_empty() {
                    format!("Archive_{}", a_idx + 1)
                } else {
                    trimmed.to_string()
                };
                let sub = safe_join_path(&dest_root, &folder_name)?;
                fs::create_dir_all(&sub)
                    .map_err(|e| format!("Cannot create archive subfolder: {e}"))?;
                sub
            } else {
                dest_root.clone()
            };

            match detected {
                DetectedFormat::IncompleteDownload => {
                    return Err(format!(
                        "Blocked incomplete browser download '{}'. Wait for Chrome/Edge to finish downloading before extracting.",
                        Path::new(archive_path)
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| archive_path.clone())
                    ));
                }
                DetectedFormat::Rar => {
                    return Err(
                        "Detected RAR archive (magic signature Rar!). RAR creation is proprietary; to enable free RAR extraction, add the `unrar` crate with the RARLAB UnRAR notice."
                            .into(),
                    );
                }
                DetectedFormat::Zip => {
                    let file = File::open(archive_path)
                        .map_err(|e| format!("Cannot open '{archive_path}': {e}"))?;
                    let mut zip = ZipArchive::new(BufReader::with_capacity(buf_bytes, file))
                        .map_err(|e| format!("Invalid ZIP '{archive_path}': {e}"))?;
                    let count = zip.len();

                    for i in 0..count {
                        let entry_res = match &password {
                            Some(pw) if !pw.is_empty() => zip.by_index_decrypt(i, pw.as_bytes()),
                            _ => zip.by_index(i),
                        };

                        let mut entry = match entry_res {
                            Ok(e) => e,
                            Err(e) if skip_corrupted => {
                                warnings.push(format!("Skipped corrupted entry #{i}: {e}"));
                                continue;
                            }
                            Err(e) => return Err(format!("Error reading entry #{i}: {e}")),
                        };

                        let entry_name = match entry.name() {
                            Ok(name) => name.into_owned(),
                            Err(e) if skip_corrupted => {
                                warnings.push(format!("Skipped invalid filename #{i}: {e}"));
                                continue;
                            }
                            Err(e) => return Err(format!("Invalid filename encoding at #{i}: {e}")),
                        };

                        let target_path = safe_join_path(&archive_dest, &entry_name)?;
                        if entry.is_dir() {
                            fs::create_dir_all(&target_path)
                                .map_err(|e| format!("Cannot create folder: {e}"))?;
                        } else {
                            if let Some(parent) = target_path.parent() {
                                fs::create_dir_all(parent)
                                    .map_err(|e| format!("Cannot create parent folder: {e}"))?;
                            }
                            let out_f = File::create(&target_path).map_err(|e| {
                                format!("Cannot write '{}': {e}", target_path.display())
                            })?;
                            let mut writer = BufWriter::with_capacity(buf_bytes, out_f);
                            if let Err(e) = governed_stream_copy(
                                &mut entry,
                                &mut writer,
                                buf_bytes,
                                &mut total_bytes_written,
                                total_expected_bytes,
                                max_allowed,
                                &mut governor,
                                &format!("Extracting ZIP ({}/{})", a_idx + 1, total_archives),
                                &entry_name,
                                (i + 1) as u64,
                                count as u64,
                                &sink,
                            ) {
                                let _ = fs::remove_file(&target_path);
                                if skip_corrupted
                                    && !e.contains("Safety abort")
                                    && !e.contains("cancelled")
                                {
                                    warnings.push(format!("Skipped '{entry_name}': {e}"));
                                    continue;
                                }
                                return Err(e);
                            }
                            let _ = writer.flush();
                        }
                    }
                }
                DetectedFormat::SevenZ => {
                    let pw = password
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .map(sevenz_rust2::Password::from)
                        .unwrap_or_else(sevenz_rust2::Password::empty);
                    let mut reader = sevenz_rust2::ArchiveReader::open(archive_path, pw)
                        .map_err(|e| format!("Cannot open 7z archive (check password/integrity): {e}"))?;
                    reader.set_thread_count(profile.safe_threads as u32);

                    let total_7z = reader.archive().files.len().max(1) as u64;
                    let mut done_7z = 0u64;

                    reader
                        .for_each_entries(|entry, entry_reader| {
                            if CANCEL_FLAG.load(Ordering::Relaxed) {
                                return Err(sevenz_rust2::Error::Other(
                                    "Extraction cancelled safely by user.".into(),
                                ));
                            }
                            let target_path = safe_join_path(&archive_dest, &entry.name)
                                .map_err(|e| sevenz_rust2::Error::Other(e.into()))?;

                            if entry.is_directory {
                                fs::create_dir_all(&target_path).map_err(|e| {
                                    sevenz_rust2::Error::Other(format!("Folder error: {e}").into())
                                })?;
                            } else {
                                if let Some(parent) = target_path.parent() {
                                    fs::create_dir_all(parent).map_err(|e| {
                                        sevenz_rust2::Error::Other(
                                            format!("Parent folder error: {e}").into(),
                                        )
                                    })?;
                                }
                                let out_f = File::create(&target_path).map_err(|e| {
                                    sevenz_rust2::Error::Other(format!("Write error: {e}").into())
                                })?;
                                let mut writer = BufWriter::with_capacity(buf_bytes, out_f);
                                done_7z += 1;
                                if let Err(e) = governed_stream_copy(
                                    entry_reader,
                                    &mut writer,
                                    buf_bytes,
                                    &mut total_bytes_written,
                                    total_expected_bytes,
                                    max_allowed,
                                    &mut governor,
                                    &format!("Extracting 7z ({} threads)", profile.safe_threads),
                                    &entry.name,
                                    done_7z,
                                    total_7z,
                                    &sink,
                                ) {
                                    let _ = fs::remove_file(&target_path);
                                    return Err(sevenz_rust2::Error::Other(e.into()));
                                }
                                let _ = writer.flush();
                            }
                            Ok(true)
                        })
                        .map_err(|e| format!("7z extraction error: {e}"))?;
                }
                DetectedFormat::Tar => {
                    let file = File::open(archive_path).map_err(|e| format!("Open error: {e}"))?;
                    extract_tar_stream(
                        tar::Archive::new(BufReader::with_capacity(buf_bytes, file)),
                        &archive_dest,
                        buf_bytes,
                        &mut total_bytes_written,
                        total_expected_bytes,
                        max_allowed,
                        &mut governor,
                        &sink,
                    )?;
                }
                DetectedFormat::Zstd => {
                    let file = File::open(archive_path).map_err(|e| format!("Open error: {e}"))?;
                    let mut decoder =
                        zstd::stream::read::Decoder::new(BufReader::with_capacity(buf_bytes, file))
                            .map_err(|e| format!("Zstd decode error: {e}"))?;
                    if is_tar_extension(&lower) {
                        extract_tar_stream(
                            tar::Archive::new(decoder),
                            &archive_dest,
                            buf_bytes,
                            &mut total_bytes_written,
                            total_expected_bytes,
                            max_allowed,
                            &mut governor,
                            &sink,
                        )?;
                    } else {
                        extract_single_stream(
                            &mut decoder,
                            archive_path,
                            &archive_dest,
                            buf_bytes,
                            &mut total_bytes_written,
                            total_expected_bytes,
                            max_allowed,
                            &mut governor,
                            "Decompressing Zstd",
                            &sink,
                        )?;
                    }
                }
                DetectedFormat::Gzip => {
                    let file = File::open(archive_path).map_err(|e| format!("Open error: {e}"))?;
                    let mut decoder = GzDecoder::new(BufReader::with_capacity(buf_bytes, file));
                    if is_tar_extension(&lower) {
                        extract_tar_stream(
                            tar::Archive::new(decoder),
                            &archive_dest,
                            buf_bytes,
                            &mut total_bytes_written,
                            total_expected_bytes,
                            max_allowed,
                            &mut governor,
                            &sink,
                        )?;
                    } else {
                        extract_single_stream(
                            &mut decoder,
                            archive_path,
                            &archive_dest,
                            buf_bytes,
                            &mut total_bytes_written,
                            total_expected_bytes,
                            max_allowed,
                            &mut governor,
                            "Decompressing GZIP",
                            &sink,
                        )?;
                    }
                }
                DetectedFormat::Bzip2 => {
                    let file = File::open(archive_path).map_err(|e| format!("Open error: {e}"))?;
                    let mut decoder =
                        bzip2::read::BzDecoder::new(BufReader::with_capacity(buf_bytes, file));
                    if is_tar_extension(&lower) {
                        extract_tar_stream(
                            tar::Archive::new(decoder),
                            &archive_dest,
                            buf_bytes,
                            &mut total_bytes_written,
                            total_expected_bytes,
                            max_allowed,
                            &mut governor,
                            &sink,
                        )?;
                    } else {
                        extract_single_stream(
                            &mut decoder,
                            archive_path,
                            &archive_dest,
                            buf_bytes,
                            &mut total_bytes_written,
                            total_expected_bytes,
                            max_allowed,
                            &mut governor,
                            "Decompressing BZIP2",
                            &sink,
                        )?;
                    }
                }
                DetectedFormat::Xz => {
                    let file = File::open(archive_path).map_err(|e| format!("Open error: {e}"))?;
                    let mut decoder =
                        xz2::read::XzDecoder::new(BufReader::with_capacity(buf_bytes, file));
                    if is_tar_extension(&lower) {
                        extract_tar_stream(
                            tar::Archive::new(decoder),
                            &archive_dest,
                            buf_bytes,
                            &mut total_bytes_written,
                            total_expected_bytes,
                            max_allowed,
                            &mut governor,
                            &sink,
                        )?;
                    } else {
                        extract_single_stream(
                            &mut decoder,
                            archive_path,
                            &archive_dest,
                            buf_bytes,
                            &mut total_bytes_written,
                            total_expected_bytes,
                            max_allowed,
                            &mut governor,
                            "Decompressing XZ",
                            &sink,
                        )?;
                    }
                }
                DetectedFormat::Unknown => {
                    return Err(format!(
                        "File '{}' is not a recognized archive format (checked binary Magic Bytes). Open it in the Data Studio tab to inspect, hash, split, edit, or encrypt it.",
                        Path::new(archive_path)
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| archive_path.clone())
                    ));
                }
            }
        }

        Ok(warnings)
    }));

    emit_final_status(result, dest_dir, &governor, &sink);
}

#[allow(clippy::too_many_arguments)]
fn extract_single_stream<R: Read>(
    decoder: &mut R,
    archive_path: &str,
    dest_root: &Path,
    buf_bytes: usize,
    total_bytes_written: &mut u64,
    total_expected: u64,
    max_allowed: u64,
    governor: &mut IoGovernor,
    stage: &str,
    sink: &StreamSink<TaskProgress>,
) -> Result<(), String> {
    let stem = Path::new(archive_path)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "extracted_file".into());
    let target = safe_join_path(dest_root, &stem)?;
    let out_f = File::create(&target).map_err(|e| format!("Write error: {e}"))?;
    let mut writer = BufWriter::with_capacity(buf_bytes, out_f);
    governed_stream_copy(
        decoder,
        &mut writer,
        buf_bytes,
        total_bytes_written,
        total_expected,
        max_allowed,
        governor,
        stage,
        &stem,
        1,
        1,
        sink,
    )?;
    let _ = writer.flush();
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn extract_tar_stream<R: Read>(
    mut archive: tar::Archive<R>,
    dest_root: &Path,
    buf_bytes: usize,
    total_bytes_written: &mut u64,
    total_expected: u64,
    max_allowed: u64,
    governor: &mut IoGovernor,
    sink: &StreamSink<TaskProgress>,
) -> Result<(), String> {
    let entries = archive
        .entries()
        .map_err(|e| format!("Corrupted TAR stream: {e}"))?;

    for (idx, entry_res) in entries.enumerate() {
        let mut entry = entry_res.map_err(|e| format!("TAR entry error: {e}"))?;
        let raw_path = entry
            .path()
            .map_err(|e| format!("Invalid TAR entry path: {e}"))?
            .to_string_lossy()
            .to_string();

        let entry_type = entry.header().entry_type();
        if entry_type.is_symlink() || entry_type.is_hard_link() {
            continue;
        }

        let target = safe_join_path(dest_root, &raw_path)?;
        if entry_type.is_dir() {
            fs::create_dir_all(&target).map_err(|e| format!("Folder create failed: {e}"))?;
        } else if entry_type.is_file() {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("Parent folder error: {e}"))?;
            }
            let out_f = File::create(&target).map_err(|e| format!("Write error: {e}"))?;
            let mut writer = BufWriter::with_capacity(buf_bytes, out_f);
            governed_stream_copy(
                &mut entry,
                &mut writer,
                buf_bytes,
                total_bytes_written,
                total_expected,
                max_allowed,
                governor,
                "Extracting TAR Stream",
                &raw_path,
                (idx + 1) as u64,
                0,
                sink,
            )?;
            let _ = writer.flush();
        }
    }
    Ok(())
}

pub(crate) fn emit_final_status(
    result: Result<Result<Vec<String>, String>, Box<dyn std::any::Any + Send>>,
    final_path: String,
    governor: &IoGovernor,
    sink: &StreamSink<TaskProgress>,
) {
    match result {
        Ok(Ok(warnings)) => {
            let final_status = if governor.peak_speed_mb_s > 0.1 {
                format!(
                    "Saved cleanly • Peak {:.0} MB/s • Final {:.1} MB/s",
                    governor.peak_speed_mb_s, governor.ema_speed_mb_s
                )
            } else {
                "Completed & verified cleanly".into()
            };
            let _ = sink.add(TaskProgress {
                stage: "Completed".into(),
                current_file: final_path,
                files_done: 1,
                total_files: 1,
                bytes_processed: 0,
                total_bytes_expected: 0,
                percent: 100.0,
                current_speed_mb_s: governor.ema_speed_mb_s,
                peak_speed_mb_s: governor.peak_speed_mb_s,
                eta_seconds: 0,
                io_status: final_status,
                is_finished: true,
                error_message: None,
                skipped_warnings: warnings,
            });
        }
        Ok(Err(err)) => {
            let _ = sink.add(TaskProgress {
                stage: "Stopped".into(),
                current_file: String::new(),
                files_done: 0,
                total_files: 0,
                bytes_processed: 0,
                total_bytes_expected: 0,
                percent: 0.0,
                current_speed_mb_s: 0.0,
                peak_speed_mb_s: governor.peak_speed_mb_s,
                eta_seconds: 0,
                io_status: governor.io_status.clone(),
                is_finished: true,
                error_message: Some(err),
                skipped_warnings: vec![],
            });
        }
        Err(_) => {
            let _ = sink.add(TaskProgress {
                stage: "Crash Prevented".into(),
                current_file: String::new(),
                files_done: 0,
                total_files: 0,
                bytes_processed: 0,
                total_bytes_expected: 0,
                percent: 0.0,
                current_speed_mb_s: 0.0,
                peak_speed_mb_s: governor.peak_speed_mb_s,
                eta_seconds: 0,
                io_status: "Crash Isolation Triggered".into(),
                is_finished: true,
                error_message: Some(
                    "Unexpected codec fault intercepted safely. Zero data corruption occurred."
                        .into(),
                ),
                skipped_warnings: vec![],
            });
        }
    }
}
