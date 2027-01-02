import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:mu_mobile/protocol/protocol.dart';
import 'package:mu_mobile/state/session_store.dart';
import 'package:mu_mobile/ui/material.dart';
import 'package:mu_mobile/ui/screens/limits_screen.dart';
import 'package:mu_mobile/ui/screens/models_screen.dart';
import 'package:mu_mobile/ui/widgets/provider_mark.dart';
import 'package:mu_mobile/ui/widgets/stage_model_sheet.dart';

import 'support/harness.dart';

Reply _catalogReply({bool withUnknown = false}) {
  final data = cloneMap((fixture('replies')['models'] as Map).cast<String, dynamic>());
  if (withUnknown) {
    (data['models'] as List).addAll([
      {'id': 'opencode-go/deepseek-v4.1-flash', 'name': 'DeepSeek V4.1', 'provider': 'opencode', 'provider_name': 'OpenCode'},
      {'id': 'acme/nova-1', 'name': 'Nova 1', 'provider': 'acme', 'provider_name': 'Acme AI'},
    ]);
  }
  return Reply(ok: true, data: data);
}

Reply _rolesReply() => const Reply(
      ok: true,
      data: {
        'ok': true,
        'roles': [
          {'id': 'planner', 'name': 'Planner', 'category': 'Think', 'about': 'Designs concrete step-by-step plans before code edits.'},
          {'id': 'scout', 'name': 'Scout', 'category': 'Look', 'about': 'Fast file, symbol, and callsite lookup.'},
          {'id': 'worker', 'name': 'Worker', 'category': 'Do', 'about': 'Implements the brief in an isolated worktree.'},
          {'id': 'diff-reviewer', 'name': 'Diff Reviewer', 'category': 'Check', 'about': 'Audits bugs, regressions, and edge cases.'},
        ],
      },
    );

Map<String, dynamic> _idleSnap({bool singleLead = false, bool withStagesCap = true}) {
  final m = cloneMap(fixture('snapshot_running'));
  m['running'] = false;
  final caps = List<String>.from(m['caps'] as List);
  if (withStagesCap && !caps.contains('stages')) caps.add('stages');
  if (!withStagesCap) caps.remove('stages');
  m['caps'] = caps;
  if (singleLead) {
    final nodes = (m['active_session']['nodes'] as List);
    m['active_session']['nodes'] = [nodes.first];
  }
  return m;
}

Future<void> _openModels(WidgetTester t) async {
  unawaited(ModelsScreen.open(t.element(find.byType(TabBar))));
  await settle(t);
}

