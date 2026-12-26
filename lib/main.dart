import 'dart:async';
import 'dart:io';
import 'package:file_picker/file_picker.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';
import 'package:path/path.dart' as p;
import 'package:path_provider/path_provider.dart';
import 'package:archive_here/src/rust/api/archiver.dart';
import 'package:archive_here/src/rust/api/data_studio.dart';
import 'package:archive_here/src/rust/frb_generated.dart';

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  await RustLib.init();
  runApp(const ArchiveHereApp());
}

class ArchiveHereApp extends StatelessWidget {
  const ArchiveHereApp({super.key});

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      title: 'ArchiveHere — Offline Data Studio',
      debugShowCheckedModeBanner: false,
      themeMode: ThemeMode.dark,
      theme: ThemeData(
        colorSchemeSeed: const Color(0xFF0F766E),
        useMaterial3: true,
      ),
      darkTheme: ThemeData(
        colorSchemeSeed: const Color(0xFF14B8A6),
        brightness: Brightness.dark,
        useMaterial3: true,
      ),
      home: const HomeShell(),
    );
  }
}

/// Custom vector brand emblem for AppBar & headers (zero default Flutter icons).
class ArchiveHereLogoMark extends StatelessWidget {
  final double size;
  const ArchiveHereLogoMark({super.key, this.size = 30});

  @override
  Widget build(BuildContext context) {
    return CustomPaint(
      size: Size.square(size),
      painter: _LogoPainter(),
    );
  }
}

class _LogoPainter extends CustomPainter {
  @override
  void paint(Canvas canvas, Size size) {
    final w = size.width;
    final h = size.height;
    final rrect = RRect.fromRectAndRadius(
      Offset.zero & size,
      Radius.circular(w * 0.24),
    );

    canvas.drawRRect(
      rrect,
      Paint()
        ..shader = const LinearGradient(
          begin: Alignment.topLeft,
          end: Alignment.bottomRight,
          colors: [Color(0xFF113236), Color(0xFF0A1417)],
        ).createShader(Offset.zero & size),
    );

    void drawLayer(double cy, Color color) {
      final path = Path()
        ..moveTo(w * 0.50, h * (cy - 0.12))
        ..lineTo(w * 0.80, h * cy)
        ..lineTo(w * 0.50, h * (cy + 0.12))
        ..lineTo(w * 0.20, h * cy)
        ..close();
      canvas.drawPath(path, Paint()..color = color);
    }

    drawLayer(0.66, const Color(0xFF0D746E));
    drawLayer(0.51, const Color(0xFF14B8A6));
    drawLayer(0.36, const Color(0xFF5EEAD4));
    canvas.drawCircle(
      Offset(w * 0.50, h * 0.36),
      w * 0.06,
      Paint()..color = const Color(0xFF0B1C20),
    );
  }

  @override
  bool shouldRepaint(covariant CustomPainter oldDelegate) => false;
}

class HomeShell extends StatefulWidget {
  const HomeShell({super.key});

  @override
  State<HomeShell> createState() => _HomeShellState();
}

class _HomeShellState extends State<HomeShell> {
  int _tabIndex = 0;
  PowerMode _powerMode = PowerMode.balanced;
  ArchiveFormat _selectedFormat = ArchiveFormat.zip;
  bool _skipCorrupted = true;
  bool _diskGuardEnabled = true;
  bool _extractToSubfolder = true;
  bool _isRunning = false;
  String? _busyLabel;

  DeviceSafetyProfile? _deviceProfile;
  List<String> _selectedPaths = [];
  TaskProgress? _progress;
  StreamSubscription<TaskProgress>? _sub;

  // Data Studio state
  FileInspectionReport? _inspection;
  FileHashReport? _hashReport;
  String? _loadedTextPath;

  final TextEditingController _passwordCtrl = TextEditingController();
  final TextEditingController _expectedHashCtrl = TextEditingController();
  final TextEditingController _splitMbCtrl = TextEditingController(text: '100');
  final TextEditingController _editorCtrl = TextEditingController();

  @override
  void initState() {
    super.initState();
    _refreshHardwareProfile();
  }

  @override
  void dispose() {
    _sub?.cancel();
    _passwordCtrl.dispose();
    _expectedHashCtrl.dispose();
    _splitMbCtrl.dispose();
    _editorCtrl.dispose();
    super.dispose();
  }

  Future<void> _refreshHardwareProfile() async {
    final profile = await getDeviceSafetyProfile(mode: _powerMode);
    if (mounted) setState(() => _deviceProfile = profile);
  }

