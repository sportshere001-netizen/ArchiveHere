// rust/src/audit_tests.rs
#[cfg(test)]
mod tests {
    use std::fs::{self, File};
    use std::io::Write;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    use crate::api::archiver::{
        get_device_safety_profile, list_archive_entries, test_archive_integrity, PowerMode,
    };
    use crate::api::data_studio::{
        compute_file_hashes, inspect_file_deep, process_structured_text, read_text_file_safe,
        save_text_file_atomic, DataTextOp,
    };

    fn temp_test_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("archivehere_audit_{tag}_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn hardware_safety_profile_bounds() {
        let eco = get_device_safety_profile(PowerMode::Eco);
        let bal = get_device_safety_profile(PowerMode::Balanced);
        let perf = get_device_safety_profile(PowerMode::Performance);

        assert!(eco.safe_threads >= 1 && eco.safe_threads <= eco.total_cores);
        assert!(bal.safe_threads >= 1 && bal.safe_threads <= bal.total_cores);
        assert!(perf.safe_threads >= 1 && perf.safe_threads <= perf.total_cores);
        assert!(bal.disk_reserve_mb >= 500);
        assert!(bal.buffer_size_kb >= 64);
    }

    #[test]
    fn blocks_incomplete_browser_downloads() {
        let dir = temp_test_dir("crdownload");
        let p = dir.join("Unconfirmed 12345.crdownload");
        fs::write(&p, b"PK\x03\x04partial").unwrap();

        let report = inspect_file_deep(p.to_string_lossy().to_string()).unwrap();
        assert!(report.is_incomplete_download);

        let list_res = list_archive_entries(p.to_string_lossy().to_string(), None);
        assert!(list_res.is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cryptographic_hash_known_vectors() {
        let dir = temp_test_dir("hash");
        let p = dir.join("vector.txt");
        fs::write(&p, b"hello world").unwrap();

        let expected_sha256 = "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9";
        let rep = compute_file_hashes(
            p.to_string_lossy().to_string(),
            Some(expected_sha256.to_string()),
            PowerMode::Balanced,
        )
        .unwrap();

        assert_eq!(rep.sha256, expected_sha256);
        assert_eq!(rep.matches_expected, Some(true));

        let mismatch = compute_file_hashes(
            p.to_string_lossy().to_string(),
            Some("0000000000000000".to_string()),
            PowerMode::Balanced,
        )
        .unwrap();
        assert_eq!(mismatch.matches_expected, Some(false));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn structured_json_csv_and_atomic_save() {
        let dir = temp_test_dir("json_csv");
        let p = dir.join("data.json");

        let raw_json = r#"[{"name":"Alpha","score":10},{"name":"Beta","score":20}]"#;
        let pretty = process_structured_text(raw_json.into(), DataTextOp::FormatJson).unwrap();
        assert!(pretty.contains('\n'));

        let csv_out = process_structured_text(pretty.clone(), DataTextOp::JsonToCsv).unwrap();
        assert!(csv_out.contains("name,score"));
        assert!(csv_out.contains("Alpha,10"));

        let back_json = process_structured_text(csv_out, DataTextOp::CsvToJson).unwrap();
        assert!(back_json.contains("\"Alpha\""));

        let save_msg = save_text_file_atomic(p.to_string_lossy().to_string(), pretty).unwrap();
        assert!(save_msg.contains("Saved atomically"));

        let loaded = read_text_file_safe(p.to_string_lossy().to_string(), 64).unwrap();
        assert!(loaded.contains("Alpha"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn zip_preview_and_integrity_verification() {
        let dir = temp_test_dir("zip_verify");
        let zip_path = dir.join("sample.zip");

        {
            let file = File::create(&zip_path).unwrap();
            let mut zip = ZipWriter::new(file);
            let opts =
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            zip.start_file("folder/hello.txt", opts).unwrap();
            zip.write_all(b"ArchiveHere integrity test payload").unwrap();
            zip.finish().unwrap();
        }

        let entries = list_archive_entries(zip_path.to_string_lossy().to_string(), None).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, "folder/hello.txt");

        let verify_msg =
            test_archive_integrity(zip_path.to_string_lossy().to_string(), None).unwrap();
        assert!(verify_msg.contains("Integrity Verified"));

        let _ = fs::remove_dir_all(&dir);
    }
}
