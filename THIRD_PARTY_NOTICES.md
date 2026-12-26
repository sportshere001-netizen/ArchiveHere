# Third-Party Open-Source Notices & License Audit

**Project:** ArchiveHere (Apache License 2.0)
**Publisher:** Netizen Here Lab (`sportshere001-netizen`)

All direct Flutter/Dart and Rust dependencies bundled in ArchiveHere have been audited for compatibility with the **Apache License 2.0** and strict FOSS store distribution (including F-Droid). **Zero GPL, LGPL, AGPL, or proprietary closed-source libraries are included.**

## 1. Flutter / Dart Direct Dependencies

| Package | License | Apache-2.0 Compatible | Purpose |
| :--- | :--- | :---: | :--- |
| Flutter SDK | BSD-3-Clause | Yes | Cross-platform UI framework |
| `file_picker` | MIT | Yes | Native OS file & folder picker dialogs |
| `path_provider` | BSD-3-Clause | Yes | Platform-safe local storage directory resolution |
| `path` | BSD-3-Clause | Yes | Cross-platform path manipulation |
| `flutter_rust_bridge` | MIT | Yes | Type-safe Dart ↔ Rust FFI bridge |
| `flutter_launcher_icons` *(dev-only)* | MIT | Yes | Build-time platform icon generation (not shipped in runtime binary) |

## 2. Rust Native Engine Direct Dependencies

| Crate | License | Apache-2.0 Compatible | Purpose |
| :--- | :--- | :---: | :--- |
| `zip` | MIT | Yes | Universal ZIP (Deflate + AES-256) read/write |
| `sevenz-rust2` | Apache-2.0 | Yes | Pure-Rust 7z (LZMA2 + AES-256) read/write |
| `tar` | MIT OR Apache-2.0 | Yes | TAR container streaming |
| `flate2` | MIT OR Apache-2.0 | Yes | GZIP / Deflate compression streams |
| `zstd` (`zstdmt`) | MIT (Rust wrapper) / BSD-3-Clause (libzstd) | Yes | Multithreaded Zstandard compression/decompression |
| `bzip2` | MIT OR Apache-2.0 | Yes | BZIP2 stream decompression |
| `xz2` | MIT OR Apache-2.0 | Yes | XZ / LZMA stream decompression |
| `rayon` | MIT OR Apache-2.0 | Yes | Safe CPU thread parallelism |
| `walkdir` | Unlicense OR MIT | Yes | Recursive directory traversal |
| `thiserror` | MIT OR Apache-2.0 | Yes | Structured Rust error types |
| `sysinfo` (`apple-app-store`) | MIT | Yes | Runtime CPU, RAM, and free-disk inspection |
| `sha2` | MIT OR Apache-2.0 | Yes | SHA-256 & SHA-512 cryptographic hashing |
| `hmac` | MIT OR Apache-2.0 | Yes | HMAC primitive for PBKDF2 |
| `pbkdf2` | MIT OR Apache-2.0 | Yes | 600,000-round PBKDF2-HMAC-SHA256 key derivation |
| `blake3` | CC0-1.0 OR Apache-2.0 OR Apache-2.0 WITH LLVM-exception | Yes | High-speed SIMD cryptographic hashing |
| `chacha20poly1305` | Apache-2.0 OR MIT | Yes | Authenticated XChaCha20-Poly1305 file vault |
| `getrandom` | MIT OR Apache-2.0 | Yes | OS cryptographic randomness (CSPRNG) |
| `zeroize` | Apache-2.0 OR MIT | Yes | Secure RAM wiping of passwords and derived keys |
| `serde_json` | MIT OR Apache-2.0 | Yes | JSON parsing, formatting, and minifying |
| `csv` | Unlicense OR MIT | Yes | CSV parsing and JSON ↔ CSV conversion |

## 3. Proprietary Formats Explicitly Excluded
- **RAR Creation & UnRAR Binary:** Excluded from the default open-source build so ArchiveHere remains 100% OSI-approved open source with zero proprietary license encumbrances worldwide.

## 4. Transitive License Generation
To regenerate a complete list of every transitive Rust and Dart dependency license from source:

```powershell
# Rust transitive license audit (optional cargo-license tool)
cargo install cargo-license
cargo license --manifest-path rust/Cargo.toml
```