  Future<void> _pickMultipleFiles() async {
    final List<PlatformFile> files = await FilePicker.pickFiles();
    if (files.isEmpty) return;
    final paths = files.map((f) => f.path).whereType<String>().toList();
    setState(() {
      _selectedPaths = paths;
      _inspection = null;
      _hashReport = null;
    });
  }

  /// Cross-platform output resolver: Desktop picks any folder; Android/iOS safely avoids content:// URI crashes.
  Future<String?> _resolveOutputDirectory() async {
    if (Platform.isWindows || Platform.isMacOS || Platform.isLinux) {
      final Uri? destUri = await FilePicker.pickDirectory();
      if (destUri == null) return null;
      return destUri.toFilePath();
    }
    final Directory baseDir = Platform.isAndroid
        ? (await getExternalStorageDirectory() ?? await getApplicationDocumentsDirectory())
        : await getApplicationDocumentsDirectory();
    final outDir = Directory(p.join(baseDir.path, 'ArchiveHere_Output'));
    if (!outDir.existsSync()) outDir.createSync(recursive: true);
    _showSnack('Saving output to: ${outDir.path}');
    return outDir.path;
  }

  // ---------------- ARCHIVE HUB ACTIONS ----------------

  Future<void> _runCompression() async {
    if (_selectedPaths.isEmpty) {
      _showSnack('Select one or more files first.');
      return;
    }
    final destDir = await _resolveOutputDirectory();
    if (destDir == null) return;

    final ext = switch (_selectedFormat) {
      ArchiveFormat.zip => 'zip',
      ArchiveFormat.sevenZ => '7z',
      ArchiveFormat.tarZst => 'tar.zst',
      ArchiveFormat.tarGz => 'tar.gz',
    };
    final outPath = p.join(destDir, 'ArchiveHere_${DateTime.now().millisecondsSinceEpoch}.$ext');

    setState(() {
      _isRunning = true;
      _busyLabel = null;
      _progress = null;
    });

    _listenToStream(
      compressFiles(
        inputPaths: _selectedPaths,
        outputPath: outPath,
        format: _selectedFormat,
        compressionLevel: 6,
        password: _passwordCtrl.text.trim().isEmpty ? null : _passwordCtrl.text.trim(),
        mode: _powerMode,
        diskGuardEnabled: _diskGuardEnabled,
      ),
    );
  }

  Future<void> _runBatchExtraction() async {
    if (_selectedPaths.isEmpty) {
      _showSnack('Select one or more archives first.');
      return;
    }
    final destDir = await _resolveOutputDirectory();
    if (destDir == null) return;

    setState(() {
      _isRunning = true;
      _busyLabel = null;
      _progress = null;
    });

    _listenToStream(
      extractArchives(
        archivePaths: _selectedPaths,
        destDir: destDir,
        password: _passwordCtrl.text.trim().isEmpty ? null : _passwordCtrl.text.trim(),
        mode: _powerMode,
        maxCompressionRatio: BigInt.from(100),
        skipCorrupted: _skipCorrupted,
        diskGuardEnabled: _diskGuardEnabled,
        extractToSubfolder: _extractToSubfolder,
      ),
    );
  }

  Future<void> _inspectFirstArchive() async {
    if (_selectedPaths.isEmpty) {
      _showSnack('Select a file first.');
      return;
    }
    try {
      final entries = await listArchiveEntries(
        archivePath: _selectedPaths.first,
        password: _passwordCtrl.text.trim().isEmpty ? null : _passwordCtrl.text.trim(),
      );
      if (!mounted) return;
      showModalBottomSheet(
        context: context,
        builder: (_) => ListView.builder(
          padding: const EdgeInsets.all(16),
          itemCount: entries.length,
          itemBuilder: (_, i) {
            final e = entries[i];
            return ListTile(
              leading: Icon(e.isDir ? Icons.folder : Icons.insert_drive_file),
              title: Text(e.path),
              subtitle: Text(
                '${_formatBytes(e.uncompressedBytes.toInt())}${e.isEncrypted ? " • Encrypted" : ""}',
              ),
            );
          },
        ),
      );
    } catch (e) {
      _showSnack(e.toString());
    }
  }

  Future<void> _testFirstArchive() async {
    if (_selectedPaths.isEmpty) {
      _showSnack('Select an archive first.');
      return;
    }
    setState(() {
      _isRunning = true;
      _busyLabel = 'Verifying archive CRC checksums...';
    });
    try {
      final msg = await testArchiveIntegrity(
        archivePath: _selectedPaths.first,
        password: _passwordCtrl.text.trim().isEmpty ? null : _passwordCtrl.text.trim(),
      );
      _showSnack(msg);
    } catch (e) {
      _showSnack(e.toString());
    } finally {
      if (mounted) {
        setState(() {
          _isRunning = false;
          _busyLabel = null;
        });
      }
    }
  }

