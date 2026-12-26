# ArchiveHere — Offline Data Studio

**Publisher:** Netizen Here Lab (`sportshere001-netizen`)
**License:** Apache License 2.0
**Contact:** `sportshere001@gmail.com`

ArchiveHere is a free, open-source, offline-first file archiver and local data processing studio built with **Flutter** and a memory-safe **Rust** native engine.

---

## Downloads
Download official release packages and verify integrity with `SHA256SUMS.txt` on the **[GitHub Releases](https://github.com/sportshere001-netizen/ArchiveHere/releases)** page.

## Platform Compatibility Matrix

| Platform | Status | Download Asset | Notes |
| :--- | :--- | :--- | :--- |
| **Windows 10 / 11 (x64)** | **Supported (Hardware-Tested)** | `ArchiveHere-Windows-x64.zip` | Tested on Windows 11 x64. Unzip and run `archive_here.exe`. |
| **Android (ARM64 / ARMv7 / x86_64)** | **Experimental (CI-Built)** | `ArchiveHere-Android-arm64-v8a.apk` | Built in CI; not yet verified across physical Android 10–16 devices. |
| **Linux (x64)** | **Experimental (CI-Built)** | `ArchiveHere-Linux-x64.tar.gz` | Built in CI; requires GTK 3 runtime libraries. |
| **macOS (Apple Silicon / Intel)** | **Experimental (CI-Built)** | `ArchiveHere-macOS.zip` | Unsigned CI build; not yet verified on physical Mac hardware. |
| **iOS (ARM64)** | **Experimental (Unsigned IPA)** | `ArchiveHere-iOS-unsigned.ipa` | Unsigned CI build for sideloading only; App Store release requires Apple Developer signing. |

---

## Core Capabilities
- **Archive Hub:**
  - **Compress:** Universal ZIP (Deflate + optional AES-256), 7z (LZMA2 + optional AES-256), multithreaded TAR.ZST, and TAR.GZ.
  - **Extract:** ZIP, 7z, TAR, TAR.ZST, TAR.GZ, TAR.BZ2, TAR.XZ, and standalone `.zst`/`.gz`/`.bz2`/`.xz` streams with binary Magic-Byte detection.
  - **Protections:** Pre-flight free-disk check, 100:1 Zip Bomb limit, Zip Slip path-traversal block, subfolder isolation, incomplete browser download detection (`.crdownload`/`.part`), and resilient skip-corrupted mode.
  - **Smart Disk Speed Governor:** Tracks live MB/s, Peak MB/s, and ETA; auto-paces sustained writes when SSD SLC write cache saturates.
- **Offline Data Studio:**
  - **Deep File Inspector:** Magic-Byte identification and 256-byte hex/ASCII header preview for any file.
  - **Cryptographic Hasher:** Single-pass streaming SHA-256, SHA-512, and BLAKE3 computation & expected-hash verification.
  - **File Splitter & Joiner:** Split large files into fixed-MB `.part001` chunks and recombine them cleanly.
  - **Authenticated Vault (`.ahvault`):** Streaming XChaCha20-Poly1305 encryption with 600,000-round PBKDF2-HMAC-SHA256, AAD chunk/EOF binding, and RAM key wiping (`zeroize`).
  - **Structured Data Editor:** Format/minify JSON, convert JSON ↔ CSV, sort/dedupe lines, and save atomically.

## Known Limitations
1. **RAR Format:** RAR archive creation is proprietary and not supported. RAR extraction is intentionally excluded from the default FOSS build to keep licensing 100% Apache-2.0 and F-Droid compliant.
2. **CPU vs. GPU:** Standard archive compression (Deflate, LZMA2, Zstd) is CPU-bound and does not run on GPUs; ArchiveHere uses CPU multithreading plus hardware SIMD / AES-NI / ARMv8 Crypto where available.
3. **Software Disk Pacing Disclaimer:** The Smart Disk Speed Governor is a software pacing heuristic to reduce OS stutter during SSD cache drops, not a certified hardware/thermal safety guarantee.
4. **Mobile Output Path:** On Android and iOS, outputs are saved to the app-accessible `ArchiveHere_Output` directory to avoid OS scoped-storage `content://` URI failures.
5. **In-Memory Text Editor Cap:** The Structured Data Editor limits files to 4 MB (max 10 MB engine cap) to keep RAM usage predictable.
6. **Unsigned Direct Downloads:** GitHub Releases binaries are unsigned until code-signing certificates are added; Windows SmartScreen and macOS Gatekeeper may display standard unknown-publisher prompts. Verify downloads against `SHA256SUMS.txt`.

## Build From Source

```powershell
# Prerequisites: Flutter SDK (stable), Rust (rustup), LLVM/Clang, and platform C++ toolchain
git clone https://github.com/sportshere001-netizen/ArchiveHere.git
cd ArchiveHere

flutter pub get
flutter analyze
cargo test --manifest-path rust/Cargo.toml --lib
flutter build windows --release
```

## Legal, Security & Audit Documentation
- [LICENSE](LICENSE) (Apache License 2.0)
- [PRIVACY_POLICY.md](PRIVACY_POLICY.md)
- [TERMS_OF_USE.md](TERMS_OF_USE.md)
- [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)
- [SECURITY.md](SECURITY.md)
- [TESTING_AND_AUDIT.md](TESTING_AND_AUDIT.md)