void main() {
  group('Quotas.parse and ProviderMark', () {
    test('parses quotas.list in order with any windows, notes and unknown providers', () {
      final q = Quotas.parse({
        'list': [
          {
            'id': 'opencode',
            'name': 'OpenCode',
            'provider': 'opencode',
            'plan': 'Go',
            'note': null,
            'windows': [
              {'label': '5-hour', 'used_pct': 15.0, 'reset': '3h'},
              {'label': 'Weekly', 'used_pct': 40.0, 'reset': '5d'},
              {'label': 'Monthly', 'used_pct': 70.0, 'reset': '18d'},
            ],
          },
          {
            'id': 'gemini',
            'name': 'Gemini',
            'provider': 'gemini',
            'plan': null,
            'note': 'Google AI Ultra via Pi: separate monthly allowance (no meter yet)',
            'windows': <dynamic>[],
          },
          {
            'id': 'acme',
            'name': 'Acme AI',
            'provider': 'acme',
            'plan': 'Team',
            'note': null,
            'windows': [
              {'label': 'Daily', 'used_pct': 25.0, 'reset': '9h'},
            ],
          },
        ],
      });
      expect(q.isEmpty, isFalse);
      expect(q.entries.map((e) => e.id).toList(), ['opencode', 'gemini', 'acme']);
      expect(q.entries[0].windows.map((w) => w.label).toList(), ['5-hour', 'Weekly', 'Monthly']);
      expect(q.entries[1].hasWindows, isFalse);
      expect(q.entries[1].note, contains('Google AI Ultra'));
      expect(q.entries[2].name, 'Acme AI');
      expect(q.entries[2].windows.single.label, 'Daily');
    });

    test('falls back to legacy fields when desktop sends no list', () {
      final q = Quotas.parse({
        'claude': {
          'five_hour': {'used_pct': 42.0, 'reset': '1h 2m'},
          'weekly': {'used_pct': 80.0, 'reset': '2d'},
          'plan': 'Max',
        },
        'codex': null,
        'gemini': null,
        'grok': {
          'monthly': {'used_pct': 37.0, 'reset': '9d'},
          'plan': 'SuperGrok',
        },
      });
      expect(q.entries.map((e) => e.id).toList(), ['claude', 'codex', 'gemini', 'grok']);
      expect(q.entries[0].windows.map((w) => w.label).toList(), ['5-hour', 'Weekly']);
      expect(q.entries[3].windows.single.label, 'Monthly');
    });

    test('ProviderMark handles OpenCode, model maker priority, and unknown provider letter tile', () {
      expect(markOf('opencode'), 'opencode');
      expect(markOf('opencode', 'opencode-go/deepseek-v4.1-flash', 'DeepSeek V4.1'), 'local:deepseek');
      expect(markOf('acme', '', 'Acme AI'), 'letter:A');
      expect(markOf('zephyr'), 'letter:Z');
      expect(modelProviderTitle('acme', const [ModelOption(id: 'acme/nova-1', name: 'Nova 1', provider: 'acme', providerName: 'Acme AI')]), 'Acme AI');
      expect(modelProviderTitle('opencode', const [ModelOption(id: 'opencode-go/x', name: 'X', provider: 'opencode')]), 'OpenCode');
    });
  });

  group('Add and remove stages', () {
    testWidgets('empty Helps shows explanation + Add a model; two-step sheet with Back keeps role and adds stage', (t) async {
      final rig = Rig();
      rig.fake.responder = (a, p) => switch (a) {
            'stage_roles' => _rolesReply(),
            'models' => _catalogReply(withUnknown: true),
            'add_stage' => const Reply(ok: true, data: {'ok': true, 'stage': 1}),
            _ => null,
          };
      await pumpApp(t, rig);
      await rig.connect(t, _idleSnap(singleLead: true));
      await _openModels(t);

      expect(find.text('Helps'), findsOneWidget);
      expect(find.textContaining('Helpers take on tasks'), findsOneWidget);
      expect(find.text('Add a model'), findsOneWidget);

      await t.tap(find.text('Add a model'));
      await settle(t);

      // Step 1: role picker grouped by category
      expect(find.text('What should it do?'), findsOneWidget);
      expect(find.text('Think'), findsOneWidget);
      expect(find.text('Worker'), findsOneWidget);

      await t.tap(find.text('Worker'));
      await settle(t);

      // Step 2: model & effort picker with role button and custom provider group
      expect(find.text('Model and effort'), findsOneWidget);
      expect(find.text('Add Worker'), findsOneWidget);
      expect(find.text('Acme AI'), findsOneWidget);

      // Back returns to roles and keeps Worker selected
      await t.tap(find.text('Back'));
      await settle(t);
      expect(find.text('What should it do?'), findsOneWidget);
      expect(find.bySemanticsLabel(RegExp('^Worker.*selected\$')), findsOneWidget);

      // Forward again, pick model + effort, submit
      await t.tap(find.text('Worker'));
      await settle(t);
      await t.ensureVisible(find.text('Claude Haiku 5.5'));
      await settle(t);
      await t.tap(find.text('Claude Haiku 5.5'));
      await settle(t);
      await t.tap(find.text('High').last);
      await settle(t);
      await t.tap(find.text('Add Worker'));
      await settle(t);

      final sent = rig.fake.sentOf('add_stage').single.params;
      expect(sent['role'], 'worker');
      expect(sent['model_id'], 'haiku');
      expect(sent['effort'], 'high');
      expect(sent['session_id'], isNotEmpty);
      expect(find.text('Add Worker'), findsNothing);
      expectNoException(t);
      await rig.shutdown(t);
    });

    testWidgets('add_stage error is shown in plain words inside the sheet', (t) async {
      final rig = Rig();
      rig.fake.responder = (a, p) => switch (a) {
            'stage_roles' => _rolesReply(),
            'models' => _catalogReply(),
            'add_stage' => const Reply(ok: false, error: 'too_many_stages'),
            _ => null,
          };
      await pumpApp(t, rig);
      await rig.connect(t, _idleSnap());
      await _openModels(t);

      await t.scrollUntilVisible(find.text('Add a model'), 200, scrollable: find.byType(Scrollable).last);
      await t.tap(find.text('Add a model'));
      await settle(t);
      await t.tap(find.text('Worker').last);
      await settle(t);
      await t.tap(find.text('Claude Haiku 5.5'));
      await settle(t);
      await t.tap(find.text('Add Worker'));
      await settle(t);

      expect(find.textContaining('maximum number of models'), findsOneWidget);
      expect(find.text('Add Worker'), findsOneWidget);
      expectNoException(t);
      await rig.shutdown(t);
    });

    testWidgets('add sheet step 2: no preselected model, system back keeps state and blocks while saving, close and tap outside dismiss', (t) async {
      final rig = Rig();
      rig.fake.responder = (a, p) => switch (a) {
            'stage_roles' => _rolesReply(),
            'models' => _catalogReply(),
            'add_stage' => const Reply(ok: true, data: {'ok': true, 'stage': 1}),
            _ => null,
          };
      await pumpApp(t, rig);
      await rig.connect(t, _idleSnap(singleLead: true));
      await _openModels(t);

      Future<void> openStep2() async {
        await t.tap(find.text('Add a model'));
        await settle(t);
        await t.tap(find.text('Worker'));
        await settle(t);
      }

      await openStep2();

      // No model is preselected; Add Worker stays disabled until a model is picked.
      expect(find.byIcon(Icons.check_rounded), findsNothing);
      await t.tap(find.text('Add Worker'));
      await settle(t);
      expect(rig.fake.sentOf('add_stage'), isEmpty);

      // Pick model and effort, then Android system back returns to roles keeping role, model, and effort.
      await t.tap(find.text('Claude Haiku 5.5'));
      await settle(t);
      await t.tap(find.text('High').last);
      await settle(t);
      await t.binding.handlePopRoute();
      await settle(t);
      expect(find.text('What should it do?'), findsOneWidget);
      expect(find.bySemanticsLabel(RegExp('^Worker.*selected\$')), findsOneWidget);

      await t.tap(find.text('Worker'));
      await settle(t);
      expect(find.bySemanticsLabel('Claude Haiku 5.5, selected'), findsOneWidget);
      expect(find.bySemanticsLabel('Effort High, selected'), findsOneWidget);

      // Close button in step 2 dismisses the whole sheet.
      await t.tap(find.bySemanticsLabel('Close'));
      await settle(t);
      expect(find.text('Model and effort'), findsNothing);
      expect(find.text('What should it do?'), findsNothing);

      // Tap outside in step 2 dismisses the whole sheet (short list so scrim is visible at top).
      rig.fake.responder = (a, p) => switch (a) {
            'stage_roles' => _rolesReply(),
            'models' => const Reply(ok: true, data: {
                'ok': true,
                'models': [
                  {'id': 'haiku', 'name': 'Claude Haiku 5.5', 'provider': 'claude', 'provider_name': 'Claude'},
                ],
                'efforts': ['low', 'medium', 'high'],
              }),
            'add_stage' => const Reply(ok: true, data: {'ok': true, 'stage': 1}),
            _ => null,
          };
      await openStep2();
      await t.tapAt(const Offset(10, 10));
      await settle(t);
      expect(find.text('Model and effort'), findsNothing);
      expect(find.text('What should it do?'), findsNothing);

      // While saving, system back does nothing; when add finishes, the sheet closes.
      await openStep2();
      await t.tap(find.text('Claude Haiku 5.5'));
      await settle(t);
      rig.fake.holdReplies = true;
      await t.tap(find.text('Add Worker'));
      await t.pump();
      await t.binding.handlePopRoute();
      await t.pump();
      expect(find.text('Model and effort'), findsOneWidget);
      expect(find.text('What should it do?'), findsNothing);

      rig.fake.holdReplies = false;
      rig.fake.releaseHeld();
      await settle(t);
      expect(find.text('Model and effort'), findsNothing);
      expect(rig.fake.sentOf('add_stage'), hasLength(1));
      expectNoException(t);
      await rig.shutdown(t);
    });

    testWidgets('add sheet step 2 fits 360x640 with keyboard open and at text scale 1.5', (t) async {
      final rig = Rig();
      rig.fake.responder = (a, p) => switch (a) {
            'stage_roles' => _rolesReply(),
            'models' => _catalogReply(withUnknown: true),
            _ => null,
          };
      await pumpApp(t, rig, size: const Size(360, 640));
      await rig.connect(t, _idleSnap(singleLead: true));
      await _openModels(t);

      await t.tap(find.text('Add a model'));
      await settle(t);
      await t.tap(find.text('Planner'));
      await settle(t);

      // Open a 200 px software keyboard on the 360x640 screen.
      t.view.viewInsets = const FakeViewPadding(bottom: 200);
      addTearDown(t.view.resetViewInsets);
      await settle(t);

      const visibleBottom = 640.0 - 200.0;
      final searchRect = t.getRect(find.byType(TextField));
      final addRect = t.getRect(find.text('Add Planner'));
      final modelRow = find.text('Claude Opus 5.6').last;
      final modelRect = t.getRect(modelRow);

      expect(searchRect.top, greaterThanOrEqualTo(0));
      expect(searchRect.bottom, lessThanOrEqualTo(visibleBottom));
      expect(modelRect.top, greaterThanOrEqualTo(searchRect.bottom));
      expect(modelRect.bottom, lessThanOrEqualTo(addRect.top));
      expect(addRect.bottom, lessThanOrEqualTo(visibleBottom));
      expectNoException(t);
      await rig.shutdown(t);

      // Also verify text scale 1.5 without overflow.
      final rigLarge = Rig();
      rigLarge.fake.responder = (a, p) => switch (a) {
            'stage_roles' => _rolesReply(),
            'models' => _catalogReply(withUnknown: true),
            _ => null,
          };
      t.view.resetViewInsets();
      await pumpApp(t, rigLarge, size: const Size(360, 640), textScale: 1.5);
      await rigLarge.connect(t, _idleSnap(singleLead: true));
      await _openModels(t);
      await t.tap(find.text('Add a model'));
      await settle(t);
      await t.tap(find.text('Planner'));
      await settle(t);
      expect(find.text('Add Planner'), findsOneWidget);
      expectNoException(t);
      await rigLarge.shutdown(t);
    });

    testWidgets('run starting while add sheet is open locks controls live', (t) async {
      final rig = Rig();
      rig.fake.responder = (a, p) => switch (a) {
            'stage_roles' => _rolesReply(),
            'models' => _catalogReply(),
            _ => null,
          };
      await pumpApp(t, rig);
      final snap = _idleSnap();
      await rig.connect(t, snap);
      await _openModels(t);

      await t.scrollUntilVisible(find.text('Add a model'), 200, scrollable: find.byType(Scrollable).last);
      await t.tap(find.text('Add a model'));
      await settle(t);
      await t.tap(find.text('Worker').last);
      await settle(t);
      expect(find.textContaining('A run is active'), findsNothing);

      // Run starts while sheet is open.
      final runningSnap = cloneMap(snap)..['running'] = true;
      await rig.emit(t, runningSnap);
      await settle(t);

      expect(find.textContaining('A run is active'), findsOneWidget);
      await t.tap(find.text('Add Worker'));
      await settle(t);
      expect(rig.fake.sentOf('add_stage'), isEmpty);
      expectNoException(t);
      await rig.shutdown(t);
    });

    testWidgets('remove helper asks confirmation naming it and sends remove_stage', (t) async {
      final rig = Rig();
      rig.fake.responder = (a, p) => switch (a) {
            'models' => _catalogReply(),
            'remove_stage' => const Reply(ok: true, data: {'ok': true}),
            _ => null,
          };
      await pumpApp(t, rig);
      await rig.connect(t, _idleSnap());
      await _openModels(t);

      // Lead has no Remove button.
      await t.tap(find.bySemanticsLabel(RegExp('^Lead: ')));
      await settle(t);
      expect(find.text('Remove'), findsNothing);
      await t.binding.handlePopRoute();
      await settle(t);

      // Helper has Remove with confirmation naming it.
      final workerRow = find.bySemanticsLabel(RegExp('^Worker: '));
      await t.scrollUntilVisible(workerRow, 200, scrollable: find.byType(Scrollable).last);
      await t.tap(workerRow);
      await settle(t);
      expect(find.text('Remove'), findsOneWidget);
      await t.tap(find.text('Remove'));
      await settle(t);
      expect(find.text('Remove Worker?'), findsOneWidget);

      await t.tap(find.text('Remove').last);
      await settle(t);
      final sent = rig.fake.sentOf('remove_stage').single.params;
      expect(sent['stage'], 1);
      expect(sent['role'], 'Worker');
      expect(sent['session_id'], isNotEmpty);
      expect(find.text('Model and effort'), findsNothing);
      expectNoException(t);
      await rig.shutdown(t);
    });

    testWidgets('add row is hidden without stages cap', (t) async {
      final rig = Rig();
      await pumpApp(t, rig);
      await rig.connect(t, _idleSnap(singleLead: true, withStagesCap: false));
      await _openModels(t);
      expect(find.text('Add a model'), findsNothing);
      expect(find.text('Helps'), findsNothing);
      expectNoException(t);
      await rig.shutdown(t);
    });
  });

  testWidgets('Usage screen renders OpenCode, unknown provider tile, and Gemini Ultra note from quotas.list', (t) async {
    final rig = Rig();
    final snap = _idleSnap();
    snap['quotas'] = {
      'list': [
        {
          'id': 'opencode',
          'name': 'OpenCode',
          'provider': 'opencode',
          'plan': 'Go',
          'note': null,
          'windows': [
            {'label': '5-hour', 'used_pct': 18.0, 'reset': '3h'},
            {'label': 'Weekly', 'used_pct': 45.0, 'reset': '4d'},
            {'label': 'Monthly', 'used_pct': 62.0, 'reset': '15d'},
          ],
        },
        {
          'id': 'acme',
          'name': 'Acme AI',
          'provider': 'acme',
          'plan': 'Team',
          'note': null,
          'windows': [
            {'label': 'Daily', 'used_pct': 74.0, 'reset': '6h'},
          ],
        },
        {
          'id': 'gemini',
          'name': 'Gemini',
          'provider': 'gemini',
          'plan': null,
          'note': 'Google AI Ultra via Pi: separate monthly allowance (no meter yet)',
          'windows': <dynamic>[],
        },
      ],
    };
    await pumpApp(t, rig);
    await rig.connect(t, snap, open: false);
    unawaited(LimitsScreen.open(t.element(find.byType(Navigator).first)));
    await settle(t);

    expect(find.text('OpenCode'), findsOneWidget);
    expect(find.text('Go'), findsOneWidget);
    expect(find.text('Acme AI'), findsOneWidget);
    expect(find.text('A'), findsOneWidget); // neutral letter tile
    expect(find.text('Daily'), findsOneWidget);
    await t.scrollUntilVisible(find.textContaining('Google AI Ultra'), 200, scrollable: find.byType(Scrollable).last);
    expect(find.textContaining('Google AI Ultra'), findsOneWidget);
    expectNoException(t);
    await rig.shutdown(t);
  });
}
