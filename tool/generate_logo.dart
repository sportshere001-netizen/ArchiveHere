// tool/generate_logo.dart
import 'dart:io';
import 'dart:math' as math;
import 'dart:typed_data';

/// Generates a crisp 1024x1024 ArchiveHere brand icon PNG (dark obsidian squircle
/// with glowing emerald-teal layered archive prism + security core).
void main() {
  const int size = 1024;
  final Uint8List rgba = Uint8List(size * size * 4);

  for (int y = 0; y < size; y++) {
    final double ny = (y / size) * 2.0 - 1.0; // -1..1
    for (int x = 0; x < size; x++) {
      final double nx = (x / size) * 2.0 - 1.0;

      // Squircle SDF (rounded app icon shape)
      final double sq = math.pow(nx.abs(), 4.5).toDouble() + math.pow(ny.abs(), 4.5).toDouble();
      final double edgeAlpha = _clamp01((1.0 - math.pow(sq, 1.0 / 4.5)) * 45.0);

      if (edgeAlpha <= 0.0) continue;

      // Base dark obsidian-to-deep-teal radial gradient
      final double dist = math.sqrt(nx * nx + ny * ny);
      final double glow = _clamp01(1.0 - dist * 0.85);
      double r = 10.0 + glow * 8.0;
      double g = 20.0 + glow * 34.0;
      double b = 24.0 + glow * 38.0;

      // Subtle teal rim accent near squircle border
      final double rim = _clamp01(1.0 - ((math.pow(sq, 1.0 / 4.5) - 0.94).abs() * 38.0));
      r += rim * 12.0;
      g += rim * 120.0;
      b += rim * 112.0;

      // Bottom isometric archive layer (deep teal)
      if (_inDiamond(nx, ny - 0.22, 0.56, 0.22)) {
        r = 13.0;
        g = 116.0;
        b = 110.0;
      }

      // Middle isometric data layer (bright teal)
      if (_inDiamond(nx, ny - 0.02, 0.56, 0.22)) {
        r = 20.0;
        g = 184.0;
        b = 166.0;
      }

      // Top isometric shield/prism layer (luminous mint-cyan gradient)
      if (_inDiamond(nx, ny + 0.18, 0.56, 0.22)) {
        final double shade = _clamp01(0.55 - nx * 0.35 - ny * 0.25);
        r = 45.0 + shade * 65.0;
        g = 212.0 + shade * 38.0;
        b = 191.0 + shade * 45.0;
      }

      // Precision central lock-chevron cutout on top layer
      if (_inDiamond(nx, ny + 0.18, 0.19, 0.075)) {
        r = 11.0;
        g = 28.0;
        b = 32.0;
      }

      // Crisp inner data core dot
      if (nx * nx + (ny + 0.18) * (ny + 0.18) < 0.0022) {
        r = 235.0;
        g = 255.0;
        b = 252.0;
      }

      final int idx = (y * size + x) * 4;
      rgba[idx] = r.clamp(0, 255).toInt();
      rgba[idx + 1] = g.clamp(0, 255).toInt();
      rgba[idx + 2] = b.clamp(0, 255).toInt();
      rgba[idx + 3] = (edgeAlpha * 255.0).clamp(0, 255).toInt();
    }
  }

  final Directory outDir = Directory('assets/icon');
  if (!outDir.existsSync()) outDir.createSync(recursive: true);

  final File outFile = File('assets/icon/app_icon.png');
  outFile.writeAsBytesSync(_encodePng(size, size, rgba));
  stdout.writeln('Generated custom logo: ${outFile.path} (${size}x$size)');
}

bool _inDiamond(double x, double y, double rx, double ry) {
  return (x.abs() / rx) + (y.abs() / ry) <= 1.0;
}

double _clamp01(double v) => v < 0.0 ? 0.0 : (v > 1.0 ? 1.0 : v);

Uint8List _encodePng(int width, int height, Uint8List rgba) {
  final BytesBuilder raw = BytesBuilder(copy: false);
  final int rowBytes = width * 4;
  for (int y = 0; y < height; y++) {
    raw.addByte(0); // Filter type 0 (None)
    raw.add(Uint8List.sublistView(rgba, y * rowBytes, (y + 1) * rowBytes));
  }
  final List<int> compressed = zlib.encode(raw.takeBytes());

  final BytesBuilder out = BytesBuilder(copy: false);
  out.add([137, 80, 78, 71, 13, 10, 26, 10]); // PNG signature

  final ByteData ihdr = ByteData(13)
    ..setUint32(0, width)
    ..setUint32(4, height)
    ..setUint8(8, 8) // bit depth
    ..setUint8(9, 6) // RGBA
    ..setUint8(10, 0)
    ..setUint8(11, 0)
    ..setUint8(12, 0);
  out.add(_pngChunk('IHDR', ihdr.buffer.asUint8List()));
  out.add(_pngChunk('IDAT', compressed));
  out.add(_pngChunk('IEND', const []));
  return out.takeBytes();
}

Uint8List _pngChunk(String type, List<int> data) {
  final Uint8List typeBytes = Uint8List.fromList(type.codeUnits);
  final BytesBuilder crcInput = BytesBuilder(copy: false)
    ..add(typeBytes)
    ..add(data);
  final int crc = _crc32(crcInput.takeBytes());

  final ByteData len = ByteData(4)..setUint32(0, data.length);
  final ByteData crcData = ByteData(4)..setUint32(0, crc);

  final BytesBuilder chunk = BytesBuilder(copy: false)
    ..add(len.buffer.asUint8List())
    ..add(typeBytes)
    ..add(data)
    ..add(crcData.buffer.asUint8List());
  return chunk.takeBytes();
}

int _crc32(Uint8List bytes) {
  int crc = 0xFFFFFFFF;
  for (final int b in bytes) {
    crc ^= b;
    for (int i = 0; i < 8; i++) {
      crc = (crc & 1) != 0 ? (crc >>> 1) ^ 0xEDB88320 : (crc >>> 1);
    }
  }
  return (crc ^ 0xFFFFFFFF) & 0xFFFFFFFF;
}
