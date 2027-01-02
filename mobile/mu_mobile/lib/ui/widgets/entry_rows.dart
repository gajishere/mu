import '../../protocol/protocol.dart';
import '../errors.dart';
import '../format.dart';
import '../markdown/markdown_view.dart';
import '../material.dart';
import '../motion.dart';
import '../theme.dart';
import 'chat_extras.dart';
import '../screens/changes_screen.dart' show DiffCounts;
import 'live_clock.dart';
import 'pressable.dart';
import 'provider_mark.dart';

/// One transcript row. The transcript reuses the very same widget instance while the entry is unchanged
/// (structural equality), so when the list is rebuilt for a streaming token only changed rows rebuild.
class EntryRow extends StatelessWidget {
  const EntryRow(this.entry, {super.key});

  final MuEntry entry;

  /// Test hook: how many times any row body was built.
  @visibleForTesting
  static int debugBuilds = 0;

  @override
  Widget build(BuildContext context) {
    debugBuilds++;
    final e = entry;
    final child = switch (e) {
      PromptEntry() => _PromptBubble(e),
      TurnEntry() => _TurnBubble(e),
      NoteEntry() => _NoteRow(e),
    };
    return Padding(padding: const EdgeInsets.only(bottom: MuSpace.x4), child: child);
  }
}

class _PromptBubble extends StatelessWidget {
  const _PromptBubble(this.e);
  final PromptEntry e;

  @override
  Widget build(BuildContext context) {
    final when = [if (e.badge.isNotEmpty) e.badge, if (e.time.isNotEmpty) e.time].join('  ·  ');
    return GestureDetector(
      onLongPress: () => copyWithToast(context, e.text, what: 'Message copied'),
      // The user's side: to the right, never as wide as an answer.
      child: Padding(
        padding: const EdgeInsets.only(left: MuSpace.x8),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.end,
          children: [
            Container(
              padding: const EdgeInsets.symmetric(horizontal: MuSpace.x4, vertical: 10),
              decoration: BoxDecoration(
                color: MuColors.bg2,
                borderRadius: MuRadius.rLg.copyWith(bottomRight: const Radius.circular(MuSpace.x1)),
              ),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                mainAxisSize: MainAxisSize.min,
                children: [
                  Text(e.text, semanticsLabel: 'You: ${e.text}', style: MuText.body),
                  for (final src in e.media) Padding(padding: const EdgeInsets.only(top: MuSpace.x2), child: MuPicture(src)),
                ],
              ),
            ),
            if (when.isNotEmpty)
              Padding(
                padding: const EdgeInsets.only(top: MuSpace.x1),
                child: Text(when, style: MuText.tabular, maxLines: 1, overflow: TextOverflow.ellipsis),
              ),
          ],
        ),
      ),
    );
  }
}

class _NoteRow extends StatelessWidget {
  const _NoteRow(this.e);
  final NoteEntry e;

  @override
  Widget build(BuildContext context) {
    final err = e.isError;
    final ink = err ? MuColors.danger : MuColors.ink2;
    if (e.media.isNotEmpty && !err) {
      return Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          for (final src in e.media) Padding(padding: const EdgeInsets.only(bottom: MuSpace.x2), child: MuPicture(src)),
        ],
      );
    }
    // The desktop writes "Approved: `command`".
    final answered = RegExp(r'^(Approved|Denied): `(.*)`$', dotAll: true).firstMatch(e.text);
    return Semantics(
      liveRegion: err,
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: MuSpace.x3, vertical: MuSpace.x3),
        decoration: BoxDecoration(
          color: err ? MuColors.dangerSoft : MuColors.bg1,
          borderRadius: MuRadius.rMd,
          border: Border.all(color: err ? MuColors.dangerLine : MuColors.line),
        ),
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Icon(err ? Icons.error_outline_rounded : Icons.info_outline_rounded, size: MuIcon.md, color: err ? MuColors.danger : MuColors.ink3),
            const SizedBox(width: MuSpace.x2),
            Expanded(
              child: Text.rich(
                TextSpan(children: [
                  TextSpan(text: answered == null ? e.text : '${answered[1]}: '),
                  if (answered != null) TextSpan(text: answered[2], style: MuText.monoSmall.copyWith(color: ink)),
                ]),
                style: MuText.bodySmall.copyWith(color: ink),
              ),
            ),
          ],
        ),
      ),
    );
  }
}

