@Tags(['golden'])
library;

import 'dart:async';
import 'dart:io';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mu_mobile/protocol/protocol.dart';
import 'package:mu_mobile/transport/scheduler.dart';
import 'package:mu_mobile/ui/app.dart';
import 'package:mu_mobile/ui/format.dart';
import 'package:mu_mobile/ui/material.dart';
import 'package:mu_mobile/ui/screens/models_screen.dart';
import 'package:mu_mobile/ui/screens/squad_screen.dart';

import '../ui/support/fake_backend.dart';
import '../ui/support/harness.dart';

/// Golden policy: pixel comparison is only enforced on Windows (where the goldens are generated and
/// the SDK fonts are identical), and even there tolerates 1% differing pixels (anti-aliasing noise).
/// On other platforms the test renders and passes (generate-only), so cross-machine drift never fails
/// the default `flutter test`. Regenerate with: flutter test --update-goldens test/goldens
class _TolerantComparator extends LocalFileComparator {
  _TolerantComparator(super.testFile);

  static const double tolerance = 0.01;

  @override
  Future<bool> compare(Uint8List imageBytes, Uri golden) async {
    if (!Platform.isWindows) return true;
    final result = await GoldenFileComparator.compareLists(imageBytes, await getGoldenBytes(golden));
    if (result.passed || result.diffPercent <= tolerance) return true;
    final err = await generateFailureOutput(result, golden, basedir);
    throw FlutterError(err);
  }
}

Future<void> _loadFonts() async {
  final root = Platform.environment['FLUTTER_ROOT'];
  if (root == null || root.isEmpty) {
    throw StateError('Set FLUTTER_ROOT to your Flutter SDK folder to run the golden tests.');
  }
  final dir = Directory('$root/bin/cache/artifacts/material_fonts');
  Future<ByteData> read(String name) async => ByteData.sublistView(await File('${dir.path}/$name').readAsBytes());
  final inter = FontLoader('Inter')
    ..addFont(File('assets/fonts/inter-variable.ttf').readAsBytes().then(ByteData.sublistView));
  await inter.load();
  final mono = FontLoader('JetBrains Mono')
    ..addFont(File('assets/fonts/jetbrainsmono-nl-regular.ttf').readAsBytes().then(ByteData.sublistView));
  await mono.load();
  final icons =FontLoader('MaterialIcons')..addFont(read('materialicons-regular.otf'));
  await icons.load();
}

const _size = Size(390, 844);

Future<void> _shot(WidgetTester t, String name) async {
  await settle(t);
  await expectLater(find.byType(MuApp), matchesGoldenFile('$name.png'));
  expectNoException(t);
}