  // ---------------- DATA STUDIO ACTIONS ----------------

  Future<void> _runDeepInspection() async {
    if (_selectedPaths.isEmpty) {
      _showSnack('Select a file first.');
      return;
    }
    try {
      final report = await inspectFileDeep(filePath: _selectedPaths.first);
      if (mounted) setState(() => _inspection = report);
    } catch (e) {
      _showSnack(e.toString());
    }
  }

  Future<void> _runHashing() async {
    if (_selectedPaths.isEmpty) {
      _showSnack('Select a file to hash first.');
      return;
    }
    setState(() {
      _isRunning = true;
      _busyLabel = 'Computing SHA-256, SHA-512 & BLAKE3 hashes...';
    });
    try {
      final rep = await computeFileHashes(
        filePath: _selectedPaths.first,
        expectedHash: _expectedHashCtrl.text.trim().isEmpty ? null : _expectedHashCtrl.text.trim(),
        mode: _powerMode,
      );
      if (mounted) setState(() => _hashReport = rep);
    } catch (e) {
      _showSnack(e.toString());
    } finally {
      if (mounted) {
        setState(() {
          _isRunning = false;
          _busyLabel = null;
        });
      }
    }
  }

  Future<void> _loadIntoEditor() async {
    if (_selectedPaths.isEmpty) {
      _showSnack('Select a UTF-8 text / JSON / CSV / log file first.');
      return;
    }
    try {
      final text = await readTextFileSafe(
        filePath: _selectedPaths.first,
        maxKb: BigInt.from(4096),
      );
      if (mounted) {
        setState(() {
          _loadedTextPath = _selectedPaths.first;
          _editorCtrl.text = text;
        });
      }
    } catch (e) {
      _showSnack(e.toString());
    }
  }

  Future<void> _transformEditor(DataTextOp op) async {
    try {
      final out = await processStructuredText(input: _editorCtrl.text, op: op);
      if (mounted) setState(() => _editorCtrl.text = out);
      _showSnack('Transformation applied cleanly.');
    } catch (e) {
      _showSnack(e.toString());
    }
  }

  Future<void> _saveEditorAtomic() async {
    if (_loadedTextPath == null) {
      _showSnack('Load a file first before saving.');
      return;
    }
    try {
      final msg = await saveTextFileAtomic(
        filePath: _loadedTextPath!,
        content: _editorCtrl.text,
      );
      _showSnack(msg);
    } catch (e) {
      _showSnack(e.toString());
    }
  }

  Future<void> _runSplitFile() async {
    if (_selectedPaths.isEmpty) {
      _showSnack('Select a file to split first.');
      return;
    }
    final mb = int.tryParse(_splitMbCtrl.text.trim()) ?? 100;
    final destDir = await _resolveOutputDirectory();
    if (destDir == null) return;

    setState(() {
      _isRunning = true;
      _busyLabel = null;
      _progress = null;
    });
    _listenToStream(
      splitFileToChunks(
        inputPath: _selectedPaths.first,
        outputDir: destDir,
        chunkSizeMb: BigInt.from(mb.clamp(1, 4096)),
        mode: _powerMode,
        diskGuardEnabled: _diskGuardEnabled,
      ),
    );
  }

  Future<void> _runJoinFiles() async {
    if (_selectedPaths.length < 2) {
      _showSnack('Select 2 or more .part files to join.');
      return;
    }
    final destDir = await _resolveOutputDirectory();
    if (destDir == null) return;
    final baseName = p.basename(_selectedPaths.first).replaceAll(RegExp(r'\.part\d+$'), '');
    final outFile = p.join(destDir, 'Joined_$baseName');

    setState(() {
      _isRunning = true;
      _busyLabel = null;
      _progress = null;
    });
    _listenToStream(
      joinSplitFiles(
        partPaths: _selectedPaths,
        outputFile: outFile,
        mode: _powerMode,
        diskGuardEnabled: _diskGuardEnabled,
      ),
    );
  }

