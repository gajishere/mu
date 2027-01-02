import 'package:flutter/scheduler.dart';

import '../../protocol/protocol.dart';
import '../errors.dart';
import '../format.dart';
import '../markdown/markdown_view.dart';
import '../material.dart';
import '../motion.dart';
import '../screens/changes_screen.dart' show DiffCounts;
import '../theme.dart';
import 'chat_extras.dart';
import 'live_clock.dart';
import 'pressable.dart';
import 'provider_mark.dart';
import 'tab_gate.dart';
import 'text_reveal.dart';

/// Provider used for a turn's mark: mu Agent's own turns (`mu-agent-…`) show mu's mark rather than the backing model's.
String turnMarkProvider(TurnEntry e) => e.id.startsWith('mu-agent-') ? 'mu' : e.provider;

/// Whether a tool call is marked as failed and should remain visible when older/finished tools collapse.
bool isFailedTool(ToolCall t) {
  final v = t.verb.toLowerCase();
  return v.contains('fail') || v.contains('error');
}

/// One-line summary of a turn's tool calls, e.g. `Read 4 files, edited 2, ran 3 commands`.
String summarizeTools(List<ToolCall> tools) {
  if (tools.isEmpty) return '';
  var read = 0, edit = 0, run = 0, search = 0, web = 0, other = 0;
  for (final t in tools) {
    final v = t.verb.trim().toLowerCase();
    switch (v) {
      case 'read' || 'view' || 'cat' || 'open':
        read++;
      case 'edit' || 'write' || 'patch' || 'apply_patch' || 'create' || 'delete' || 'rm' || 'mv':
        edit++;
      case 'bash' || 'shell' || 'run' || 'exec' || 'command' || 'cmd':
        run++;
      case 'grep' || 'glob' || 'search' || 'find' || 'ls' || 'list':
        search++;
      case 'web' || 'fetch' || 'web_search' || 'browse':
        web++;
      default:
        other++;
    }
  }
  final parts = <String>[
    if (read > 0) (read == 1 ? 'read 1 file' : 'read $read files'),
    if (edit > 0) (read > 0 ? 'edited $edit' : (edit == 1 ? 'edited 1 file' : 'edited $edit files')),
    if (run > 0) (run == 1 ? 'ran 1 command' : 'ran $run commands'),
    if (search > 0) (search == 1 ? '1 search' : '$search searches'),
    if (web > 0) (web == 1 ? '1 web check' : '$web web checks'),
    if (other > 0) (other == 1 ? (read + edit + run + search + web > 0 ? '1 other tool' : '1 tool') : (read + edit + run + search + web > 0 ? '$other other tools' : '$other tools')),
  ];
  if (parts.isEmpty) return '';
  final joined = parts.join(', ');
  return joined[0].toUpperCase() + joined.substring(1);
}

/// One transcript row. The transcript reuses the very same widget instance while the entry is unchanged
/// (structural equality), so when the list is rebuilt for a streaming token only changed rows rebuild.
class EntryRow extends StatelessWidget {
  const EntryRow(this.entry, {super.key, this.optimistic = false});

  final MuEntry entry;

  /// True for an optimistic prompt bubble shown immediately on Send before the desktop confirms it.
  final bool optimistic;

  /// Test hook: how many times any row body was built.
  @visibleForTesting
  static int debugBuilds = 0;

  @override
  Widget build(BuildContext context) {
    debugBuilds++;
    final e = entry;
    final Widget child = switch (e) {
      PromptEntry() => _PromptBubble(e, optimistic: optimistic),
      TurnEntry() => _TurnBubble(e),
      NoteEntry() => _NoteRow(e),
    };
    return Padding(padding: const EdgeInsets.only(bottom: MuSpace.x6), child: child);
  }
}

class _PromptBubble extends StatelessWidget {
  const _PromptBubble(this.e, {this.optimistic = false});
  final PromptEntry e;
  final bool optimistic;