void main() {
  setUpAll(() async {
    await _loadFonts();
    final base = goldenFileComparator;
    if (base is LocalFileComparator) {
      goldenFileComparator = _TolerantComparator(Uri.parse('${base.basedir}golden_test.dart'));
    }
  });

  Future<Rig> open(
    WidgetTester t,
    String fixtureName, {
    bool connect = true,
    bool session = true,
    Map<String, dynamic>? snapshot,
    TestBackend? backend,
    void Function(Rig)? setup,
    Size size = _size,
    double textScale = 1,
  }) async {
    // A frozen store clock: live timers ("0:01", "5.4s") must not depend on how long the test took.
    final rig = Rig(backend: backend, scheduler: FakeScheduler());
    // Relative times ("Reconnecting in 4s", "Last update ...") must not depend on how long the test took.
    muNow = () => rig.core.connection.nextRetryAt?.subtract(const Duration(seconds: 4)) ?? DateTime.utc(2026, 1, 1, 14);
    addTearDown(() => muNow = DateTime.now);
    setup?.call(rig);
    await pumpApp(t, rig, size: size, dpr: 3, textScale: textScale);
    await t.runAsync(() async {
      // Warm the logo so the first frame has it.
      const logo = AssetImage('assets/mu-logo.png');
      await precacheImage(logo, t.element(find.byType(MaterialApp)));
    });
    if (connect) await rig.connect(t, snapshot ?? fixture(fixtureName), open: session);
    return rig;
  }

  Future<void> tab(WidgetTester t, String label) async {
    await t.tap(find.descendant(of: find.byType(TabBar), matching: find.byTooltip(label)));
    await settle(t);
  }

  Map<String, dynamic> withQuotas(Map<String, dynamic> m) {
    final c = cloneMap(m);
    c['quotas'] = {
      'claude': {
        'five_hour': {'used_pct': 42.0, 'reset': '1h 2m'},
        'weekly': {'used_pct': 91.5, 'reset': '3d'},
        'plan': 'Max',
      },
      'codex': {
        'five_hour': {'used_pct': 12.0, 'reset': '4h'},
        'weekly': {'used_pct': 30.0, 'reset': '5d'},
        'plan': 'Pro',
      },
      'gemini': null,
    };
    return c;
  }

  testWidgets('chat approval dangerous', (t) async {
    final rig = await open(t, 'snapshot_approval');
    await t.pump(const Duration(milliseconds: 400)); // past the 700 ms arming delay
    await _shot(t, 'chat_approval_dangerous');
    await rig.shutdown(t);
  });

  testWidgets('chat approval safe command with a long multi-line command', (t) async {
    final snap = cloneMap(fixture('snapshot_approval'));
    final a = (snap['active_session'] as Map<String, dynamic>)['pending_approval'] as Map<String, dynamic>;
    a['dangerous'] = false;
    a['origin'] = 'Claude Opus 5.6';
    a['title'] = 'Run the build';
    a['command'] = 'cd C:/repo/demo\ncargo build --release --target x86_64-pc-windows-msvc\n'
        'cargo test --workspace -- --nocapture\nnpm run lint -- --max-warnings 0\n'
        'node scripts/package.mjs --out dist/demo-1.4.0.zip\nnode scripts/verify.mjs dist/demo-1.4.0.zip\n'
        'echo done';
    (snap['active_session'] as Map<String, dynamic>)['pending_approval_queued'] = 0;
    snap['bypass'] = false;
    final rig = await open(t, '', snapshot: snap);
    await t.pump(const Duration(milliseconds: 400));
    await _shot(t, 'chat_approval_safe_long');
    await rig.shutdown(t);
  });

  testWidgets('Deny stays in one piece with slightly larger text', (t) async {
    // Here because only these tests load the real font.
    for (final (scale, dangerous) in [(1.0, false), (1.15, false), (1.3, false), (1.15, true), (1.3, true)]) {
      final snap = cloneMap(fixture('snapshot_approval'));
      ((snap['active_session'] as Map<String, dynamic>)['pending_approval'] as Map<String, dynamic>)['dangerous'] = dangerous;
      final rig = await open(t, '', snapshot: snap, size: const Size(360, 780), textScale: scale);
      await settle(t);
      expect(t.getSize(find.text('Deny')).height, lessThan(14 * scale * 2), reason: 'scale $scale, dangerous $dangerous');
      await rig.shutdown(t);
    }
  });

  testWidgets('chat approval offline', (t) async {
    final rig = await open(t, 'snapshot_approval');
    await t.pump(const Duration(milliseconds: 400));
    await rig.status(t, 'disconnected', kind: 'network', error: 'gone');
    await _shot(t, 'chat_approval_offline');
    await rig.shutdown(t);
  });

  testWidgets('chat running stop confirm', (t) async {
    final rig = await open(t, 'snapshot_running');
    await t.tap(find.byIcon(Icons.stop_rounded));
    await settle(t);
    await _shot(t, 'chat_stop_confirm');
    await rig.shutdown(t);
  });

  testWidgets('chat question', (t) async {
    final rig = await open(t, 'snapshot_question');
    await _shot(t, 'chat_question');
    await rig.shutdown(t);
  });

  testWidgets('home', (t) async {
    final rig = await open(t, 'snapshot_running', session: false);
    await _shot(t, 'home');
    await rig.shutdown(t);
  });

  testWidgets('home on paper', (t) async {
    final home = await open(t, 'snapshot_running', session: false, setup: (r) => r.core.appearance.value = Brightness.light);
    await _shot(t, 'home_light');
    await home.shutdown(t);
  });

  testWidgets('pairing on paper', (t) async {
    final rig = await open(t, '', connect: false, setup: (r) => r.core.appearance.value = Brightness.light);
    await _shot(t, 'pairing_light');
    await rig.shutdown(t);
  });

  testWidgets('home with an approval', (t) async {
    final rig = await open(t, 'snapshot_approval', session: false);
    await t.pump(const Duration(seconds: 1));
    await _shot(t, 'home_approval');
    await rig.shutdown(t);
  });

  for (final light in [false, true]) {
    final suffix = light ? '_light' : '';
    testWidgets('changes and diff$suffix', (t) async {
      final rig = await open(t, 'snapshot_running', setup: (r) {
        r.core.appearance.value = light ? Brightness.light : Brightness.dark;
        r.fake.responder = (a, p) => switch (a) {
              'diff_files' => const Reply(ok: true, data: {
                  'ok': true,
                  'files': [
                    {'path': 'src/ui/settings.rs', 'added': 42, 'removed': 17},
                    {'path': 'src/ui/settings_store.rs', 'added': 8, 'removed': 0},
                    {'path': 'assets/logo.png', 'added': 0, 'removed': 0, 'binary': true},
                  ],
                }),
              'diff_file' => const Reply(ok: true, data: {
                  'ok': true,
                  'path': 'src/ui/settings.rs',
                  'truncated': true,
                  'lines': [
                    {'k': 'h', 't': '@@ -12,7 +12,9 @@ impl Settings {'},
                    {'k': 'c', 't': '     pub fn render(&self) -> View {'},
                    {'k': 'r', 't': '-        View::page(self.header(), self.list(), self.footer(), self.theme.background())'},
                    {'k': 'a', 't': '+        let header = SettingsHeader::new(&self.title);'},
                    {'k': 'a', 't': '+        View::page(header, self.list(), self.footer(), self.theme.background())'},
                    {'k': 'c', 't': '     }'},
                  ],
                }),
              _ => null,
            };
      });
      await _shot(t, 'chat_running$suffix');
      await tab(t, 'Changes');
      await _shot(t, 'changes$suffix');
      await t.tap(find.text('settings.rs'));
      await settle(t);
      await _shot(t, 'diff$suffix');
      await rig.shutdown(t);
    });
  }

  testWidgets('session menu', (t) async {
    final rig = await open(t, 'snapshot_idle');
    await t.tap(find.byIcon(Icons.more_vert_rounded));
    await settle(t);
    await _shot(t, 'session_menu');
    await rig.shutdown(t);
  });

  testWidgets('pairing', (t) async {
    final rig = await open(t, '', connect: false);
    await _shot(t, 'pairing');
    await rig.shutdown(t);
  });

  testWidgets('offline with cached chat', (t) async {
    final rig = await open(t, 'snapshot_running');
    await rig.status(t, 'disconnected', kind: 'network', error: 'gone');
    await _shot(t, 'offline');
    await rig.shutdown(t);
  });

  testWidgets('squad running', (t) async {
    final rig = await open(t, 'snapshot_running');
    await tab(t, 'Workers');
    await _shot(t, 'squad_running');
    await rig.shutdown(t);
  });

  testWidgets('squad scrolled (failed worker, recent actions open)', (t) async {
    final rig = await open(t, 'snapshot_running');
    await tab(t, 'Workers');
    await t.tap(find.text('Coder #1'));
    await settle(t);
    await t.tap(find.textContaining('Recent').first);
    await settle(t);
    await t.drag(find.descendant(of: find.byType(SquadScreen), matching: find.byType(Scrollable)).first, const Offset(0, -520));
    await settle(t);
    await _shot(t, 'squad_scrolled');
    await rig.shutdown(t);
  });

  testWidgets('squad expanded card', (t) async {
    final rig = await open(t, 'snapshot_running');
    await tab(t, 'Workers');
    await t.tap(find.text('Coder #1'));
    await settle(t);
    await _shot(t, 'squad_expanded');
    await rig.shutdown(t);
  });

  testWidgets('approvals-off strip is padded below a status bar', (t) async {
    final snap = cloneMap(fixture('snapshot_running'))..['bypass'] = true;
    final rig = await open(t, '', snapshot: snap);
    t.view.padding = const FakeViewPadding(top: 24 * 3);
    t.view.viewPadding = const FakeViewPadding(top: 24 * 3);
    addTearDown(() {
      t.view.resetPadding();
      t.view.resetViewPadding();
    });
    await t.pump();
    await _shot(t, 'bypass_strip_inset');
    await rig.shutdown(t);
  });

  testWidgets('squad empty', (t) async {
    final rig = await open(t, 'snapshot_idle');
    await tab(t, 'Workers');
    await _shot(t, 'squad_empty');
    await rig.shutdown(t);
  });

  testWidgets('worker output reader', (t) async {
    final rig = await open(t, 'snapshot_running', setup: (r) {
      r.fake.responder = (a, p) => a == 'worker_output'
          ? const Reply(ok: true, data: {
              'ok': true,
              'truncated': true,
              'text': '## Settings refactor\n\nSplit the page into three components:\n\n'
                  '- `SettingsHeader`\n- `SettingsList`\n- `SettingsFooter`\n\n'
                  '```rust\nfn render(page: &Page) -> View {\n    View::new(page.sections())\n}\n```\n\n'
                  'Ran `cargo check`: **ok**.',
            })
          : null;
    });
    await tab(t, 'Workers');
    await t.tap(find.text('Coder #1'));
    await settle(t);
    await t.tap(find.text('View output').first);
    await settle(t);
    await _shot(t, 'worker_output');
    await rig.shutdown(t);
  });

  testWidgets('activity running', (t) async {
    final rig = await open(t, 'snapshot_running');
    await tab(t, 'Workers');
    await t.drag(find.descendant(of: find.byType(SquadScreen), matching: find.byType(Scrollable)).first, const Offset(0, -900));
    await _shot(t, 'activity_running');
    await rig.shutdown(t);
  });

  testWidgets('usage', (t) async {
    final rig = await open(t, '', snapshot: withQuotas(fixture('snapshot_running')), session: false);
    await t.tap(find.byIcon(Icons.speed_rounded));
    await settle(t);
    await _shot(t, 'usage');
    await rig.shutdown(t);
  });

  testWidgets('models', (t) async {
    final rig = await open(t, 'snapshot_running');
    unawaited(ModelsScreen.open(t.element(find.byType(TabBar))));
    await _shot(t, 'models');
    await rig.shutdown(t);
  });

  testWidgets('settings', (t) async {
    final snap = cloneMap(fixture('snapshot_running'))..['bypass'] = true;
    final rig = await open(t, '', snapshot: snap, backend: TestBackend(), session: false);
    await t.tap(find.byIcon(Icons.settings_outlined).first);
    await settle(t);
    await _shot(t, 'settings');
    await rig.shutdown(t);
  });

  testWidgets('settings scrolled', (t) async {
    final snap = cloneMap(fixture('snapshot_running'))..['bypass'] = true;
    final rig = await open(t, '', snapshot: snap, backend: TestBackend(), session: false);
    await t.tap(find.byIcon(Icons.settings_outlined).first);
    await settle(t);
    await t.drag(find.byType(Scrollable).last, const Offset(0, -800));
    await settle(t);
    await _shot(t, 'settings_scrolled');
    await rig.shutdown(t);
  });

  testWidgets('new desktop: table, research plan, check, task, suggestion', (t) async {
    final snap = cloneMap(fixture('snapshot_idle'));
    final active = snap['active_session'] as Map<String, dynamic>;
    active.addAll({
      'mode': 'research',
      'suggestion': 'Start with the first two',
      'side_tasks': [
        {'id': 't', 'title': 'Fix the flaky login test', 'why': 'It fails one time in ten'},
      ],
      'check': {'state': 'passed', 'command': 'npm test', 'headline': '128 tests passed', 'stale': false},
      'entries': [
        {'kind': 'prompt', 'id': 'p', 'text': 'Which database fits best?', 'time': '14:00'},
        {
          'kind': 'turn', 'id': 'a', 'role': 'Orchestrator', 'model': 'Claude Opus 5.6', 'provider': 'claude', 'streaming': false,
          'tools': [],
          'body': 'Here is how they compare:\n\n| Database | Best at | Price |\n|---|---|--:|\n| Postgres | Almost everything | \$0 |\n| SQLite | One machine | \$0 |\n\n'
              '```mu_research_plan\n{"summary":"Settles which one to use.","angles":[{"title":"Speed under load","task":"Compare published benchmarks for many writers."},{"title":"Cost to run","task":"Find hosting prices for each."}]}\n```',
        },
      ],
    });
    final rig = await open(t, '', snapshot: snap);
    await _shot(t, 'new_desktop');
    await rig.shutdown(t);
  });

  testWidgets('home: a started session, a chat, a usage warning', (t) async {
    final snap = cloneMap(fixture('snapshot_idle'));
    Map<String, dynamic> s(String id, String title, Map<String, dynamic> more) => {
          'id': id, 'title': title, 'project': 'shop', 'branch': 'main', 'running': false, 'status': 'idle',
          'updated_at': '2026-01-01T12:00:00Z', 'pinned': false, 'archived': false, 'needs_input': false,
          'chat': false, 'mode': 'build', ...more,
        };
    snap['sessions'] = [
      s('a', 'New checkout page', {}),
      s('b', 'Fix the flaky login test', {'parent_id': 'a'}),
      s('c', 'Names for a cat', {'chat': true, 'mode': 'chat', 'project': '', 'branch': ''}),
      s('d', 'Which database', {'mode': 'research'}),
    ];
    snap['quotas'] = {
      'pace': [
        {'name': 'Claude', 'limit': 'weekly', 'reset': 'Sat 14:00', 'runs_out': 'Thu 09:00'},
      ],
    };
    final rig = await open(t, '', snapshot: snap, session: false);
    await _shot(t, 'home_new');
    await rig.shutdown(t);
  });

  testWidgets('needs re-pair', (t) async {
    final rig = await open(t, '', connect: false);
    await t.runAsync(() async {
      await rig.core.connection.pair('mu-pair://AAAAAAAAAAAAAAAAAAAAAAAA');
    });
    await rig.status(t, 'error', kind: 'auth', retryable: false, error: 'rejected');
    await _shot(t, 'needs_repair');
    await rig.shutdown(t);
  });

  // -- states the fixtures do not have ------------------------------------------------------------------------------

  Map<String, dynamic> manySessions() {
    final snap = cloneMap(fixture('snapshot_idle'));
    Map<String, dynamic> s(String id, String title, String at, [Map<String, dynamic> more = const {}]) => {
          'id': id, 'title': title, 'project': 'shop', 'branch': 'main', 'running': false, 'status': 'idle',
          'updated_at': at, 'pinned': false, 'archived': false, 'needs_input': false, 'chat': false, 'mode': 'build', ...more,
        };
    const today = '2026-01-01T12:00:00Z', before = '2025-12-31T12:00:00Z', old = '2025-12-20T12:00:00Z';
    snap['sessions'] = [
      s('n1', 'Release checklist', today, {'status': 'needs_approval', 'needs_input': true, 'project': 'mu'}),
      s('n2', 'Pick a payment provider for the new checkout page', today, {'status': 'needs_input', 'needs_input': true}),
      s('r1', 'Refactor settings page', today, {'running': true, 'status': 'running', 'project': 'mu', 'branch': 'settings'}),
      s('r2', 'Write the missing tests', today, {'running': true, 'status': 'running', 'parent_id': 'a'}),
      s('p', 'Weekly report', old, {'pinned': true, 'mode': 'research', 'project': 'notes', 'branch': ''}),
      s('a', 'New checkout page', today, {'status': 'done'}),
      s('b', 'Fix the flaky login test', today, {'parent_id': 'a', 'status': 'done'}),
      s('b2', 'Update the docs', today, {'parent_id': 'a'}),
      s('c', 'Names for a cat', today, {'chat': true, 'mode': 'chat', 'project': '', 'branch': ''}),
      s('d', 'Which database', before, {'mode': 'research'}),
      s('e', 'Plan the mobile release', before, {'mode': 'plan', 'project': 'mu', 'status': 'done'}),
      for (var i = 0; i < 20; i++) s('o$i', 'Older session ${i + 1}', old),
      s('z', 'Old experiment', old, {'archived': true}),
    ];
    return snap;
  }

  /// A run with everything the deck can show: steps, a check, messages that wait.
  Map<String, dynamic> busyChat() {
    final snap = cloneMap(fixture('snapshot_running'));
    (snap['active_session'] as Map<String, dynamic>).addAll({
      'check': {'state': 'passed', 'command': 'npm test', 'headline': '128 tests passed', 'stale': false},
      'held': [
        {'id': 'h1', 'text': 'Also add a test for the dark look', 'attachments': 0, 'truncated': false},
        {'id': 'h2', 'text': 'And update the changelog', 'attachments': 1, 'truncated': false},
      ],
    });
    return snap;
  }

  Map<String, dynamic> withMuAgent() {
    final snap = cloneMap(fixture('snapshot_idle'));
    final lead = ((snap['active_session'] as Map)['nodes'] as List).first as Map;
    lead['lead_model'] = lead['model'];
    lead['model'] = 'mu Agent';
    lead['provider'] = 'mu';
    return snap;
  }

  void catalog(Rig r) => r.fake.responder = (a, p) {
        if (a != 'models') return null;
        final data = cloneMap((fixture('replies')['models'] as Map).cast<String, dynamic>());
        (data['models'] as List).addAll([
          {'id': 'local/nemotron-3.5-bolt', 'name': 'Nemotron 3.5 Bolt', 'provider': 'local'},
          {'id': 'local/qwen3.5-9b', 'name': 'Qwen3.5 9B', 'provider': 'local'},
        ]);
        return Reply(ok: true, data: data);
      };

  void paper(Rig r) => r.core.appearance.value = Brightness.light;

  for (final light in [false, true]) {
    final suffix = light ? '_light' : '';
    testWidgets('sessions, many$suffix', (t) async {
      final rig = await open(t, '', snapshot: manySessions(), session: false, setup: light ? paper : null);
      await _shot(t, 'home_many$suffix');
      if (!light) {
        final list = find.byType(ListView);
        await t.drag(list, const Offset(0, -500));
        await settle(t);
        await _shot(t, 'home_many_scrolled');
        await t.fling(list, const Offset(0, -5000), 9000);
        for (var i = 0; i < 8; i++) {
          await settle(t);
        }
        expect(t.getRect(find.text('Archived (1)')).bottom, lessThan(t.getRect(find.byTooltip('New session')).top));
        await _shot(t, 'home_many_end');
      }
      await rig.shutdown(t);
    });
    testWidgets('models with mu Agent$suffix', (t) async {
      final rig = await open(t, '', snapshot: withMuAgent(), setup: (r) {
        catalog(r);
        if (light) paper(r);
      });
      unawaited(ModelsScreen.open(t.element(find.byType(TabBar))));
      await _shot(t, 'models_mu_agent$suffix');
      await t.tap(find.bySemanticsLabel(RegExp('^Lead: ')));
      await settle(t);
      await _shot(t, 'model_sheet$suffix');
      await rig.shutdown(t);
    });
  }

  testWidgets('sessions: searching, and nothing found', (t) async {
    final rig = await open(t, '', snapshot: manySessions(), session: false);
    await t.tap(find.byType(TextField));
    await _shot(t, 'home_search');
    await t.enterText(find.byType(TextField), 'zebra');
    await _shot(t, 'home_search_none');
    await rig.shutdown(t);
  });

  testWidgets('no sessions yet', (t) async {
    final rig = await open(t, '', snapshot: cloneMap(fixture('snapshot_idle'))..['sessions'] = <dynamic>[], session: false);
    await _shot(t, 'home_empty');
    await rig.shutdown(t);
  });

  testWidgets('session drawer', (t) async {
    final snap = manySessions();
    (snap['active_session'] as Map<String, dynamic>)['id'] = snap['active_session_id'] = 'a';
    final rig = await open(t, '', snapshot: snap);
    await t.tap(find.bySemanticsLabel(RegExp('Switch session')).first);
    await settle(t);
    await _shot(t, 'drawer');
    await rig.shutdown(t);
  });

  testWidgets('a local model is the choice', (t) async {
    final snap = withMuAgent();
    (((snap['active_session'] as Map)['nodes'] as List).first as Map<String, dynamic>).addAll({'model': 'Qwen3.5 9B', 'provider': 'local', 'lead_model': ''});
    final rig = await open(t, '', snapshot: snap, setup: catalog);
    unawaited(ModelsScreen.open(t.element(find.byType(TabBar))));
    await settle(t);
    await t.tap(find.bySemanticsLabel(RegExp('^Lead: ')));
    await _shot(t, 'model_sheet_local');
    await rig.shutdown(t);
  });

  testWidgets('chat with steps, check and waiting messages, closed and open', (t) async {
    final rig = await open(t, '', snapshot: busyChat());
    await _shot(t, 'chat_deck');
    await t.tap(find.bySemanticsLabel(RegExp('^Steps, ')));
    await _shot(t, 'chat_deck_steps');
    Navigator.of(t.element(find.byType(TabBar))).pop();
    await settle(t);
    await t.tap(find.bySemanticsLabel(RegExp('messages waiting')));
    await _shot(t, 'chat_deck_waiting');
    await rig.shutdown(t);
  });

  testWidgets('settings and workers on paper', (t) async {
    final rig = await open(t, 'snapshot_running', backend: TestBackend(), setup: paper);
    await tab(t, 'Workers');
    await t.tap(find.text('Coder #1'));
    await _shot(t, 'squad_light');
    Navigator.of(t.element(find.byType(TabBar))).pop();
    await settle(t);
    await t.tap(find.byIcon(Icons.settings_outlined).first);
    await _shot(t, 'settings_light');
    await rig.shutdown(t);
  });

  testWidgets('a narrow phone, and large text', (t) async {
    for (final (name, scale) in [('360', 1.0), ('large_text', 1.3)]) {
      final rig = await open(t, '', snapshot: busyChat(), size: const Size(360, 780), textScale: scale);
      await _shot(t, 'chat_$name');
      await tab(t, 'Workers');
      await _shot(t, 'squad_$name');
      await rig.shutdown(t);
      final home = await open(t, '', snapshot: manySessions(), size: const Size(360, 780), textScale: scale, session: false, backend: TestBackend());
      await _shot(t, 'home_$name');
      await t.tap(find.byIcon(Icons.settings_outlined).first);
      await _shot(t, 'settings_$name');
      await home.shutdown(t);
      final models = await open(t, '', snapshot: withMuAgent(), size: const Size(360, 780), textScale: scale, setup: catalog);
      unawaited(ModelsScreen.open(t.element(find.byType(TabBar))));
      await settle(t);
      await t.tap(find.bySemanticsLabel(RegExp('^Lead: ')));
      await _shot(t, 'model_sheet_$name');
      await models.shutdown(t);
    }
  });
}
