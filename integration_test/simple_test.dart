import 'package:flutter_test/flutter_test.dart';
import 'package:archive_here/main.dart';
import 'package:archive_here/src/rust/frb_generated.dart';
import 'package:integration_test/integration_test.dart';

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();
  setUpAll(() async => await RustLib.init());
  testWidgets('App boots cleanly', (WidgetTester tester) async {
    await tester.pumpWidget(const ArchiveHereApp());
    expect(find.text('ArchiveHere'), findsOneWidget);
  });
}