  @override
  Widget build(BuildContext context) {
    final when = [if (e.badge.isNotEmpty) e.badge, if (e.time.isNotEmpty) e.time].join('  ·  ');
    final bubble = GestureDetector(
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
    if (!optimistic) return bubble;
    return Opacity(opacity: 0.65, child: bubble);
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

class _TurnBubbleState extends State<_TurnBubble> with SingleTickerProviderStateMixin {
  static const int _runningToolsShown = 3;

  bool _thoughts = false;
  bool _allTools = false;
  late int _seenTools = widget.e.tools.length;
  late final StreamRevealer _reveal = StreamRevealer(widget.e.body);
  Ticker? _ticker;
  Duration? _lastTick;

  bool _canAnimate(BuildContext context) =>
      MediaQuery.maybeDisableAnimationsOf(context) != true &&
      TickerMode.valuesOf(context).enabled &&
      TabActive.of(context);

  void _startTicker() {
    _ticker ??= createTicker(_onTick);
    if (!_ticker!.isActive) {
      _lastTick = null;
      _ticker!.start();
    }
  }

  void _stopTicker() {
    if (_ticker != null && _ticker!.isActive) _ticker!.stop();
    _lastTick = null;
  }

  void _onTick(Duration elapsed) {
    final dt = _lastTick == null ? const Duration(milliseconds: 16) : elapsed - _lastTick!;
    _lastTick = elapsed;
    if (_reveal.tick(dt) && mounted) setState(() {});
    if (!_reveal.hasBacklog) _stopTicker();
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (!_canAnimate(context) && _reveal.hasBacklog) {
      _reveal.flush();
      _stopTicker();
    }
  }

  @override
  void didUpdateWidget(_TurnBubble old) {
    super.didUpdateWidget(old);
    final canAnimate = _canAnimate(context);
    final allowReveal = canAnimate && (widget.e.streaming || old.e.streaming || _reveal.hasBacklog);
    _reveal.update(widget.e.body, animate: allowReveal);
    if (_reveal.hasBacklog && allowReveal) {
      _startTicker();
    } else {
      if (_reveal.hasBacklog) _reveal.flush();
      _stopTicker();
    }
    if (widget.e.tools.length > _seenTools) {
      final prev = _seenTools;
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted && _seenTools == prev) _seenTools = widget.e.tools.length;
      });
    } else if (widget.e.tools.length < _seenTools) {
      _seenTools = widget.e.tools.length;
    }
  }