  Future<void> _runVault({required bool encrypt}) async {
    if (_selectedPaths.isEmpty) {
      _showSnack('Select a file first.');
      return;
    }
    final pw = _passwordCtrl.text.trim();
    if (encrypt && pw.length < 8) {
      _showSnack('Vault password must be at least 8 characters for strong security.');
      return;
    }
    if (!encrypt && pw.isEmpty) {
      _showSnack('Enter your Vault password in the Archive Hub password field first.');
      return;
    }
    final destDir = await _resolveOutputDirectory();
    if (destDir == null) return;
    final src = _selectedPaths.first;
    final name = p.basename(src);
    final outPath = encrypt
        ? p.join(destDir, '$name.ahvault')
        : p.join(destDir, name.replaceAll('.ahvault', ''));

    setState(() {
      _isRunning = true;
      _busyLabel = null;
      _progress = null;
    });
    _listenToStream(
      encrypt
          ? vaultEncryptFile(
              inputPath: src,
              outputPath: outPath,
              password: pw,
              mode: _powerMode,
              diskGuardEnabled: _diskGuardEnabled,
            )
          : vaultDecryptFile(
              inputPath: src,
              outputPath: outPath,
              password: pw,
              mode: _powerMode,
              diskGuardEnabled: _diskGuardEnabled,
            ),
    );
  }

  void _listenToStream(Stream<TaskProgress> stream) {
    _sub?.cancel();
    _sub = stream.listen((event) {
      if (!mounted) return;
      setState(() {
        _progress = event;
        if (event.isFinished) _isRunning = false;
      });
      if (event.isFinished) {
        if (event.errorMessage != null) {
          _showSnack(event.errorMessage!);
        } else {
          _showSnack('Done! (${event.skippedWarnings.length} warnings)');
        }
      }
    });
  }

