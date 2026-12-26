# Privacy Policy — ArchiveHere

**Effective Date:** December 26, 2026
**Publisher:** Netizen Here Lab (`sportshere001-netizen`)
**Contact:** `sportshere001@gmail.com`
**Repository:** https://github.com/sportshere001-netizen/ArchiveHere

---

## 1. Summary
ArchiveHere is an open-source, offline-first file archive manager and local data processing studio. All compression, extraction, inspection, hashing, splitting, editing, and encryption run locally on your device.

## 2. Information We Do NOT Collect
Netizen Here Lab does **not** collect, transmit, store, sell, or share:
- Personal identifiers (name, email, phone number, advertising ID, IP address)
- File contents, filenames, directory trees, or archive metadata
- Passwords or encryption keys (vault keys are derived locally in memory and wiped immediately after cipher initialization via `zeroize`)
- Analytics, usage telemetry, crash-reporting SDK payloads, or ad-network signals
- Camera, microphone, contacts, SMS, or location data

## 3. Data That Stays Strictly On Your Device
- **User-Selected Files & Outputs:** Files you explicitly pick via your operating system's native file picker are read and written only to the local destination you choose (or `ArchiveHere_Output` inside your app storage directory on Android/iOS).
- **In-Memory Runtime State:** Selected file paths, active progress metrics, and unsaved editor text live strictly in volatile RAM while the app is open and are never uploaded.

## 4. Operating System Permissions Audit

| Platform | Permission / Entitlement | Why It Is Needed | Where Data Goes |
| :--- | :--- | :--- | :--- |
| **Windows (Win32 / MSIX)** | User-selected files via standard OS file dialogs (zero `internetClient`, zero `privateNetworkClientServer`, zero `broadFileSystemAccess`) | Allows you to choose files to compress, extract, inspect, hash, split, edit, or encrypt. | Local disk only. Never leaves your PC. |
| **Android** | System File Picker (Storage Access Framework) + App-Scoped External Directory. `INTERNET` and `ACCESS_NETWORK_STATE` are explicitly stripped via `tools:node="remove"` in `AndroidManifest.xml`. | Allows picking user files and writing extracted/processed outputs without requesting broad storage or network access. | Local device storage only. |
| **macOS** | `com.apple.security.app-sandbox`, `com.apple.security.files.user-selected.read-write` (`network.client` removed) | Grants read/write access strictly to files/folders you select in the macOS Finder dialog. | Local disk only. |
| **iOS** | Document Picker (`LSSupportsOpeningDocumentsInPlace`, `UIFileSharingEnabled`), `ITSAppUsesNonExemptEncryption = false` | Allows opening and exporting files through the Apple Files app while declaring standard open-source encryption compliance. | Local device storage only. |

## 5. Third-Party Services & SDKs
ArchiveHere contains **zero** third-party advertising, analytics, telemetry, or cloud-storage SDKs. Verification steps are documented in [TESTING_AND_AUDIT.md](TESTING_AND_AUDIT.md).

## 6. Children's Privacy
Because ArchiveHere collects zero personal data and makes no network connections, it does not knowingly collect data from anyone, including children under 13 (or the applicable age of digital consent in your jurisdiction).

## 7. Changes & Contact
Updates to this Privacy Policy will be published in this repository with an updated effective date. For privacy questions or audit inquiries, email **sportshere001@gmail.com** or open an issue at [https://github.com/sportshere001-netizen/ArchiveHere/issues](https://github.com/sportshere001-netizen/ArchiveHere/issues).