  @override
  void dispose() {
    _ticker?.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final e = widget.e;
    final markProvider = turnMarkProvider(e);
    final hasThoughts = e.thinking || e.thoughtText.isNotEmpty || e.thinkingMs > 0;
    final tools = e.tools;
    final foot = <String>[
      // A reply cut off by a desktop restart keeps the label `live`.
      if (e.duration.isNotEmpty && !(e.duration == 'live' && e.streaming)) e.duration == 'live' ? 'stopped' : e.duration,
      if (e.tokens.isNotEmpty) (e.tokens.contains('tok') ? e.tokens : '${e.tokens} tok'),
      if (e.tokensPerSec != null) '${e.tokensPerSec!.toStringAsFixed(0)} tok/s',
    ];
    final shownBody = _reveal.visibleText;
    final revealing = e.streaming || _reveal.hasBacklog;
    final thoughtsPressable = hasThoughts && e.thoughtText.isNotEmpty;
    final thoughtsBottomPad = thoughtsPressable && !_thoughts;
    final toolsTopPad = tools.isNotEmpty &&
        ((!e.streaming && tools.length >= 3) ||
            (e.streaming &&
                tools.length > _runningToolsShown &&
                tools.sublist(0, tools.length - _runningToolsShown).any((t) => !isFailedTool(t))));
    final toolsBottomPad =
        tools.isNotEmpty && !e.streaming && tools.length >= 3 && !_allTools && !tools.any(isFailedTool);
    final blocks = <(Widget, bool, bool)>[
      (
        Row(
          children: [
            ProviderMark(provider: markProvider, model: e.model, size: MuIcon.sm),
            const SizedBox(width: MuSpace.x2),
            if (e.role.isNotEmpty) ...[
              Flexible(
                child: Text(
                  e.role,
                  style: MuText.label.copyWith(fontWeight: FontWeight.w600),
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                ),
              ),
              const SizedBox(width: MuSpace.x2),
            ],
            Flexible(
              flex: 2,
              child: Text(
                [if (e.model.isNotEmpty) e.model, if (e.effort.isNotEmpty) e.effort].join('  ·  '),
                style: MuText.caption,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
              ),
            ),
          ],
        ),
        false,
        false,
      ),
      if (hasThoughts) (_thoughtsBlock(e), thoughtsPressable, thoughtsBottomPad),
      if (tools.isNotEmpty) (_toolsBlock(e), toolsTopPad, toolsBottomPad),
      if (shownBody.isNotEmpty)
        (
          MarkdownView(
            data: shownBody,
            caret: revealing,
            provider: markProvider,
            model: e.model,
            fadeTail: _reveal.fadeTail,
          ),
          false,
          false,
        )
      else if (revealing)
        (StreamCaret(provider: markProvider, model: e.model, active: true), false, false),
      if (e.bodyTruncated)
        (
          Text(
            'Only the end of a long reply${e.bodyLen > 0 ? ' (${fmtTokens(e.bodyLen)} characters)' : ''}. The rest is on the desktop.',
            style: MuText.caption.copyWith(color: MuColors.warn),
          ),
          false,
          false,
        ),
      // What it cost, last and quiet: it changes all the time while the reply is written.
      if (foot.isNotEmpty)
        (Text(foot.join('  ·  '), style: MuText.tabular, maxLines: 1, overflow: TextOverflow.ellipsis), false, false),
    ];
    return GestureDetector(
      // Long-press copy always uses the full reply text.
      onLongPress: e.body.isEmpty ? null : () => copyWithToast(context, e.body, what: 'Reply copied'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          for (var i = 0; i < blocks.length; i++) ...[
            if (i > 0 && !blocks[i - 1].$3 && !blocks[i].$2) const SizedBox(height: MuSpace.x2),
            blocks[i].$1,
          ],
        ],
      ),
    );
  }

  Widget _toolsBlock(TurnEntry e) {
    final tools = e.tools;
    // Finished turn with 3 or more tools: one summary line with a chevron; tap opens the list.
    if (!e.streaming && tools.length >= 3) {
      final summary = summarizeTools(tools);
      final failed = [for (final t in tools) if (isFailedTool(t)) t];
      return Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Align(
            alignment: Alignment.centerLeft,
            child: Pressable(
              radius: MuRadius.sm,
              minSize: const Size(48, 40),
              onTap: () => setState(() => _allTools = !_allTools),
              semanticLabel: '$summary. ${_allTools ? 'Collapse' : 'Expand'}',
              child: Padding(
                padding: const EdgeInsets.only(right: MuSpace.x2),
                child: Row(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Flexible(
                      child: Text(summary, style: MuText.bodySmall.copyWith(color: MuColors.ink3), maxLines: 1, overflow: TextOverflow.ellipsis),
                    ),
                    AnimatedRotation(
                      turns: _allTools ? 0.25 : 0,
                      duration: MuMotion.d(context, MuMotion.base),
                      curve: kSettle,
                      child: Icon(Icons.chevron_right_rounded, size: MuIcon.md, color: MuColors.ink3),
                    ),
                  ],
                ),
              ),
            ),
          ),
          if (!_allTools && failed.isNotEmpty) ...[
            for (final t in failed) _ToolLine(t),
          ],
          MuExpand(
            open: _allTools,
            builder: (_) => Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [for (final t in tools) _ToolLine(t)],
            ),
          ),
        ],
      );
    }

    // Running turn: show only the newest 3 (plus any older failed tools); older ones under "Show N more".
    if (e.streaming && tools.length > _runningToolsShown) {
      final split = tools.length - _runningToolsShown;
      final older = tools.sublist(0, split);
      final olderHidden = [for (final t in older) if (!isFailedTool(t)) t];
      final olderFailed = [for (final t in older) if (isFailedTool(t)) t];
      final newest = tools.sublist(split);
      return Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (olderHidden.isNotEmpty) ...[
            Align(
              alignment: Alignment.centerLeft,
              child: Pressable(
                radius: MuRadius.sm,
                minSize: const Size(48, 40),
                onTap: () => setState(() => _allTools = !_allTools),
                semanticLabel: _allTools ? 'Show fewer tools' : 'Show ${olderHidden.length} more tools',
                child: Padding(
                  padding: const EdgeInsets.only(right: MuSpace.x2),
                  child: Text(
                    _allTools ? 'Show fewer' : 'Show ${olderHidden.length} more',
                    style: MuText.label.copyWith(color: MuColors.ink2),
                  ),
                ),
              ),
            ),
            MuExpand(
              open: _allTools,
              builder: (_) => Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [for (final t in olderHidden) _ToolLine(t)],
              ),
            ),
          ],
          for (final t in olderFailed) _ToolLine(t),
          for (final (i, t) in newest.indexed)
            MuEnter(
              key: ValueKey('tool-${split + i}-${t.id.isNotEmpty ? t.id : t.target}'),
              animate: split + i >= _seenTools,
              child: _ToolLine(t),
            ),
        ],
      );
    }

    // Running turn with <= 3 tools, or finished turn with < 3 tools.
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        for (final (i, t) in tools.indexed)
          e.streaming
              ? MuEnter(
                  key: ValueKey('tool-$i-${t.id.isNotEmpty ? t.id : t.target}'),
                  animate: i >= _seenTools,
                  child: _ToolLine(t),
                )
              : _ToolLine(t),
      ],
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
          e.thinking
              ? ThinkingShimmer(label, style: MuText.bodySmall.copyWith(color: MuColors.ink3))
              : Text(label, style: MuText.bodySmall.copyWith(color: MuColors.ink3)),
          if (canOpen)
            AnimatedRotation(
              turns: _thoughts ? 0.25 : 0,
              duration: MuMotion.d(context, MuMotion.base),
              curve: kSettle,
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
              : head,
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
    final failed = isFailedTool(t);
    final row = Padding(
      padding: EdgeInsets.symmetric(vertical: t.details ? 6 : 2),
      child: Row(
        children: [
          // A column of its own, so the targets below each other line up.
          ConstrainedBox(
            constraints: BoxConstraints(minWidth: MediaQuery.textScalerOf(context).scale(40)),
            child: Text(t.verb, style: MuText.label.copyWith(color: failed ? MuColors.danger : MuColors.ink2)),
          ),
          const SizedBox(width: MuSpace.x2),
          Expanded(child: Text(t.target, style: MuText.monoSmall.copyWith(color: failed ? MuColors.danger : null), maxLines: 2, overflow: TextOverflow.ellipsis)),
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