  void _showSnack(String msg) {
    ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(content: Text(msg), duration: const Duration(seconds: 5)),
    );
  }

  String _formatBytes(int bytes) {
    if (bytes < 1024) return '$bytes B';
    if (bytes < 1024 * 1024) return '${(bytes / 1024).toStringAsFixed(1)} KB';
    if (bytes < 1024 * 1024 * 1024) return '${(bytes / (1024 * 1024)).toStringAsFixed(2)} MB';
    return '${(bytes / (1024 * 1024 * 1024)).toStringAsFixed(2)} GB';
  }

  String _formatEta(BigInt seconds) {
    final s = seconds.toInt();
    if (s <= 0) return '--';
    final mins = s ~/ 60;
    final rem = s % 60;
    return mins > 0 ? '${mins}m ${rem}s' : '${rem}s';
  }

  @override
  Widget build(BuildContext context) {
    final pages = [
      _buildArchiveHubTab(),
      _buildDataStudioTab(),
      _buildHardwareAndTrustTab(),
      _buildUserGuideTab(),
    ];

    return Scaffold(
      appBar: AppBar(
        title: const Row(
          children: [
            ArchiveHereLogoMark(size: 30),
            SizedBox(width: 10),
            Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text('ArchiveHere', style: TextStyle(fontSize: 18, fontWeight: FontWeight.w700)),
                Text('Offline Data Studio', style: TextStyle(fontSize: 11, color: Colors.tealAccent)),
              ],
            ),
          ],
        ),
        actions: [
          Padding(
            padding: const EdgeInsets.only(right: 14),
            child: Chip(
              avatar: const Icon(Icons.wifi_off, size: 15),
              label: Text(_diskGuardEnabled ? 'Offline • Disk Guard ON' : '100% Offline'),
            ),
          ),
        ],
      ),
      body: Column(
        children: [
          if (_busyLabel != null)
            Material(
              color: Theme.of(context).colorScheme.surfaceContainerHigh,
              child: Padding(
                padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 8),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Row(
                      children: [
                        Expanded(child: Text(_busyLabel!, style: const TextStyle(fontSize: 13))),
                        TextButton.icon(
                          onPressed: () => cancelActiveOperation(),
                          icon: const Icon(Icons.stop_circle_outlined, size: 18),
                          label: const Text('Cancel'),
                        ),
                      ],
                    ),
                    const LinearProgressIndicator(),
                  ],
                ),
              ),
            ),
          Expanded(child: pages[_tabIndex]),
          if (_progress != null) _buildLiveTelemetryBar(),
        ],
      ),
      bottomNavigationBar: NavigationBar(
        selectedIndex: _tabIndex,
        onDestinationSelected: (i) => setState(() => _tabIndex = i),
        destinations: const [
          NavigationDestination(icon: Icon(Icons.folder_zip), label: 'Archive Hub'),
          NavigationDestination(icon: Icon(Icons.hub_outlined), label: 'Data Studio'),
          NavigationDestination(icon: Icon(Icons.speed_outlined), label: 'Disk & Trust'),
          NavigationDestination(icon: Icon(Icons.menu_book_outlined), label: 'Guide'),
        ],
      ),
    );
  }

  Widget _buildLiveTelemetryBar() {
    final p = _progress!;
    return Material(
      elevation: 6,
      color: Theme.of(context).colorScheme.surfaceContainerHighest,
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 10),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                Expanded(
                  child: Text(
                    '${p.stage} — ${p.percent.toStringAsFixed(1)}%',
                    style: const TextStyle(fontWeight: FontWeight.bold),
                  ),
                ),
                Text(
                  'Speed: ${p.currentSpeedMbS.toStringAsFixed(1)} MB/s (Peak ${p.peakSpeedMbS.toStringAsFixed(0)}) • ETA: ${_formatEta(p.etaSeconds)}',
                  style: const TextStyle(fontSize: 12, color: Colors.tealAccent),
                ),
              ],
            ),
            const SizedBox(height: 6),
            LinearProgressIndicator(value: (p.percent / 100.0).clamp(0.0, 1.0)),
            const SizedBox(height: 6),
            Row(
              children: [
                Expanded(
                  child: Text(
                    '${p.ioStatus}  |  ${p.currentFile}',
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: const TextStyle(fontSize: 12),
                  ),
                ),
                if (_isRunning)
                  TextButton.icon(
                    onPressed: () => cancelActiveOperation(),
                    icon: const Icon(Icons.stop_circle_outlined, size: 18),
                    label: const Text('Safe Cancel'),
                  )
                else
                  IconButton(
                    tooltip: 'Dismiss',
                    icon: const Icon(Icons.close, size: 18),
                    onPressed: () => setState(() => _progress = null),
                  ),
              ],
            ),
          ],
        ),
      ),
    );
  }

  Widget _buildFileSelectionCard() {
    return Card(
      child: Padding(
        padding: const EdgeInsets.all(16),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(
              'Selected Files (${_selectedPaths.length})',
              style: Theme.of(context).textTheme.titleMedium,
            ),
            const SizedBox(height: 8),
            Wrap(
              spacing: 8,
              runSpacing: 8,
              children: [
                FilledButton.icon(
                  onPressed: _isRunning ? null : _pickMultipleFiles,
                  icon: const Icon(Icons.add_circle_outline),
                  label: const Text('Select Multiple Files'),
                ),
                OutlinedButton.icon(
                  onPressed: _isRunning ? null : _inspectFirstArchive,
                  icon: const Icon(Icons.visibility_outlined),
                  label: const Text('Preview Archive'),
                ),
                OutlinedButton.icon(
                  onPressed: _isRunning ? null : _testFirstArchive,
                  icon: const Icon(Icons.verified_outlined),
                  label: const Text('Test Integrity'),
                ),
                if (_selectedPaths.isNotEmpty)
                  TextButton(
                    onPressed: _isRunning ? null : () => setState(() => _selectedPaths = []),
                    child: const Text('Clear'),
                  ),
              ],
            ),
            if (_selectedPaths.isNotEmpty) ...[
              const Divider(height: 20),
              ..._selectedPaths.take(5).map((f) => Text('• ${p.basename(f)}')),
              if (_selectedPaths.length > 5) Text('...and ${_selectedPaths.length - 5} more'),
            ],
          ],
        ),
      ),
    );
  }

  Widget _buildArchiveHubTab() {
    return ListView(
      padding: const EdgeInsets.all(16),
      children: [
        _buildFileSelectionCard(),
        const SizedBox(height: 12),
        Card(
          child: Padding(
            padding: const EdgeInsets.all(16),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  'Compression, Extraction & Magic-Byte Guard',
                  style: Theme.of(context).textTheme.titleMedium,
                ),
                const SizedBox(height: 10),
                SegmentedButton<ArchiveFormat>(
                  segments: const [
                    ButtonSegment(value: ArchiveFormat.zip, label: Text('ZIP')),
                    ButtonSegment(value: ArchiveFormat.sevenZ, label: Text('7z')),
                    ButtonSegment(value: ArchiveFormat.tarZst, label: Text('TAR.ZST')),
                    ButtonSegment(value: ArchiveFormat.tarGz, label: Text('TAR.GZ')),
                  ],
                  selected: {_selectedFormat},
                  onSelectionChanged: (s) => setState(() => _selectedFormat = s.first),
                ),
                const SizedBox(height: 12),
                TextField(
                  controller: _passwordCtrl,
                  obscureText: true,
                  decoration: const InputDecoration(
                    labelText: 'Optional Password (AES-256 Archive / 8+ chars for XChaCha20 Vault)',
                    border: OutlineInputBorder(),
                    prefixIcon: Icon(Icons.lock_outline),
                  ),
                ),
                SwitchListTile(
                  contentPadding: EdgeInsets.zero,
                  title: const Text('Smart Disk Speed Governor (NVMe SLC-Cache Guard)'),
                  subtitle: const Text(
                    'Auto-paces writes if SSD speed collapses; blocks low-space operations',
                  ),
                  value: _diskGuardEnabled,
                  onChanged: (v) => setState(() => _diskGuardEnabled = v),
                ),
                SwitchListTile(
                  contentPadding: EdgeInsets.zero,
                  title: const Text('Extract Each Archive into Its Own Subfolder'),
                  subtitle: const Text('Prevents multi-file archives from cluttering your folder'),
                  value: _extractToSubfolder,
                  onChanged: (v) => setState(() => _extractToSubfolder = v),
                ),
                SwitchListTile(
                  contentPadding: EdgeInsets.zero,
                  title: const Text('Resilient Extract (Skip Corrupted Entries)'),
                  subtitle: const Text(
                    'Extracts all healthy files even if one archive entry is damaged',
                  ),
                  value: _skipCorrupted,
                  onChanged: (v) => setState(() => _skipCorrupted = v),
                ),
                const SizedBox(height: 8),
                Row(
                  children: [
                    Expanded(
                      child: FilledButton.icon(
                        onPressed: _isRunning ? null : _runCompression,
                        icon: const Icon(Icons.compress),
                        label: const Text('Compress Selected'),
                      ),
                    ),
                    const SizedBox(width: 12),
                    Expanded(
                      child: FilledButton.tonalIcon(
                        onPressed: _isRunning ? null : _runBatchExtraction,
                        icon: const Icon(Icons.unarchive),
                        label: const Text('Extract Selected'),
                      ),
                    ),
                  ],
                ),
              ],
            ),
          ),
        ),
      ],
    );
  }

  Widget _buildDataStudioTab() {
    return ListView(
      padding: const EdgeInsets.all(16),
      children: [
        _buildFileSelectionCard(),
        const SizedBox(height: 12),
        Card(
          child: Padding(
            padding: const EdgeInsets.all(16),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  '1. Universal File Inspector & Cryptographic Hasher',
                  style: Theme.of(context).textTheme.titleMedium,
                ),
                const SizedBox(height: 8),
                TextField(
                  controller: _expectedHashCtrl,
                  decoration: const InputDecoration(
                    labelText: 'Optional Expected Hash (SHA-256 / SHA-512 / BLAKE3) to Verify',
                    border: OutlineInputBorder(),
                  ),
                ),
                const SizedBox(height: 10),
                Wrap(
                  spacing: 8,
                  runSpacing: 8,
                  children: [
                    FilledButton.icon(
                      onPressed: _isRunning ? null : _runDeepInspection,
                      icon: const Icon(Icons.troubleshoot),
                      label: const Text('Deep Magic-Byte & Hex Inspect'),
                    ),
                    FilledButton.tonalIcon(
                      onPressed: _isRunning ? null : _runHashing,
                      icon: const Icon(Icons.fingerprint),
                      label: const Text('Compute SHA-256 / 512 / BLAKE3'),
                    ),
                  ],
                ),
                if (_inspection != null) ...[
                  const Divider(height: 20),
                  Text(
                    'Detected Format: ${_inspection!.detectedType}',
                    style: const TextStyle(fontWeight: FontWeight.bold),
                  ),
                  Text(
                    'Size: ${_formatBytes(_inspection!.sizeBytes.toInt())}  •  Magic: ${_inspection!.magicHex}',
                  ),
                  Text(_inspection!.recommendation, style: const TextStyle(color: Colors.tealAccent)),
                  const SizedBox(height: 8),
                  Container(
                    width: double.infinity,
                    padding: const EdgeInsets.all(10),
                    decoration: BoxDecoration(
                      color: Colors.black38,
                      borderRadius: BorderRadius.circular(8),
                    ),
                    child: SelectableText(
                      _inspection!.hexPreview,
                      style: const TextStyle(fontFamily: 'monospace', fontSize: 11),
                    ),
                  ),
                ],
                if (_hashReport != null) ...[
                  const Divider(height: 20),
                  if (_hashReport!.matchesExpected != null)
                    Chip(
                      avatar: Icon(
                        _hashReport!.matchesExpected! ? Icons.check_circle : Icons.error,
                        color: _hashReport!.matchesExpected! ? Colors.greenAccent : Colors.redAccent,
                      ),
                      label: Text(
                        _hashReport!.matchesExpected!
                            ? 'HASH VERIFIED MATCH'
                            : 'HASH MISMATCH WARNING',
                      ),
                    ),
                  SelectableText(
                    'BLAKE3:  ${_hashReport!.blake3}\nSHA-256: ${_hashReport!.sha256}\nSHA-512: ${_hashReport!.sha512}\nComputed in ${_hashReport!.elapsedMs} ms',
                  ),
                  TextButton.icon(
                    onPressed: () {
                      Clipboard.setData(ClipboardData(text: _hashReport!.sha256));
                      _showSnack('SHA-256 copied to clipboard.');
                    },
                    icon: const Icon(Icons.copy, size: 16),
                    label: const Text('Copy SHA-256'),
                  ),
                ],
              ],
            ),
          ),
        ),
        const SizedBox(height: 12),
        Card(
          child: Padding(
            padding: const EdgeInsets.all(16),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  '2. Large File Splitter / Joiner & Authenticated Vault (600k PBKDF2)',
                  style: Theme.of(context).textTheme.titleMedium,
                ),
                const SizedBox(height: 8),
                Row(
                  children: [
                    SizedBox(
                      width: 130,
                      child: TextField(
                        controller: _splitMbCtrl,
                        keyboardType: TextInputType.number,
                        decoration: const InputDecoration(
                          labelText: 'Chunk MB',
                          border: OutlineInputBorder(),
                        ),
                      ),
                    ),
                    const SizedBox(width: 10),
                    Expanded(
                      child: Wrap(
                        spacing: 8,
                        runSpacing: 8,
                        children: [
                          FilledButton.tonalIcon(
                            onPressed: _isRunning ? null : _runSplitFile,
                            icon: const Icon(Icons.call_split),
                            label: const Text('Split File'),
                          ),
                          FilledButton.tonalIcon(
                            onPressed: _isRunning ? null : _runJoinFiles,
                            icon: const Icon(Icons.merge_type),
                            label: const Text('Join Parts'),
                          ),
                          FilledButton.icon(
                            onPressed: _isRunning ? null : () => _runVault(encrypt: true),
                            icon: const Icon(Icons.enhanced_encryption),
                            label: const Text('Encrypt Vault'),
                          ),
                          OutlinedButton.icon(
                            onPressed: _isRunning ? null : () => _runVault(encrypt: false),
                            icon: const Icon(Icons.lock_open),
                            label: const Text('Decrypt Vault'),
                          ),
                        ],
                      ),
                    ),
                  ],
                ),
              ],
            ),
          ),
        ),
        const SizedBox(height: 12),
        Card(
          child: Padding(
            padding: const EdgeInsets.all(16),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  '3. Structured Data Editor & Converter (JSON / CSV / Logs)',
                  style: Theme.of(context).textTheme.titleMedium,
                ),
                const SizedBox(height: 8),
                Wrap(
                  spacing: 8,
                  runSpacing: 8,
                  children: [
                    FilledButton.tonalIcon(
                      onPressed: _loadIntoEditor,
                      icon: const Icon(Icons.file_open),
                      label: const Text('Load Selected File'),
                    ),
                    OutlinedButton(
                      onPressed: () => _transformEditor(DataTextOp.formatJson),
                      child: const Text('Format JSON'),
                    ),
                    OutlinedButton(
                      onPressed: () => _transformEditor(DataTextOp.minifyJson),
                      child: const Text('Minify JSON'),
                    ),
                    OutlinedButton(
                      onPressed: () => _transformEditor(DataTextOp.jsonToCsv),
                      child: const Text('JSON → CSV'),
                    ),
                    OutlinedButton(
                      onPressed: () => _transformEditor(DataTextOp.csvToJson),
                      child: const Text('CSV → JSON'),
                    ),
                    OutlinedButton(
                      onPressed: () => _transformEditor(DataTextOp.sortAndDedupeLines),
                      child: const Text('Sort & Dedupe Lines'),
                    ),
                    FilledButton.icon(
                      onPressed: _saveEditorAtomic,
                      icon: const Icon(Icons.save_outlined),
                      label: const Text('Atomic Save'),
                    ),
                  ],
                ),
                const SizedBox(height: 10),
                TextField(
                  controller: _editorCtrl,
                  maxLines: 10,
                  style: const TextStyle(fontFamily: 'monospace', fontSize: 12),
                  decoration: InputDecoration(
                    hintText:
                        'Load a JSON, CSV, config, or log file — or paste raw data here to process offline...',
                    border: const OutlineInputBorder(),
                    helperText: _loadedTextPath != null ? 'Editing: $_loadedTextPath' : null,
                  ),
                ),
              ],
            ),
          ),
        ),
      ],
    );
  }

  Widget _buildHardwareAndTrustTab() {
    final prof = _deviceProfile;
    return ListView(
      padding: const EdgeInsets.all(16),
      children: [
        Card(
          child: Padding(
            padding: const EdgeInsets.all(16),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  'Dynamic Hardware & NVMe Disk Guardrails',
                  style: Theme.of(context).textTheme.titleMedium,
                ),
                const SizedBox(height: 8),
                SegmentedButton<PowerMode>(
                  segments: const [
                    ButtonSegment(value: PowerMode.eco, label: Text('Eco')),
                    ButtonSegment(value: PowerMode.balanced, label: Text('Balanced')),
                    ButtonSegment(value: PowerMode.performance, label: Text('Max Safe')),
                  ],
                  selected: {_powerMode},
                  onSelectionChanged: (s) {
                    setState(() => _powerMode = s.first);
                    _refreshHardwareProfile();
                  },
                ),
                const SizedBox(height: 12),
                if (prof != null) ...[
                  Text('Device Class: ${prof.platformType}'),
                  Text('Active Safe Threads: ${prof.safeThreads} / ${prof.totalCores} logical cores'),
                  Text('RAM Available: ${prof.availableRamMb} MB / ${prof.totalRamMb} MB'),
                  Text('Adaptive Streaming Buffer: ${prof.bufferSizeKb} KB'),
                  Text('OS Disk Space Safety Reserve: ${prof.diskReserveMb} MB'),
                  Text('Acceleration: ${prof.hardwareAccelInfo}'),
                ],
              ],
            ),
          ),
        ),
        const SizedBox(height: 12),
        const Card(
          child: Padding(
            padding: EdgeInsets.all(16),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  'Complete Transparency & Zero-Trust Proof',
                  style: TextStyle(fontSize: 16, fontWeight: FontWeight.bold),
                ),
                SizedBox(height: 8),
                ListTile(
                  dense: true,
                  leading: Icon(Icons.wifi_off, color: Colors.tealAccent),
                  title: Text('Compile-Time Offline Guarantee'),
                  subtitle: Text(
                    'Zero internet permissions, zero telemetry, zero ads. All processing stays local.',
                  ),
                ),
                ListTile(
                  dense: true,
                  leading: Icon(Icons.storage_outlined, color: Colors.tealAccent),
                  title: Text('Pre-Flight Storage & SLC-Cache Governor'),
                  subtitle: Text(
                    'Verifies free space before writing and paces bursts when SSD write cache saturates.',
                  ),
                ),
                ListTile(
                  dense: true,
                  leading: Icon(Icons.shield_outlined, color: Colors.tealAccent),
                  title: Text('Multi-Layer Crash & Tamper Isolation'),
                  subtitle: Text(
                    'Magic-byte detection, Zip Slip block, 100:1 Zip Bomb cap, 600k PBKDF2 + XChaCha20-Poly1305 Vault with RAM key zeroing, and Rust panic catching.',
                  ),
                ),
              ],
            ),
          ),
        ),
      ],
    );
  }

  Widget _buildUserGuideTab() {
    return ListView(
      padding: const EdgeInsets.all(16),
      children: const [
        Card(
          child: Padding(
            padding: EdgeInsets.all(16),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  'ArchiveHere — Offline Data Studio Guide',
                  style: TextStyle(fontSize: 18, fontWeight: FontWeight.bold),
                ),
                SizedBox(height: 12),
                Text('1. Archive Hub (Universal Compress & Extract)', style: TextStyle(fontWeight: FontWeight.bold)),
                Text(
                  'Creates universally compatible ZIP (Deflate + optional AES-256), 7z (LZMA2), multithreaded TAR.ZST, and TAR.GZ. Extracts ZIP, 7z, TAR, TAR.ZST, TAR.GZ, TAR.BZ2, TAR.XZ, and single streams using binary Magic-Byte detection.',
                ),
                SizedBox(height: 12),
                Text('2. Keeping Fast Speeds Without Disk Lockup', style: TextStyle(fontWeight: FontWeight.bold)),
                Text(
                  'Keep "Smart Disk Speed Governor" ON for multi-GB jobs. ArchiveHere checks free space before starting and smoothly paces writes if your SSD write cache saturates.',
                ),
                SizedBox(height: 12),
                Text('3. Data Studio (All-In-One Offline Tools)', style: TextStyle(fontWeight: FontWeight.bold)),
                Text(
                  '• Deep Inspector: Identify true file types & view hex headers.\n• Hasher: Compute & verify SHA-256, SHA-512, and BLAKE3.\n• Split & Join: Split huge files into chunks and recombine them.\n• Vault: Encrypt/decrypt any file with XChaCha20-Poly1305 + 600k PBKDF2 (min 8-char password).\n• Editor: Format/minify JSON, convert JSON ↔ CSV, dedupe logs, and save atomically.',
                ),
              ],
            ),
          ),
        ),
      ],
    );
  }
}
