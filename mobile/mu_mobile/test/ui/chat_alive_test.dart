import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:mu_mobile/protocol/protocol.dart';
import 'package:mu_mobile/ui/material.dart';
import 'package:mu_mobile/ui/motion.dart';
import 'package:mu_mobile/ui/screens/home_screen.dart';
import 'package:mu_mobile/ui/screens/session_screen.dart';
import 'package:mu_mobile/ui/widgets/composer.dart';
import 'package:mu_mobile/ui/widgets/entry_rows.dart';
import 'package:mu_mobile/ui/widgets/live_clock.dart';
import 'package:mu_mobile/ui/widgets/text_reveal.dart';

import 'support/harness.dart';

Finder _field() => find.descendant(of: find.byType(Composer), matching: find.byType(TextField));
Finder _action() => find.byKey(const ValueKey('composer-action'));

void main() {
  // -- 1. ONE BUTTON -------------------------------------------------------------------------------------------------

  testWidgets('composer actions: idle/empty, idle/text, running/empty, running/text, attachments, 600ms guards', (t) async {
    final rig = Rig();
    final snap = cloneMap(fixture('snapshot_idle'));
    await pumpApp(t, rig, size: const Size(360, 740));
    await rig.connect(t, snap);

    // 1. Idle & empty -> disabled Send.
    final actionEl = t.element(_action());
    expect(find.descendant(of: _action(), matching: find.byIcon(Icons.arrow_upward_rounded)), findsOneWidget);
    expect(find.text('Queue'), findsNothing);
    expect(find.text('Send now'), findsNothing);
    await t.tap(_action());
    await t.pump();
    expect(rig.fake.sentOf('send_prompt'), isEmpty);

    // 2. Idle & text -> enabled Send (single button).
    await t.enterText(_field(), 'hello');
    await settle(t);
    expect(t.element(_action()), same(actionEl));
    expect(find.descendant(of: _action(), matching: find.byIcon(Icons.arrow_upward_rounded)), findsOneWidget);
    expect(find.text('Queue'), findsNothing);
    expect(find.text('Send now'), findsNothing);

    // Spaces only -> still disabled Send.
    await t.enterText(_field(), '   ');
    await t.pump();
    await t.tap(_action());
    await t.pump();
    expect(rig.fake.sentOf('send_prompt'), isEmpty);

    // 3. Running & empty (spaces only) -> Stop, SAME Element (no remount).
    final runningSnap = cloneMap(snap)..['running'] = true;
    await rig.emit(t, runningSnap);
    await settle(t);
    expect(t.element(_action()), same(actionEl));
    expect(find.descendant(of: _action(), matching: find.byIcon(Icons.stop_rounded)), findsOneWidget);

    // 4. Running & text -> Stop opens into Queue and Send now, same Element.
    await t.enterText(_field(), 'follow up');
    await settle(t);
    expect(t.element(_action()), same(actionEl));
    expect(find.text('Queue'), findsOneWidget);
    expect(find.text('Send now'), findsOneWidget);
    expect(find.descendant(of: _action(), matching: find.byIcon(Icons.stop_rounded)), findsNothing);

    // Clear text while running -> merges back into Stop -> 600 ms guard blocks immediate tap!
    await t.enterText(_field(), '');
    await t.pump();
    await t.pump(const Duration(milliseconds: 280)); // spring settled, still inside 600 ms guard
    expect(find.descendant(of: _action(), matching: find.byIcon(Icons.stop_rounded)), findsOneWidget);
    await t.tap(_action());
    await t.pump();
    expect(find.text('Stop now?'), findsNothing, reason: '600 ms guard must block accidental tap after merge to Stop');

    // After 600 ms total, Stop works normally.
    await t.pump(const Duration(milliseconds: 400));
    await t.tap(_action());
    await settle(t);
    expect(find.text('Stop now?'), findsOneWidget);
    await t.tap(find.text('Cancel'));
    await settle(t);

    // Attachment with empty text while running -> opens into Queue and Send now.
    final state = t.state<ComposerState>(find.byType(Composer));
    state.addAttachmentForTest('log.txt', 128);
    await settle(t);
    expect(t.element(_action()), same(actionEl));
    expect(find.text('Queue'), findsOneWidget);
    expect(find.text('Send now'), findsOneWidget);

    // Run ends while content is present -> merges back into idle Send with 600 ms guard!
    await rig.emit(t, cloneMap(snap)..['running'] = false);
    await t.pump();
    await t.pump(const Duration(milliseconds: 280)); // spring settled, still inside 600 ms guard
    expect(find.descendant(of: _action(), matching: find.byIcon(Icons.arrow_upward_rounded)), findsOneWidget);
    await t.tap(_action());
    await t.pump();
    expect(rig.fake.sentOf('send_prompt'), isEmpty, reason: '600 ms guard must block accidental tap after merge to Send');

    // After 600 ms total, idle Send works normally.
    await t.pump(const Duration(milliseconds: 400));
    await t.runAsync(() async {
      await t.tap(_action());
      await Future<void>.delayed(const Duration(milliseconds: 20));
    });
    await settle(t);
    expect(rig.fake.sentOf('send_prompt'), hasLength(1));

    await rig.shutdown(t);
  });

  testWidgets('Queue and Send now each send the right command exactly once; touch targets >= 48 dp and semantics set', (t) async {
    final rig = Rig();
    await pumpApp(t, rig, size: const Size(360, 740));
    await rig.connect(t, fixture('snapshot_running'));

    await t.enterText(_field(), 'queued follow-up');
    await settle(t);

    // Touch targets >= 48 dp and screen reader labels present.
    final queueBtn = find.bySemanticsLabel('Queue, send after current run');
    final sendNowBtn = find.bySemanticsLabel('Send now, interrupt current run');
    expect(queueBtn, findsOneWidget);
    expect(sendNowBtn, findsOneWidget);
    expect(t.getSize(queueBtn).height, greaterThanOrEqualTo(48));
    expect(t.getSize(queueBtn).width, greaterThanOrEqualTo(48));
    expect(t.getSize(sendNowBtn).height, greaterThanOrEqualTo(48));
    expect(t.getSize(sendNowBtn).width, greaterThanOrEqualTo(48));

    // Queue sends steer: false exactly once.
    await t.runAsync(() async {
      await t.tap(find.text('Queue'));
      await Future<void>.delayed(const Duration(milliseconds: 20));
    });
    await settle(t);
    final sent1 = rig.fake.sentOf('send_prompt');
    expect(sent1, hasLength(1));
    expect(sent1.single.params['text'], 'queued follow-up');
    expect(sent1.single.params['steer'], false);

    // Send now sends steer: true exactly once.
    await t.enterText(_field(), 'interrupt now');
    await settle(t);
    await t.runAsync(() async {
      await t.tap(find.text('Send now'));
      await Future<void>.delayed(const Duration(milliseconds: 20));
    });
    await settle(t);
    final sent2 = rig.fake.sentOf('send_prompt');
    expect(sent2, hasLength(2));
    expect(sent2.last.params['text'], 'interrupt now');
    expect(sent2.last.params['steer'], true);

    await rig.shutdown(t);
  });

  testWidgets('Queue and Send now fit at 360 dp and text scales 1.0, 1.3, and 2.0 with no overflow or truncation', (t) async {
    for (final scale in [1.0, 1.3, 2.0]) {
      final snap = cloneMap(fixture('snapshot_running'));
      final active = snap['active_session'] as Map<String, dynamic>;
      active['mode'] = 'build';
      ((active['nodes'] as List).first as Map<String, dynamic>)
        ..['model'] = 'Claude Opus 5.6'
        ..['effort'] = '';
      final rig = Rig();
      await pumpApp(t, rig, size: const Size(360, 780), textScale: scale);
      await rig.connect(t, snap);
      await t.enterText(_field(), 'check layout at $scale');
      await settle(t);

      expectNoException(t);
      final queueText = find.text('Queue');
      final sendNowText = find.text('Send now');
      expect(queueText, findsOneWidget, reason: 'Queue visible at scale $scale');
      expect(sendNowText, findsOneWidget, reason: 'Send now visible at scale $scale');
      // Labels stay within the 360 dp viewport and never overlap each other.
      final qRect = t.getRect(queueText);
      final sRect = t.getRect(sendNowText);
      expect(qRect.left, greaterThanOrEqualTo(0), reason: 'scale $scale');
      expect(sRect.right, lessThanOrEqualTo(360), reason: 'scale $scale');
      expect(qRect.right <= sRect.left || qRect.bottom <= sRect.top, isTrue, reason: 'no overlap at scale $scale');

      // At 1.0 on 360 dp, the model chip shrinks to its icon to share the row with Queue and Send now.
      if (scale == 1.0) {
        expect(
          find.descendant(of: find.byType(Composer), matching: find.textContaining('Claude Opus 5.6', findRichText: true)),
          findsNothing,
          reason: 'model chip shrinks to icon at 360 dp',
        );
      }
      await rig.shutdown(t);
    }
  });

  testWidgets('composer model chip fits "Claude Opus 5.6" at 360 dp without effort/mode text', (t) async {
    final snap = cloneMap(fixture('snapshot_running'));
    final active = snap['active_session'] as Map<String, dynamic>;
    active['mode'] = 'build';
    ((active['nodes'] as List).first as Map<String, dynamic>)
      ..['model'] = 'Claude Opus 5.6'
      ..['effort'] = '';
    final rig = Rig();
    await pumpApp(t, rig, size: const Size(360, 740));
    await rig.connect(t, snap);
    await t.tap(_field());
    await settle(t);
    final chipText = find.descendant(of: find.byType(Composer), matching: find.textContaining('Claude Opus 5.6', findRichText: true));
    expect(chipText, findsOneWidget);
    final box = t.getSize(chipText);
    expect(box.width, greaterThan(95));
    expectNoException(t);
    await rig.shutdown(t);
  });

  // -- 2. REPLIES FLOW IN --------------------------------------------------------------------------------------------

  group('StreamRevealer', () {
    test('empties small and large backlogs in ~400 ms and never > 800 ms behind', () {
      for (final add in ['Hello world, this is a short chunk.', 'word ' * 400]) {
        final r = StreamRevealer('');
        r.update(add, animate: true);
        expect(r.hasBacklog, isTrue);
        var elapsed = Duration.zero;
        while (r.visibleLength < add.length && elapsed < const Duration(milliseconds: 1000)) {
          r.tick(const Duration(milliseconds: 16));
          elapsed += const Duration(milliseconds: 16);
        }
        expect(r.visibleLength, add.length);
        expect(elapsed.inMilliseconds, lessThanOrEqualTo(500));
        // Fade window settles shortly after.
        while (r.hasBacklog && elapsed < const Duration(milliseconds: 800)) {
          r.tick(const Duration(milliseconds: 16));
          elapsed += const Duration(milliseconds: 16);
        }
        expect(r.hasBacklog, isFalse);
      }
    });

    test('never splits surrogate pairs, flags, or ZWJ emoji clusters', () {
      const text = 'Hi 👨‍👩‍👧‍👦 🇺🇸 café 🚀 done';
      final r = StreamRevealer('');
      r.update(text, animate: true);
      while (r.visibleLength < text.length) {
        r.tick(const Duration(milliseconds: 16));
        final v = r.visibleText;
        // Every intermediate visible string must be valid UTF-16 (no lone surrogates).
        for (var i = 0; i < v.length; i++) {
          final u = v.codeUnitAt(i);
          if (u >= 0xD800 && u <= 0xDBFF) {
            expect(i + 1, lessThan(v.length), reason: 'lone lead surrogate in "$v"');
            final next = v.codeUnitAt(i + 1);
            expect(next, inInclusiveRange(0xDC00, 0xDFFF));
            i++;
          } else {
            expect(u < 0xDC00 || u > 0xDFFF, isTrue, reason: 'lone trail surrogate in "$v"');
          }
        }
        // Family ZWJ cluster must appear either not at all or in full.
        if (v.contains('👨')) {
          expect(v.contains('👨‍👩‍👧‍👦'), isTrue, reason: 'ZWJ cluster split: "$v"');
        }
        if (v.contains('\uD83C\uDDFA')) {
          expect(v.contains('🇺🇸'), isTrue, reason: 'flag cluster split: "$v"');
        }
      }
      expect(r.visibleText, text);
    });

    test('shows everything at once when earlier text was replaced instead of extended', () {
      final r = StreamRevealer('Initial text');
      r.update('Initial text and more', animate: true);
      expect(r.visibleLength, lessThan('Initial text and more'.length));
      // Earlier text replaced: must snap immediately.
      r.update('Completely different reply', animate: true);
      expect(r.visibleText, 'Completely different reply');
      expect(r.hasBacklog, isFalse);
    });
  });

  testWidgets('streaming reveal shows everything at once with reduced motion', (t) async {
    final rig = Rig();
    t.platformDispatcher.accessibilityFeaturesTestValue = const FakeAccessibilityFeatures(disableAnimations: true);
    addTearDown(t.platformDispatcher.clearAccessibilityFeaturesTestValue);
    await pumpApp(t, rig);
    final snap = cloneMap(fixture('snapshot_running'));
    await rig.connect(t, snap);

    final next = cloneMap(snap);
    final entries = (next['active_session'] as Map<String, dynamic>)['entries'] as List;
    (entries[1] as Map<String, dynamic>)['body'] = 'I will split the page into three components, immediately visible.';
    await rig.emit(t, next);
    // Visible on the very first frame with no waiting.
    expect(find.textContaining('immediately visible', findRichText: true), findsOneWidget);
    await rig.shutdown(t);
  });

  // -- 3. OPTIMISTIC BUBBLE ------------------------------------------------------------------------------------------

  testWidgets('optimistic bubble: rises on idle Send, reconciles with real prompt, handles duplicate text', (t) async {
    final rig = Rig();
    final snap = cloneMap(fixture('snapshot_idle'));
    final active = snap['active_session'] as Map<String, dynamic>;
    final entries = List<Map<String, dynamic>>.from(active['entries'] as List);
    await pumpApp(t, rig);
    await rig.connect(t, snap);

    // Send first "ping".
    await t.enterText(_field(), 'ping');
    await t.pump();
    await t.runAsync(() async {
      await t.tap(_action());
      await Future<void>.delayed(const Duration(milliseconds: 20));
    });
    await settle(t);
    expect(find.text('ping'), findsOneWidget);
    expect(t.widget<TextField>(_field()).controller!.text, '');

    // Real prompt arrives -> replaces optimistic bubble with no duplicate.
    entries.add({'kind': 'prompt', 'id': 'p-ping-1', 'text': 'ping', 'time': '14:01', 'badge': ''});
    active['entries'] = List<Map<String, dynamic>>.from(entries);
    await rig.emit(t, cloneMap(snap));
    await settle(t);
    expect(find.text('ping'), findsOneWidget);

    // Send second identical "ping" in a row -> shows optimistic bubble alongside first real one.
    await t.enterText(_field(), 'ping');
    await t.pump();
    await t.runAsync(() async {
      await t.tap(_action());
      await Future<void>.delayed(const Duration(milliseconds: 20));
    });
    await settle(t);
    expect(find.text('ping'), findsNWidgets(2));

    // Second real prompt arrives -> still exactly 2 (no duplicate).
    entries.add({'kind': 'prompt', 'id': 'p-ping-2', 'text': 'ping', 'time': '14:02', 'badge': ''});
    active['entries'] = List<Map<String, dynamic>>.from(entries);
    await rig.emit(t, cloneMap(snap));
    await settle(t);
    expect(find.text('ping'), findsNWidgets(2));
    await rig.shutdown(t);
  });

  testWidgets('optimistic bubble: leaves and restores draft on failure; not created when run active', (t) async {
    final rig = Rig();
    final sendCompleter = Completer<Reply>();
    rig.fake.responder = (action, params) => action == 'send_prompt' ? null : null;
    await pumpApp(t, rig);
    await rig.connect(t, fixture('snapshot_idle'));

    // Failure case.
    rig.fake.responder = (action, params) => action == 'send_prompt' ? Reply.failure('timeout') : null;
    await t.enterText(_field(), 'will fail');
    await t.pump();
    await t.runAsync(() async {
      await t.tap(_action());
      await Future<void>.delayed(const Duration(milliseconds: 20));
    });
    await settle(t);
    expect(t.widget<TextField>(_field()).controller!.text, 'will fail');
    // Only in the TextField, not as a bubble in the transcript.
    expect(find.descendant(of: find.byType(EntryRow), matching: find.text('will fail')), findsNothing);

    // Running case: queued follow-up gets NO optimistic bubble.
    rig.fake.responder = (action, params) => null;
    final runningSnap = cloneMap(fixture('snapshot_idle'))..['running'] = true;
    await rig.emit(t, runningSnap);
    await t.enterText(_field(), 'queued note');
    await settle(t);
    await t.runAsync(() async {
      await t.tap(find.text('Queue'));
      await Future<void>.delayed(const Duration(milliseconds: 20));
    });
    await settle(t);
    expect(find.descendant(of: find.byType(EntryRow), matching: find.text('queued note')), findsNothing);
    expect(sendCompleter.isCompleted, isFalse);
    await rig.shutdown(t);
  });

  // -- 5. QUIETER TOOL STEPS -----------------------------------------------------------------------------------------

  test('summarizeTools formats counts naturally', () {
    const tools = [
      ToolCall(verb: 'Read', target: 'a.dart'),
      ToolCall(verb: 'Read', target: 'b.dart'),
      ToolCall(verb: 'Read', target: 'c.dart'),
      ToolCall(verb: 'Read', target: 'd.dart'),
      ToolCall(verb: 'Edit', target: 'a.dart'),
      ToolCall(verb: 'Write', target: 'e.dart'),
      ToolCall(verb: 'Bash', target: 'flutter test'),
      ToolCall(verb: 'Run', target: 'flutter analyze'),
      ToolCall(verb: 'Shell', target: 'git status'),
    ];
    expect(summarizeTools(tools), 'Read 4 files, edited 2, ran 3 commands');
    expect(summarizeTools(const [ToolCall(verb: 'Read', target: 'a')]), 'Read 1 file');
    expect(summarizeTools(const [ToolCall(verb: 'Edit', target: 'a'), ToolCall(verb: 'Edit', target: 'b')]), 'Edited 2 files');
    expect(summarizeTools(const []), '');
  });

  testWidgets('finished turn with 3+ tools collapses to one summary line and expands on tap; failed stays visible', (t) async {
    final snap = cloneMap(fixture('snapshot_idle'));
    (snap['active_session'] as Map<String, dynamic>)['entries'] = [
      {'kind': 'prompt', 'id': 'p1', 'text': 'Check the code', 'time': '14:00', 'badge': ''},
      {
        'kind': 'turn',
        'id': 't1',
        'role': 'Lead',
        'model': 'Claude Opus 5.6',
        'provider': 'claude',
        'streaming': false,
        'body': 'All done.',
        'tools': [
          {'verb': 'Read', 'target': 'lib/a.dart'},
          {'verb': 'Read', 'target': 'lib/b.dart'},
          {'verb': 'Edit', 'target': 'lib/a.dart', 'added': 4, 'removed': 1},
          {'verb': 'Bash', 'target': 'flutter test'},
          {'verb': 'Failed', 'target': 'cargo check'},
        ],
      },
    ];
    final rig = Rig();
    await pumpApp(t, rig);
    await rig.connect(t, snap);
    await settle(t);

    expect(find.textContaining('Read 2 files, edited 1, ran 1 command'), findsOneWidget);
    expect(find.text('lib/b.dart'), findsNothing);
    expect(find.text('cargo check'), findsOneWidget, reason: 'failed tool stays visible');

    // Tap expands all tools.
    await t.tap(find.textContaining('Read 2 files'));
    await settle(t);
    expect(find.text('lib/b.dart'), findsOneWidget);
    await rig.shutdown(t);
  });

  testWidgets('running turn shows newest 3 tools and hides older under Show N more', (t) async {
    final snap = cloneMap(fixture('snapshot_running'));
    final entries = (snap['active_session'] as Map<String, dynamic>)['entries'] as List;
    (entries[1] as Map<String, dynamic>)['tools'] = [
      {'verb': 'Read', 'target': 'old_1.dart'},
      {'verb': 'Read', 'target': 'old_2.dart'},
      {'verb': 'Read', 'target': 'new_3.dart'},
      {'verb': 'Edit', 'target': 'new_4.dart'},
      {'verb': 'Bash', 'target': 'new_5.dart'},
    ];
    final rig = Rig();
    await pumpApp(t, rig);
    await rig.connect(t, snap);
    await settle(t);

    expect(find.text('Show 2 more'), findsOneWidget);
    expect(find.text('old_1.dart'), findsNothing);
    expect(find.text('new_3.dart'), findsOneWidget);
    expect(find.text('new_4.dart'), findsOneWidget);
    expect(find.text('new_5.dart'), findsOneWidget);

    await t.drag(find.byType(Scrollable).first, const Offset(0, 200));
    await settle(t);
    await t.tap(find.text('Show 2 more'));
    await settle(t);
    expect(find.text('old_1.dart'), findsOneWidget);
    await rig.shutdown(t);
  });

  // -- 7. CHEAPER (REBUILD ISOLATION & IDLE ZERO FRAMES) -------------------------------------------------------------

  testWidgets('update to only the last message rebuilds only that message (header, composer, dock, other rows: 0)', (t) async {
    final rig = Rig();
    await pumpApp(t, rig);
    final snap = cloneMap(fixture('snapshot_running'));
    await rig.connect(t, snap);
    await settle(t);

    final rowsBefore = EntryRow.debugBuilds;
    final headerBefore = SessionScreen.debugHeaderBuilds;
    final composerBefore = Composer.debugBuilds;
    final dockBefore = SessionScreen.debugDockBuilds;

    final next = cloneMap(snap);
    final entries = (next['active_session'] as Map<String, dynamic>)['entries'] as List;
    (entries[1] as Map<String, dynamic>)['body'] = 'I will split the page into three components, cleanly.';
    await rig.emit(t, next);
    await settle(t);

    expect(EntryRow.debugBuilds - rowsBefore, 1, reason: 'only the changed last message rebuilds');
    expect(SessionScreen.debugHeaderBuilds - headerBefore, 0, reason: 'header must not rebuild');
    expect(Composer.debugBuilds - composerBefore, 0, reason: 'composer must not rebuild');
    expect(SessionScreen.debugDockBuilds - dockBefore, 0, reason: 'dock must not rebuild');
    await rig.shutdown(t);
  });

  testWidgets('idle chat schedules zero frames and has zero active transient callbacks', (t) async {
    final rig = Rig();
    await pumpApp(t, rig);
    await rig.connect(t, fixture('snapshot_idle'));
    await settle(t);
    await t.pump();

    expect(t.binding.hasScheduledFrame, isFalse);
    expect(t.binding.transientCallbackCount, 0);
    await rig.shutdown(t);
  });

  // -- REVIEW FIXES: 1. LOST MESSAGE ---------------------------------------------------------------------------------

  testWidgets('composer failure after session switch restores draft for original session without touching new one', (t) async {
    final rig = Rig();
    // Use a desktop without any_session so SessionScreen keeps the same Composer mounted across session switch.
    final snapA = oldDesktop(fixture('snapshot_idle'));
    final sidA = snapA['active_session_id'] as String;
    await pumpApp(t, rig);
    await rig.connect(t, snapA);

    rig.fake.holdReplies = true;
    rig.fake.responder = (action, params) => action == 'send_prompt' ? Reply.failure('timeout') : null;

    await t.enterText(_field(), 'draft for session A');
    await t.pump();
    await t.tap(_action());
    await t.pump();
    expect(t.widget<TextField>(_field()).controller!.text, '');
    expect(rig.core.store.draftFor(sidA), '');

    // Switch to another session while sendPrompt is still in flight.
    final snapB = cloneMap(snapA)
      ..['active_session_id'] = 'sess-other'
      ..['active_session'] = {
        ...cloneMap(snapA['active_session'] as Map<String, dynamic>),
        'id': 'sess-other',
        'title': 'Other session',
        'entries': <dynamic>[],
      };
    await rig.emit(t, snapB);
    await t.pump();
    expect(rig.core.store.sessionId, 'sess-other');

    // Original send now fails: draft must be restored to session A, leaving session B empty.
    await t.runAsync(() async {
      rig.fake.releaseHeld();
      await Future<void>.delayed(const Duration(milliseconds: 20));
    });
    await settle(t);
    expect(rig.core.store.draftFor(sidA), 'draft for session A');
    expect(t.widget<TextField>(_field()).controller!.text, '');

    // Switching back to session A loads the restored draft into the box.
    await rig.emit(t, snapA);
    await t.pump();
    expect(t.widget<TextField>(_field()).controller!.text, 'draft for session A');
    await rig.shutdown(t);
  });

  testWidgets('composer failure after leaving chat screen still restores draft in store', (t) async {
    final rig = Rig();
    final snap = cloneMap(fixture('snapshot_idle'));
    final sid = snap['active_session_id'] as String;
    await pumpApp(t, rig);
    await rig.connect(t, snap);

    rig.fake.holdReplies = true;
    rig.fake.responder = (action, params) => action == 'send_prompt' ? Reply.failure('disconnected') : null;

    await t.enterText(_field(), 'never lose this');
    await t.pump();
    await t.tap(_action());
    await t.pump();
    expect(rig.core.store.draftFor(sid), '');

    // Leave the chat screen back to Home so Composer is unmounted.
    Navigator.of(t.element(find.byType(SessionScreen))).pop();
    await settle(t);
    expect(find.byType(Composer), findsNothing);

    // Send fails after unmount -> stored draft must still have the message.
    await t.runAsync(() async {
      rig.fake.releaseHeld();
      await Future<void>.delayed(const Duration(milliseconds: 20));
    });
    await t.pump();
    expect(rig.core.store.draftFor(sid), 'never lose this');
    await rig.shutdown(t);
  });

  testWidgets('composer failure while user typed new text prepends failed text + attachments with cursor at end; handles throw', (t) async {
    final rig = Rig();
    final snap = cloneMap(fixture('snapshot_idle'));
    final sid = snap['active_session_id'] as String;
    await pumpApp(t, rig);
    await rig.connect(t, snap);

    final state = t.state<ComposerState>(find.byType(Composer));
    state.addAttachmentForTest('first.txt', 64);
    await t.enterText(_field(), 'original message');
    await t.pump();

    rig.fake.holdReplies = true;
    rig.fake.responder = (action, params) => action == 'send_prompt' ? Reply.failure('error') : null;
    await t.tap(_action());
    await t.pump();
    expect(t.widget<TextField>(_field()).controller!.text, '');
    expect(state.attachments, isEmpty);

    // User starts typing a new message and attaches another file while the first send is in flight.
    await t.enterText(_field(), 'typed meanwhile');
    state.addAttachmentForTest('second.txt', 32);
    await t.pump();

    await t.runAsync(() async {
      rig.fake.releaseHeld();
      await Future<void>.delayed(const Duration(milliseconds: 20));
    });
    await settle(t);

    const expected = 'original message\ntyped meanwhile';
    expect(rig.core.store.draftFor(sid), expected);
    final ctrl = t.widget<TextField>(_field()).controller!;
    expect(ctrl.text, expected);
    expect(ctrl.selection, const TextSelection.collapsed(offset: expected.length));
    expect(state.attachments.map((a) => a.name).toList(), ['first.txt', 'second.txt']);

    // Also verify sendPrompt throwing restores the draft and clears sending state.
    rig.fake.holdReplies = false;
    rig.fake.responder = (action, params) {
      if (action == 'send_prompt') throw StateError('transport exploded');
      return null;
    };
    state.attachments.clear();
    await t.enterText(_field(), 'throws on send');
    await t.pump();
    await t.runAsync(() async {
      await t.tap(_action());
      await Future<void>.delayed(const Duration(milliseconds: 20));
    });
    await settle(t);
    expect(rig.core.store.draftFor(sid), 'throws on send');
    expect(t.widget<TextField>(_field()).controller!.text, 'throws on send');
    await rig.shutdown(t);
  });

  // -- REVIEW FIXES: 2. GHOST BUBBLE ---------------------------------------------------------------------------------

  testWidgets('optimistic bubble settles when desktop changes text and skips entrance animation', (t) async {
    final rig = Rig();
    final snap = cloneMap(fixture('snapshot_idle'));
    final active = snap['active_session'] as Map<String, dynamic>;
    final entries = List<Map<String, dynamic>>.from(active['entries'] as List);
    await pumpApp(t, rig);
    await rig.connect(t, snap);

    await t.enterText(_field(), 'raw prompt');
    await t.pump();
    await t.runAsync(() async {
      await t.tap(_action());
      await Future<void>.delayed(const Duration(milliseconds: 20));
    });
    await settle(t);
    expect(find.text('raw prompt'), findsOneWidget);

    // Desktop echoes the prompt with a new id and modified text (e.g. attachment annotation / rewrite).
    entries.add({'kind': 'prompt', 'id': 'p-rewritten', 'text': '[file] raw prompt (normalized)', 'time': '14:05', 'badge': ''});
    active['entries'] = List<Map<String, dynamic>>.from(entries);
    await rig.emit(t, cloneMap(snap));
    await t.pump();

    // Optimistic bubble is gone, real prompt is present, and its MuEnter skipped entrance animation.
    expect(find.text('raw prompt'), findsNothing);
    final realText = find.text('[file] raw prompt (normalized)');
    expect(realText, findsOneWidget);
    final enter = t.widget<MuEnter>(find.ancestor(of: realText, matching: find.byType(MuEnter)).first);
    expect(enter.animate, isFalse);
    await rig.shutdown(t);
  });

  testWidgets('optimistic bubble is removed immediately when reply says queued: true', (t) async {
    final rig = Rig();
    await pumpApp(t, rig);
    await rig.connect(t, fixture('snapshot_idle'));

    rig.fake.holdReplies = true;
    rig.fake.responder = (action, params) =>
        action == 'send_prompt' ? const Reply(ok: true, data: {'ok': true, 'queued': true}) : null;

    await t.enterText(_field(), 'became queued');
    await t.pump();
    await t.tap(_action());
    await t.pump();
    expect(find.text('became queued'), findsOneWidget);

    await t.runAsync(() async {
      rig.fake.releaseHeld();
      await Future<void>.delayed(const Duration(milliseconds: 20));
    });
    await settle(t);
    expect(find.text('became queued'), findsNothing);
    await rig.shutdown(t);
  });

  testWidgets('optimistic bubble handles repeated equal texts on old desktops with empty prompt ids', (t) async {
    final rig = Rig();
    final snap = cloneMap(fixture('snapshot_idle'));
    final active = snap['active_session'] as Map<String, dynamic>;
    final entries = <Map<String, dynamic>>[
      {'kind': 'prompt', 'id': '', 'text': 'hello', 'time': '14:00', 'badge': ''},
    ];
    active['entries'] = List<Map<String, dynamic>>.from(entries);
    await pumpApp(t, rig);
    await rig.connect(t, snap);

    // Send "hello" again when one empty-id "hello" already exists.
    await t.enterText(_field(), 'hello');
    await t.pump();
    await t.runAsync(() async {
      await t.tap(_action());
      await Future<void>.delayed(const Duration(milliseconds: 20));
    });
    await settle(t);
    expect(find.text('hello'), findsNWidgets(2));

    // Real empty-id "hello" arrives -> settles optimistic bubble, still 2 total.
    entries.add({'kind': 'prompt', 'id': '', 'text': 'hello', 'time': '14:01', 'badge': ''});
    active['entries'] = List<Map<String, dynamic>>.from(entries);
    await rig.emit(t, cloneMap(snap));
    await settle(t);
    expect(find.text('hello'), findsNWidgets(2));
    await rig.shutdown(t);
  });

  testWidgets('optimistic bubble falls back after 10 s with zero frames while waiting, and cancels timer on dispose', (t) async {
    final rig = Rig();
    await pumpApp(t, rig);
    await rig.connect(t, fixture('snapshot_idle'));

    // Reply is ok, but desktop never echoes a matching prompt.
    // Run inside the test's FakeAsync zone so the 10 s fallback Timer is driven by t.pump() and checked on dispose.
    await t.enterText(_field(), 'orphan prompt');
    await t.pump();
    await t.tap(_action());
    await t.pump();
    // Unfocus the TextField so its cursor blink timer does not schedule frames unrelated to the fallback timer.
    FocusManager.instance.primaryFocus?.unfocus();
    await t.pumpAndSettle();

    expect(find.text('orphan prompt'), findsOneWidget);
    expect(t.binding.hasScheduledFrame, isFalse, reason: 'waiting for 10 s fallback must schedule zero frames');
    expect(t.binding.transientCallbackCount, 0);

    // Still present before 10 s elapses (pumpAndSettle consumed < 1 s).
    await t.pump(const Duration(seconds: 8));
    expect(find.text('orphan prompt'), findsOneWidget);

    // Gone after 10 s total.
    await t.pump(const Duration(seconds: 3));
    await t.pump();
    expect(find.text('orphan prompt'), findsNothing);

    // Also verify disposing while a 10 s fallback timer is pending leaves no active timer.
    await t.enterText(_field(), 'disposed while waiting');
    await t.pump();
    await t.tap(_action());
    await t.pump();
    await settle(t);
    expect(find.text('disposed while waiting'), findsOneWidget);
    await rig.shutdown(t);
  });

  // -- REVIEW FIXES: 3. HOME LIST _HomeRowMove -----------------------------------------------------------------------

  testWidgets('HomeRowMove preserves child State across rebuild during entrance and during move', (t) async {
    final positions = <String, double>{};
    final scroll = ScrollController();
    addTearDown(scroll.dispose);

    var fresh = true;
    var topPad = 0.0;
    late StateSetter rebuild;

    await t.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: StatefulBuilder(
            builder: (context, setState) {
              rebuild = setState;
              return SingleChildScrollView(
                controller: scroll,
                child: Column(
                  children: [
                    SizedBox(height: topPad),
                    HomeRowMove(
                      key: const ValueKey('row-a'),
                      id: 'row-a',
                      positions: positions,
                      scroll: scroll,
                      fresh: fresh,
                      child: const _StatefulProbe(key: ValueKey('probe')),
                    ),
                  ],
                ),
              );
            },
          ),
        ),
      ),
    );
    await t.pump();

    final probeState = t.state<_StatefulProbeState>(find.byKey(const ValueKey('probe')));
    expect(probeState.inits, 1);

    // 1. Rebuild mid-entrance with fresh flipping true -> false: State must survive.
    await t.pump(const Duration(milliseconds: 50));
    rebuild(() => fresh = false);
    await t.pump(const Duration(milliseconds: 50));
    expect(t.state<_StatefulProbeState>(find.byKey(const ValueKey('probe'))), same(probeState));
    await settle(t);
    expect(t.state<_StatefulProbeState>(find.byKey(const ValueKey('probe'))), same(probeState));

    // 2. Shift row down by 80 px so _HomeRowMove animates from 80 -> 0: State must survive start, mid-move, and end.
    rebuild(() => topPad = 80);
    await t.pump(); // triggers post-frame position check & starts spring
    await t.pump(const Duration(milliseconds: 40)); // mid-move
    expect(t.state<_StatefulProbeState>(find.byKey(const ValueKey('probe'))), same(probeState));
    await settle(t); // move finished, offset back to 0
    expect(t.state<_StatefulProbeState>(find.byKey(const ValueKey('probe'))), same(probeState));
    expect(probeState.inits, 1);
  });

  // -- REVIEW FIXES: 4. END OF ANSWER --------------------------------------------------------------------------------

  testWidgets('streaming reveal finishes smoothly after streaming turns false and holds model mark until done', (t) async {
    final rig = Rig();
    await pumpApp(t, rig);
    final snap = cloneMap(fixture('snapshot_running'));
    await rig.connect(t, snap);
    await settle(t);

    final next = cloneMap(snap)..['running'] = false;
    final entries = (next['active_session'] as Map<String, dynamic>)['entries'] as List;
    final turn = entries[1] as Map<String, dynamic>;
    final base = turn['body'] as String;
    turn['body'] = '$base And here is the final tail that flows in smoothly after streaming stops.';
    turn['streaming'] = false;

    await rig.emit(t, next);
    // On the first frame after streaming turns false, the tail must NOT have popped in all at once.
    expect(find.textContaining('after streaming stops.', findRichText: true), findsNothing);
    // The model mark stays active while the tail is still revealing.
    final caretFinder = find.byType(StreamCaret);
    expect(caretFinder, findsOneWidget);
    expect(t.widget<StreamCaret>(caretFinder).active, isTrue);

    // Advance frame by frame until the reveal drains (~500-700 ms) and the caret settles (~240 ms).
    for (var i = 0; i < 80; i++) {
      await t.pump(const Duration(milliseconds: 16));
    }
    await t.pump();
    expect(find.textContaining('after streaming stops.', findRichText: true), findsOneWidget);
    expect(find.byType(StreamCaret), findsNothing);
    expect(t.binding.hasScheduledFrame, isFalse);
    expect(t.binding.transientCallbackCount, 0);
    await rig.shutdown(t);
  });
}

class _StatefulProbe extends StatefulWidget {
  const _StatefulProbe({super.key});

  @override
  State<_StatefulProbe> createState() => _StatefulProbeState();
}

class _StatefulProbeState extends State<_StatefulProbe> {
  int inits = 0;

  @override
  void initState() {
    super.initState();
    inits++;
  }

  @override
  Widget build(BuildContext context) => const SizedBox(height: 48, child: Text('probe'));
}
