import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:mu_mobile/protocol/protocol.dart';
import 'package:mu_mobile/ui/material.dart';
import 'package:mu_mobile/ui/screens/home_screen.dart';
import 'package:mu_mobile/ui/widgets/chat_extras.dart';
import 'package:mu_mobile/ui/widgets/next_step.dart';
import 'package:mu_mobile/ui/widgets/pressable.dart';
import 'package:mu_mobile/ui/widgets/composer.dart';

import 'support/harness.dart';

/// The idle session as a new desktop sends it, with [active] and [quotas] merged in.
Map<String, dynamic> newDesktop({Map<String, dynamic> active = const {}, Map<String, dynamic> quotas = const {}, String fixtureName = 'snapshot_idle'}) {
  final m = cloneMap(fixture(fixtureName));
  m['caps'] = {...m['caps'] as List, 'any_session', 'folders', 'run_actions', 'chat', 'modes', 'tasks', 'tool_details', 'media', 'check'}.toList();
  (m['active_session'] as Map<String, dynamic>).addAll(active);
  m['quotas'] = {...(m['quotas'] as Map? ?? {}), ...quotas};
  return m;
}

Finder field() => find.descendant(of: find.byType(Composer), matching: find.byType(TextField));

Future<void> openMenu(WidgetTester t) async {
  await t.tap(find.bySemanticsLabel('Session menu'));
  await settle(t);
}

// A 1x1 PNG.
const tinyPng = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==';
const pictureReply = Reply(ok: true, data: {'ok': true, 'base64': tinyPng});
const retryLine = 'Could not load, tap to retry';

/// A connected desktop that answers `media` with [reply] (change [Rig.fake]'s responder later), showing [src].
Future<Rig> showPicture(WidgetTester t, Reply reply, {String src = 'C:/shots/a.png', String alt = '', Map<String, dynamic>? desktop}) async {
  final rig = Rig();
  rig.fake.responder = (action, _) => action == 'media' ? reply : null;
  await rig.connect(t, desktop ?? newDesktop(), open: false);
  await pumpWidgetUnderCore(t, rig, MuPicture(src, alt: alt), size: const Size(320, 640));
  await t.pump();
  return rig;
}

Future<void> reconnect(WidgetTester t, Rig rig) async {
  await rig.status(t, 'disconnected');
  await rig.emit(t, newDesktop());
  await t.pump();
}

Future<void> expectPicture(WidgetTester t) async {
  await t.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 50)));
  await t.pump();
  expect(t.widget<RawImage>(find.byType(RawImage)).image, isNotNull);
  expect(find.text(retryLine), findsNothing);
}