class _TurnBubble extends StatefulWidget {
  const _TurnBubble(this.e);
  final TurnEntry e;

  @override
  State<_TurnBubble> createState() => _TurnBubbleState();
}

class _TurnBubbleState extends State<_TurnBubble> {
  bool _thoughts = false;
  bool _allTools = false;
  static const int _toolsShown = 6;

  @override
  Widget build(BuildContext context) {
    final e = widget.e;
    final hasThoughts = e.thinking || e.thoughtText.isNotEmpty || e.thinkingMs > 0;
    final tools = e.tools;
    final foot = <String>[
      // A reply cut off by a desktop restart keeps the label `live`.
      if (e.duration.isNotEmpty && !(e.duration == 'live' && e.streaming)) e.duration == 'live' ? 'stopped' : e.duration,
      if (e.tokens.isNotEmpty) (e.tokens.contains('tok') ? e.tokens : '${e.tokens} tok'),
      if (e.tokensPerSec != null) '${e.tokensPerSec!.toStringAsFixed(0)} tok/s',
    ];
    return GestureDetector(
      onLongPress: e.body.isEmpty ? null : () => copyWithToast(context, e.body, what: 'Reply copied'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Row(
            children: [
              ProviderMark(provider: e.provider, model: e.model, size: MuIcon.sm),
              const SizedBox(width: MuSpace.x2),
              if (e.role.isNotEmpty) ...[Flexible(child: Text(e.role, style: MuText.label.copyWith(fontWeight: FontWeight.w600), maxLines: 1, overflow: TextOverflow.ellipsis)), const SizedBox(width: MuSpace.x2)],
              Flexible(
                flex: 2,
                child: Text([if (e.model.isNotEmpty) e.model, if (e.effort.isNotEmpty) e.effort].join('  ·  '), style: MuText.caption, maxLines: 1, overflow: TextOverflow.ellipsis),
              ),
            ],
          ),
          if (hasThoughts) ...[
            const SizedBox(height: MuSpace.x1),
            _thoughtsBlock(e),
          ],
          if (tools.isNotEmpty) ...[
            const SizedBox(height: MuSpace.x2),
            for (final t in tools.take(_toolsShown)) _ToolLine(t),
            MuExpand(
              open: _allTools && tools.length > _toolsShown,
              builder: (_) => Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [for (final t in tools.skip(_toolsShown)) _ToolLine(t)],
              ),
            ),
            if (tools.length > _toolsShown)
              Align(
                alignment: Alignment.centerLeft,
                child: Pressable(
                  radius: MuRadius.sm,
                  onTap: () => setState(() => _allTools = !_allTools),
                  semanticLabel: _allTools ? 'Show fewer tools' : 'Show ${tools.length - _toolsShown} more tools',
                  child: Padding(
                    padding: const EdgeInsets.symmetric(horizontal: MuSpace.x2),
                    child: Text(
                      _allTools ? 'Show fewer' : 'Show ${tools.length - _toolsShown} more of ${tools.length} tools',
                      style: MuText.label.copyWith(color: MuColors.ink2),
                    ),
                  ),
                ),
              ),
          ],
          if (e.body.isNotEmpty) ...[
            const SizedBox(height: MuSpace.x2),
            MarkdownView(data: e.body, caret: e.streaming),
          ] else if (e.streaming)
            const Padding(padding: EdgeInsets.only(top: MuSpace.x2), child: StreamCaret()),
          if (e.bodyTruncated)
            Padding(
              padding: const EdgeInsets.only(top: MuSpace.x2),
              child: Text(
                'Only the end of a long reply${e.bodyLen > 0 ? ' (${fmtTokens(e.bodyLen)} characters)' : ''}. The rest is on the desktop.',
                style: MuText.caption.copyWith(color: MuColors.warn),
              ),
            ),
          // What it cost, last and quiet: it changes all the time while the reply is written.
          if (foot.isNotEmpty)
            Padding(
              padding: const EdgeInsets.only(top: MuSpace.x2),
              child: Text(foot.join('  ·  '), style: MuText.tabular, maxLines: 1, overflow: TextOverflow.ellipsis),
            ),
        ],
      ),
    );
  }

  Widget _thoughtsBlock(TurnEntry e) {
    final label = e.thinking
        ? 'Thinking…'
        : (e.thinkingMs > 0 ? 'Thought for ${fmtSplit(e.thinkingMs)}' : 'Thoughts');
    final canOpen = e.thoughtText.isNotEmpty;
    final head = Padding(
      padding: const EdgeInsets.only(right: MuSpace.x2),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          Text(label, style: MuText.bodySmall.copyWith(color: MuColors.ink3)),
          if (canOpen)
            AnimatedRotation(
              turns: _thoughts ? 0.25 : 0,
              duration: MuMotion.d(context, MuMotion.base),
              curve: MuMotion.out,
              child: Icon(Icons.chevron_right_rounded, size: MuIcon.md, color: MuColors.ink3),
            ),
        ],
      ),
    );
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Align(
          alignment: Alignment.centerLeft,
          child: canOpen
              ? Pressable(
                  radius: MuRadius.sm,
                  minSize: const Size(48, 40),
                  onTap: () => setState(() => _thoughts = !_thoughts),
                  semanticLabel: '$label. ${_thoughts ? 'Collapse' : 'Expand'}',
                  child: head,
                )
              : ConstrainedBox(
                  constraints: const BoxConstraints(minHeight: 40),
                  child: Align(alignment: Alignment.centerLeft, heightFactor: 1, child: head),
                ),
        ),
        MuExpand(
          open: _thoughts && canOpen,
          builder: (_) => Container(
            width: double.infinity,
            margin: const EdgeInsets.only(left: MuSpace.x2),
            padding: const EdgeInsets.only(left: MuSpace.x3),
            decoration: BoxDecoration(border: Border(left: BorderSide(color: MuColors.lineStrong, width: 2))),
            child: Text(e.thoughtText, style: MuText.bodySmall.copyWith(color: MuColors.ink3)),
          ),
        ),
      ],
    );
  }
}

