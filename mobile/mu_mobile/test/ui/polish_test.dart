import 'package:flutter/rendering.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:mu_mobile/protocol/protocol.dart';
import 'package:mu_mobile/state/app_version.dart';
import 'package:mu_mobile/ui/material.dart';
import 'package:mu_mobile/ui/screens/diff_screen.dart';
import 'package:mu_mobile/ui/theme.dart';
import 'package:mu_mobile/ui/widgets/entry_rows.dart';
import 'package:mu_mobile/ui/widgets/pressable.dart';
import 'package:mu_mobile/ui/widgets/session_actions.dart';

import 'support/fake_backend.dart';
import 'support/harness.dart';

void main() {
  testWidgets('settings _Kv: all value right edges equal, long values ellipsize, no overflow at 360dp scale 1.5', (t) async {
    final rig = Rig(backend: TestBackend());
    await pumpApp(t, rig, size: const Size(390, 844));
    await rig.connect(t, fixture('snapshot_running'), open: false);
    await t.tap(find.byIcon(Icons.settings_outlined).first);
    await settle(t);

    final scrollable = find.byType(Scrollable).last;
    await t.scrollUntilVisible(find.text('Version $kAppVersion'), 300, scrollable: scrollable);
    await settle(t);

    final values = ['Studio PC', 'Connected', 'mu Mobile', 'v2', '0 B', 'Version $kAppVersion'];
    final rights = [for (final v in values) t.getRect(find.text(v).first).right];
    for (var i = 1; i < rights.length; i++) {
      expect(
        rights[i],
        moreOrLessEquals(rights[0], epsilon: 0.5),
        reason: '${values[i]} right (${rights[i]}) must match ${values[0]} right (${rights[0]})',
      );
    }
    expectNoException(t);
    await rig.shutdown(t);

    // Narrow phone with text scale 1.5: no overflow.
    final rigLarge = Rig(backend: TestBackend());
    await pumpApp(t, rigLarge, size: const Size(360, 740), textScale: 1.5);
    await rigLarge.connect(t, fixture('snapshot_running'), open: false);
    await t.tap(find.byIcon(Icons.settings_outlined).first);
    await settle(t);
    await t.scrollUntilVisible(find.text('Version $kAppVersion'), 300, scrollable: find.byType(Scrollable).last);
    await settle(t);
    expectNoException(t);
    await rigLarge.shutdown(t);
  });

  testWidgets('home: card and plain rows share icon, title, and time x; child keeps indent and branch line meets parent icon centre', (t) async {
    final snap = cloneMap(fixture('snapshot_idle'));
    const today = '2026-01-01T12:00:00Z';
    Map<String, dynamic> s(String id, String title, [Map<String, dynamic> more = const {}]) => {
          'id': id,
          'title': title,
          'project': 'shop',
          'branch': 'main',
          'running': false,
          'status': 'idle',
          'updated_at': today,
          'pinned': false,
          'archived': false,
          'needs_input': false,
          'chat': false,
          'mode': 'build',
          ...more,
        };
    snap['sessions'] = [
      s('n1', 'Card waiting', {'status': 'needs_approval', 'needs_input': true}),
      s('r1', 'Card running', {'running': true, 'status': 'running'}),
      s('p1', 'Plain parent', {'status': 'done'}),
      s('c1', 'Plain child', {'parent_id': 'p1', 'status': 'done'}),
    ];

    final rig = Rig();
    await pumpApp(t, rig, size: const Size(390, 844));
    await rig.connect(t, snap, open: false);
    await settle(t);

    final cardTitleX = t.getRect(find.text('Card waiting')).left;
    final runningTitleX = t.getRect(find.text('Card running')).left;
    final plainTitleX = t.getRect(find.text('Plain parent')).left;
    final childTitleX = t.getRect(find.text('Plain child')).left;

    expect(cardTitleX, moreOrLessEquals(plainTitleX, epsilon: 0.5), reason: 'Needs you card title x must match plain row');
    expect(runningTitleX, moreOrLessEquals(plainTitleX, epsilon: 0.5), reason: 'Running card title x must match plain row');
    expect(childTitleX, greaterThan(plainTitleX), reason: 'Child session must keep its indent');

    // Time text right edges match across card and plain row.
    final signs = find.byType(SessionSign);
    final cardSign = t.getRect(signs.at(0));
    final runningSign = t.getRect(signs.at(1));
    final plainSign = t.getRect(signs.at(2));
    final childSign = t.getRect(signs.at(3));
    expect(cardSign.left, moreOrLessEquals(plainSign.left, epsilon: 0.5));
    expect(runningSign.left, moreOrLessEquals(plainSign.left, epsilon: 0.5));
    expect(childSign.left, greaterThan(plainSign.left));

    // BranchLine x meets the parent SessionSign's centre.
    final branch = t.widget<BranchLine>(find.byType(BranchLine));
    expect(branch.x, moreOrLessEquals(plainSign.center.dx, epsilon: 0.5));

    // Time labels on Card waiting and Plain parent share the same right edge.
    final agoTexts = find.textContaining('ago').evaluate().toList();
    expect(agoTexts.length, greaterThanOrEqualTo(2));
    final firstRight = (agoTexts[0].renderObject! as RenderBox).localToGlobal(Offset((agoTexts[0].renderObject! as RenderBox).size.width, 0)).dx;
    for (final e in agoTexts.skip(1)) {
      final box = e.renderObject! as RenderBox;
      final right = box.localToGlobal(Offset(box.size.width, 0)).dx;
      expect(right, moreOrLessEquals(firstRight, epsilon: 0.5));
    }

    expectNoException(t);
    await rig.shutdown(t);
  });

  testWidgets('diff screen: wrapped continuation lines hang-indent at the code column, clear of the +/- gutter', (t) async {
    final rig = Rig();
    rig.fake.responder = (a, p) => switch (a) {
          'diff_file' => const Reply(ok: true, data: {
              'ok': true,
              'path': 'src/ui/settings.rs',
              'truncated': false,
              'lines': [
                {'k': 'h', 't': '@@ -12,4 +12,4 @@ impl Settings {'},
                {'k': 'r', 't': '-        View::page(self.header(), self.list(), self.footer(), self.theme.background())'},
                {'k': 'a', 't': '+        View::page(header, self.list(), self.footer(), self.theme.background())'},
                {'k': 'a', 't': '+unindented_very_long_identifier_name_that_must_wrap_onto_a_second_line_clearly()'},
              ],
            }),
          _ => null,
        };

    await pumpApp(t, rig, size: const Size(360, 740));
    await rig.connect(t, fixture('snapshot_running'));
    final nav = Navigator.of(t.element(find.byType(TabBar)));
    nav.push(MaterialPageRoute<void>(
      builder: (_) => const DiffScreen(sessionId: 's1', file: DiffFile(path: 'src/ui/settings.rs', added: 2, removed: 1)),
    ));
    await settle(t);

    // Indented removed line: code body wraps and continuation starts at the same x as line 1, clear of the '-' gutter.
    final codeFinder = find.text('View::page(self.header(), self.list(), self.footer(), self.theme.background())');
    expect(codeFinder, findsOneWidget);
    final signRect = t.getRect(find.text('\u2212'));
    final codeRect = t.getRect(codeFinder);
    expect(codeRect.left, greaterThan(signRect.right), reason: 'code column must start right of the sign gutter');

    final ro = t.renderObject<RenderParagraph>(find.descendant(of: codeFinder, matching: find.byType(RichText)));
    final boxes = ro.getBoxesForSelection(TextSelection(baseOffset: 0, extentOffset: ro.text.toPlainText().length));
    final ys = boxes.map((b) => b.top.round()).toSet();
    expect(ys.length, greaterThanOrEqualTo(2), reason: 'long diff line should wrap onto at least 2 lines');
    for (final b in boxes) {
      expect(codeRect.left + b.left, greaterThan(signRect.right), reason: 'every wrapped line must stay clear of the gutter');
      expect(b.left, moreOrLessEquals(0, epsilon: 0.5), reason: 'wrapped continuation lines align with code column');
    }

    // Unindented added line also stays clear of the '+' gutter on wrapped lines.
    final unindentedFinder = find.text('unindented_very_long_identifier_name_that_must_wrap_onto_a_second_line_clearly()');
    expect(unindentedFinder, findsOneWidget);
    final unindentedRect = t.getRect(unindentedFinder);
    final plusRect = t.getRect(find.text('+').last);
    expect(unindentedRect.left, greaterThanOrEqualTo(plusRect.right));
    expect(codeRect.left, greaterThan(unindentedRect.left), reason: 'indented code hangs past column 0');

    expectNoException(t);
    await rig.shutdown(t);
  });

  testWidgets('entry rows: Thinking, tool summary, and Show N more keep >= 40 dp tap height while tool lines stay at 36', (t) async {
    Future<void> pumpEntry(TurnEntry entry) async {
      await t.pumpWidget(MaterialApp(
        theme: buildMuTheme(),
        home: Scaffold(body: SingleChildScrollView(child: EntryRow(entry, key: ValueKey(entry.id)))),
      ));
      await settle(t);
    }

    // 1. Finished turn with expandable thoughts + tool summary (>= 3 tools).
    await pumpEntry(const TurnEntry(
      id: 't-finished',
      role: 'Lead',
      model: 'Claude Opus 5.6',
      provider: 'claude',
      thoughtText: 'Checking the layout math.',
      thinkingMs: 3000,
      body: 'Done.',
      tools: [
        ToolCall(id: 'tc1', verb: 'Read', target: 'a.dart', details: true),
        ToolCall(id: 'tc2', verb: 'Read', target: 'b.dart', details: true),
        ToolCall(id: 'tc3', verb: 'Edit', target: 'c.dart', details: true),
      ],
    ));

    final thoughtTarget = find.ancestor(of: find.text('Thought for 3.0s'), matching: find.byType(Pressable));
    expect(thoughtTarget, findsOneWidget);
    expect(t.getSize(thoughtTarget).height, greaterThanOrEqualTo(40));

    final summaryTarget = find.ancestor(of: find.text('Read 2 files, edited 1'), matching: find.byType(Pressable));
    expect(summaryTarget, findsOneWidget);
    expect(t.getSize(summaryTarget).height, greaterThanOrEqualTo(40));

    // Expanding the tool summary reveals tool lines with >= 36 dp tap height (minSize 36).
    await t.tap(summaryTarget);
    await settle(t);
    final toolTarget = find.ancestor(of: find.text('a.dart'), matching: find.byType(Pressable));
    expect(toolTarget, findsOneWidget);
    expect(t.widget<Pressable>(toolTarget).minSize.height, 36);
    expect(t.getSize(toolTarget).height, greaterThanOrEqualTo(36));

    // 2. Streaming turn with > 3 tools shows "Show N more" with >= 40 dp tap height and "Thinking…" >= 40 dp.
    await pumpEntry(const TurnEntry(
      id: 't-running',
      role: 'Lead',
      model: 'Claude Opus 5.6',
      provider: 'claude',
      thinking: true,
      thoughtText: 'Still thinking.',
      streaming: true,
      tools: [
        ToolCall(id: 'r1', verb: 'Read', target: '1.dart'),
        ToolCall(id: 'r2', verb: 'Read', target: '2.dart'),
        ToolCall(id: 'r3', verb: 'Read', target: '3.dart'),
        ToolCall(id: 'r4', verb: 'Read', target: '4.dart'),
        ToolCall(id: 'r5', verb: 'Read', target: '5.dart'),
      ],
    ));

    final thinkingTarget = find.ancestor(of: find.text('Thinking…'), matching: find.byType(Pressable));
    expect(thinkingTarget, findsOneWidget);
    expect(t.getSize(thinkingTarget).height, greaterThanOrEqualTo(40));

    final showMoreTarget = find.ancestor(of: find.text('Show 2 more'), matching: find.byType(Pressable));
    expect(showMoreTarget, findsOneWidget);
    expect(t.getSize(showMoreTarget).height, greaterThanOrEqualTo(40));

    expectNoException(t);
  });
}