void main() {
  testWidgets('a picture lost with the link loads by itself when the link is back', (t) async {
    t.platformDispatcher.textScaleFactorTestValue = 2;
    addTearDown(t.platformDispatcher.clearTextScaleFactorTestValue);
    final name = 'a very long picture name ' * 6;
    final rig = await showPicture(t, Reply.failure('disconnected'), alt: name);
    expect(find.text(retryLine), findsOneWidget);
    expect(find.bySemanticsLabel('Picture: $name. $retryLine'), findsOneWidget);
    expect(t.getSize(find.byType(Pressable)).height, greaterThanOrEqualTo(48));
    expectNoException(t);
    rig.fake.responder = (action, _) => action == 'media' ? pictureReply : null;
    await reconnect(t, rig);
    await expectPicture(t);
    expect(rig.fake.sentOf('media'), hasLength(2));
    await reconnect(t, rig); // a loaded picture is not asked again
    expect(rig.fake.sentOf('media'), hasLength(2));
    await rig.shutdown(t);
  });

  testWidgets('a refused picture is only asked again on a tap', (t) async {
    final rig = await showPicture(t, Reply.failure('media_not_found'));
    await reconnect(t, rig);
    expect(rig.fake.sentOf('media'), hasLength(1));
    rig.fake.responder = (action, _) => action == 'media' ? pictureReply : null;
    rig.fake.holdReplies = true;
    await t.tap(find.text(retryLine));
    await t.pump();
    expect(find.byType(CircularProgressIndicator), findsOneWidget);
    rig.fake.releaseHeld();
    await t.pump();
    await expectPicture(t);
    expect(rig.fake.sentOf('media'), hasLength(2));
    await rig.shutdown(t);
  });

  testWidgets('a picture that can never load shows only its name', (t) async {
    for (final (src, desktop) in [('https://x.test/web.png', newDesktop()), ('C:/shots/web.png', fixture('snapshot_idle')..remove('caps'))]) {
      final rig = await showPicture(t, pictureReply, src: src, desktop: desktop);
      expect(find.text('web.png'), findsOneWidget);
      expect(find.text(retryLine), findsNothing);
      expect(find.byType(Pressable), findsNothing);
      expect(rig.fake.sentOf('media'), isEmpty);
      await rig.shutdown(t);
    }
  });

  testWidgets('a request that fails after the link came back is asked once more, not in a loop', (t) async {
    final rig = Rig();
    rig.fake.responder = (action, _) => action == 'media' ? Reply.failure('timeout') : null;
    await rig.connect(t, newDesktop(), open: false);
    rig.fake.holdReplies = true;
    await pumpWidgetUnderCore(t, rig, const MuPicture('C:/shots/a.png'));
    await reconnect(t, rig);
    expect(rig.fake.sentOf('media'), hasLength(1));
    rig.fake.releaseHeld();
    await t.pump();
    await t.pump();
    expect(rig.fake.sentOf('media'), hasLength(2));
    rig.fake.releaseHeld();
    await t.pump();
    await t.pump();
    expect(rig.fake.sentOf('media'), hasLength(2));
    expect(find.text(retryLine), findsOneWidget);
    await rig.shutdown(t);
  });

  testWidgets('a suggested reply fills the box and is not sent by itself', (t) async {
    final rig = Rig();
    await pumpApp(t, rig);
    await rig.connect(t, newDesktop(active: {'suggestion': 'Run the tests too'}));
    await settle(t);
    await t.tap(find.text('Run the tests too'));
    await settle(t);
    expect(t.widget<TextField>(field()).controller!.text, 'Run the tests too');
    expect(rig.fake.sentOf('send_prompt'), isEmpty);
    expectNoException(t);
    await rig.shutdown(t);
  });

  testWidgets('typing / lists the commands; a tap writes one', (t) async {
    final rig = Rig();
    await pumpApp(t, rig);
    await rig.connect(t, newDesktop());
    await t.tap(field());
    await t.enterText(field(), '/re');
    await settle(t);
    expect(find.text('/review'), findsOneWidget);
    expect(find.text('/compact'), findsNothing);
    await t.tap(find.text('/research'));
    await settle(t);
    expect(t.widget<TextField>(field()).controller!.text, '/research ');
    expect(find.text('/review'), findsNothing);
    expectNoException(t);
    await rig.shutdown(t);
  });

  testWidgets('mode: the menu says Research and can change it', (t) async {
    final rig = Rig();
    await pumpApp(t, rig);
    await rig.connect(t, newDesktop(active: {'mode': 'research'}));
    await openMenu(t);
    expect(find.text('Research'), findsWidgets);
    expect(find.text('Plan mode'), findsNothing);
    await t.tap(find.text('Mode'));
    await settle(t);
    await t.tap(find.text('Build'));
    await settle(t);
    expect(rig.fake.sentOf('set_mode').single.params['mode'], 'build');
    expectNoException(t);
    await rig.shutdown(t);
  });

  testWidgets('a chat has no modes, workers or changes, and can go on in a project', (t) async {
    final rig = Rig();
    await pumpApp(t, rig);
    await rig.connect(t, newDesktop(active: {'mode': 'chat'}));
    await settle(t);
    expect(find.byTooltip('Workers'), findsNothing);
    expect(find.byTooltip('Changes'), findsNothing);
    await openMenu(t);
    expect(find.text('Mode'), findsNothing);
    expect(find.text('Plan mode'), findsNothing);
    expect(find.text('Continue in a project'), findsOneWidget);
    expectNoException(t);
    await rig.shutdown(t);
  });

  testWidgets('suggested task: start and dismiss', (t) async {
    final rig = Rig();
    await pumpApp(t, rig);
    await rig.connect(t, newDesktop(active: {
      'side_tasks': [
        {'id': 't1', 'title': 'Fix the flaky login test', 'why': 'It fails one time in ten'},
      ],
    }));
    await settle(t);
    await t.tap(find.text('Start'));
    await settle(t);
    expect(rig.fake.sentOf('start_task').single.params['task_id'], 't1');
    await t.tap(find.bySemanticsLabel('Dismiss the suggested task'));
    await settle(t);
    expect(rig.fake.sentOf('dismiss_task').single.params['task_id'], 't1');
    expectNoException(t);
    await rig.shutdown(t);
  });

  testWidgets('check: the result shows in the chat with its reason', (t) async {
    final rig = Rig();
    await pumpApp(t, rig);
    await rig.connect(t, newDesktop(active: {
      'check': {'state': 'failed', 'command': 'npm test', 'headline': '2 tests failed', 'stale': false},
      'actions': {'review': true, 'retry': true, 'execute_plan': false, 'check': true},
    }));
    await settle(t);
    await t.tap(find.text('Check failed'));
    await settle(t);
    expect(find.text('npm test'), findsOneWidget);
    await t.tap(find.text('Check again'));
    await settle(t);
    expect(rig.fake.sentOf('run_action').single.params['kind'], 'check');
    expectNoException(t);
    await rig.shutdown(t);
  });

  testWidgets('question: header, descriptions and the recommended option', (t) async {
    final rig = Rig();
    await pumpApp(t, rig);
    final snap = newDesktop(fixtureName: 'snapshot_question');
    final item = ((snap['active_session'] as Map)['pending_question'] ?? snap['pending_question']) as Map;
    final first = (item['items'] as List).first as Map<String, dynamic>;
    first.addAll({'header': 'Storage', 'descriptions': [for (final _ in first['options'] as List) 'Why this one'], 'recommended': 0});
    await rig.connect(t, snap);
    expect(find.text('Storage'), findsOneWidget);
    expect(find.text('Why this one'), findsNWidgets((first['options'] as List).length));
    expect(find.textContaining('Recommended'), findsOneWidget);
    expectNoException(t);
    await rig.shutdown(t);
  });

  testWidgets('a limit that will not last is announced on the home screen', (t) async {
    final rig = Rig();
    await pumpApp(t, rig);
    await rig.connect(
        t,
        newDesktop(quotas: {
          'pace': [
            {'name': 'Claude', 'limit': 'weekly', 'reset': 'Sat 14:00', 'runs_out': 'Thu 09:00'},
          ],
        }),
        open: false);
    await settle(t);
    expect(find.textContaining('Claude weekly limit'), findsOneWidget);
    expectNoException(t);
    await rig.shutdown(t);
  });

  test('sessions sit below the one that started them; a loop loses nobody', () {
    SessionSummary s(String id, [String parent = '']) => SessionSummary(id: id, parentId: parent);
    final got = nestSessions([s('b', 'a'), s('x'), s('a'), s('lost', 'gone'), s('p', 'q'), s('q', 'p')]);
    expect([for (final (e, child) in got) '${e.id}$child'], ['xfalse', 'afalse', 'btrue', 'lostfalse', 'pfalse', 'qtrue']);
  });

  test('a tool call stored as JSON reads as lines', () {
    expect(toolLines([jsonEncode({'file_path': 'a.dart', 'old_string': 'x', 'new_string': 'y\nz'})]), ['file_path: a.dart', '', '-x', '+y', '+z']);
    expect(toolLines(['ok', 'done']), ['ok', 'done']);
  });

  test('a denied command is not offered again', () {
    expect(runFailed(const NoteEntry(text: 'Denied: `rm -rf x`', isError: true)), isFalse);
    expect(runFailed(const NoteEntry(text: 'The agent stopped', isError: true)), isTrue);
    expect(runFailed(const NoteEntry(text: 'Approved: `ls`')), isFalse);
  });

  test('a research plan is read once it is complete', () {
    expect(parseResearchPlan('{"summary":"S","angles":[{"title":"A","task":"look'), isNull);
    expect(parseResearchPlan('{"summary":"S","angles":[{"title":"A","task":"look"},{"task":" "}]}')!.angles, [('A', 'look')]);
  });
}