class _ToolLine extends StatelessWidget {
  const _ToolLine(this.t);
  final ToolCall t;

  @override
  Widget build(BuildContext context) {
    final row = Padding(
      padding: EdgeInsets.symmetric(vertical: t.details ? 6 : 2),
      child: Row(
        children: [
          // A column of its own, so the targets below each other line up.
          ConstrainedBox(
            constraints: BoxConstraints(minWidth: MediaQuery.textScalerOf(context).scale(40)),
            child: Text(t.verb, style: MuText.label.copyWith(color: MuColors.ink2)),
          ),
          const SizedBox(width: MuSpace.x2),
          Expanded(child: Text(t.target, style: MuText.monoSmall, maxLines: 2, overflow: TextOverflow.ellipsis)),
          if (t.added > 0 || t.removed > 0) ...[
            const SizedBox(width: MuSpace.x2),
            DiffCounts(DiffFile(added: t.added, removed: t.removed)),
          ],
          if (t.details) Icon(Icons.chevron_right_rounded, size: MuIcon.sm, color: MuColors.ink3),
        ],
      ),
    );
    if (!t.details || t.id.isEmpty) return row;
    return Pressable(
      radius: MuRadius.sm,
      minSize: const Size(48, 36),
      semanticLabel: '${t.verb} ${t.target}. Show details',
      onTap: () => showToolDetails(context, t),
      child: row,
    );
  }
}
