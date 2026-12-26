# Security Policy — ArchiveHere

**Publisher:** Netizen Here Lab (`sportshere001-netizen`)
**Security Contact:** `sportshere001@gmail.com`

---

## 1. Security Architecture Summary
- **Memory-Safe Native Core:** All archive parsing, cryptographic operations, and binary inspections run in Rust, eliminating C/C++ buffer-overflow classes common in legacy archivers.
- **Crash Isolation:** Native FFI entry points wrap execution in `std::panic::catch_unwind` so severely malformed or fuzzed archives return an error instead of crashing the host app.
- **Path Traversal & OS Name Blocking (`safe_join_path`):** Rejects `../`, absolute paths, Windows drive prefixes, null bytes, and reserved Windows device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9`, `LPT1`–`LPT9`). TAR symlinks and hardlinks are ignored during extraction.
- **Decompression Bomb & Storage Exhaustion Guard:** Enforces a configurable 100:1 uncompressed-to-compressed ratio cap, pre-flight free-space checks, and a mandatory OS disk reserve (1 GB desktop / 500 MB mobile).
- **Authenticated Local Vault (`AHV2`):** Derives 256-bit keys via **600,000-round PBKDF2-HMAC-SHA256** with random 16-byte OS CSPRNG salt and 24-byte nonce, encrypts 1 MB chunks using **XChaCha20-Poly1305** with AAD-bound chunk indices and an authenticated EOF tag (blocking reordering, truncation, and trailing-byte tampering), and wipes password/key buffers from RAM using `zeroize`.
- **Atomic File Writes:** Archives, vault files, joined files, and edited text files write to `*.archivehere.tmp` and atomically rename only on completion.
- **Compile-Time Offline Surface:** Zero networking code in Rust/Dart and network permissions stripped in platform manifests.

## 2. Supported Versions

| Version | Supported for Security Fixes |
| :--- | :---: |
| `1.x` (Latest Release) | Yes |
| `< 1.0` | No |

## 3. Reporting a Vulnerability Privately
Please **do not** report security vulnerabilities in public GitHub issues.

1. **Preferred:** Submit a private report via **GitHub Security Advisories** at:
   `[https://github.com/sportshere001-netizen/ArchiveHere/security/advisories/new](https://github.com/sportshere001-netizen/ArchiveHere/security/advisories/new)`
2. **Email:** Send details (reproduction steps, sample malicious archive if applicable, affected OS/version) to **sportshere001@gmail.com** with subject `[SECURITY] ArchiveHere Vulnerability Report`.

We aim to acknowledge reports within **72 hours** and publish coordinated fixes with credit (if desired) once verified.
