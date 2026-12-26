# Testing, Benchmark & Security Audit Report — ArchiveHere

**Version:** `v1.0.0`
**Publisher:** Netizen Here Lab (`sportshere001-netizen`)
**Audit Date:** December 26, 2026

---

## 1. Automated Unit & Security Tests (Reproducible)
Run the automated Dart static analyzer and Rust security/reliability test suite locally or in CI:

```powershell
flutter analyze
cargo test --manifest-path rust/Cargo.toml --lib
```

Covered automated checks (`rust/src/audit_tests.rs`):
- Dynamic CPU thread cap, buffer sizing, and minimum disk reserve bounds across `Eco`, `Balanced`, and `Performance` modes.
- Incomplete browser download rejection (`.crdownload`) during inspection and archive listing.
- SHA-256 / SHA-512 / BLAKE3 known test-vector verification and mismatch detection.
- JSON formatting, JSON ↔ CSV conversion roundtrip, and atomic `.tmp` file save verification.
- Universal Deflate ZIP creation, non-extracting content preview, and CRC integrity verification.

## 2. Offline / Network Traffic Verification Procedure
To independently verify that ArchiveHere performs zero network activity:
1. **Static Manifest Check:**
   - Android: Confirm `tools:node="remove"` on `INTERNET` and `ACCESS_NETWORK_STATE` in `android/app/src/main/AndroidManifest.xml`, and inspect the built APK via `aapt dump permissions ArchiveHere-Android-arm64-v8a.apk`.
   - macOS: Confirm `com.apple.security.network.client` is absent from `macos/Runner/Release.entitlements`.
   - Windows MSIX: Confirm `capabilities` in `pubspec.yaml` excludes `internetClient` and `privateNetworkClientServer`.
2. **Live Traffic Capture (Windows):**
   - Launch Windows **Resource Monitor → Network tab** (or Wireshark / GlassWire).
   - Run compression, extraction, hashing, splitting, and vault encryption in `archive_here.exe`.
   - Confirm `0 B/sec` sent and `0 B/sec` received with zero TCP/UDP sockets opened by `archive_here.exe`.

## 3. Real-Hardware Compatibility Matrix

| Platform | Test Hardware / OS | Verification Status | Observed Result |
| :--- | :--- | :--- | :--- |
| **Windows 11 (x64)** | AMD Ryzen 7 7435HS (8C/16T), 24 GB RAM, NVMe SSD | **Hardware-Tested** | Clean launch, custom icon, multi-GB ZIP extraction, live speed/ETA, incomplete `.crdownload` block, and SLC-cache governor verified. |
| **Android (ARM64/ARMv7/x86_64)** | GitHub Actions `ubuntu-latest` CI | **Experimental (CI-Built)** | Compiles via CI; pending real Android 10–16 device verification before Production Play Store rollout. |
| **Linux (x64)** | GitHub Actions `ubuntu-latest` CI | **Experimental (CI-Built)** | Compiles via CI; pending real desktop Linux hardware verification. |
| **macOS (Apple Silicon / Intel)** | GitHub Actions `macos-latest` CI | **Experimental (CI-Built)** | Compiles via CI; pending real Mac hardware verification. |
| **iOS (ARM64)** | GitHub Actions `macos-latest` CI | **Experimental (CI-Built, Unsigned)** | Compiles unsigned IPA via CI; requires real iPhone/iPad testing and Apple Developer signing for App Store. |

## 4. Real-Hardware Stress & Performance Observations (Windows 11)
- **Multi-GB Video Archive Extraction (NVMe SSD):** Observed peak burst throughput of **246 MB/s**, followed by NVMe SLC write-cache drop to **32.4 MB/s**. Smart Disk Speed Governor automatically engaged (`SLC Cache Drop Detected (246 -> 32 MB/s) • Smart Pacing Active`), keeping UI responsive and completing extraction cleanly with zero crash.
- **Incomplete Browser Download Handling:** Selecting `Unconfirmed 438664.crdownload` was cleanly intercepted with an actionable error message and zero crash.

## 5. Failure Recovery Verification Checklist
- [x] **Mid-Task Cancel:** Clicking `Safe Cancel` halts streaming copy cleanly and removes incomplete `.archivehere.tmp` output files.
- [x] **Low Disk Space:** Pre-flight check blocks extraction if uncompressed archive size would breach the 1 GB desktop (500 MB mobile) safety reserve.
- [x] **Wrong Vault Password / Tampered Bytes:** AEAD authentication rejects modified chunks, truncated files, or appended bytes and deletes the temporary output file.
- [x] **Corrupted ZIP Entry:** With `Resilient Extract` enabled, damaged entries are skipped and reported as warnings while healthy entries extract intact.
