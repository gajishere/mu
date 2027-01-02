import '../../protocol/protocol.dart';
import '../format.dart';
import '../markdown/markdown_view.dart';
import '../material.dart';
import '../motion.dart';
import '../screens/worker_output_screen.dart';
import '../squad_logic.dart';
import '../theme.dart';
import 'common.dart';
import 'live_clock.dart';
import 'pressable.dart';
import 'provider_mark.dart';

Color workerStatusColor(String status) => switch (status) {
      'running' => MuColors.signal,
      'failed' => MuColors.danger,
      'queued' => MuColors.warn,
      'stopped' => MuColors.ink2,
      _ => MuColors.ok,
    };

String workerStatusWord(String status) => switch (status) {
      'running' => 'Running',
      'failed' => 'Failed',
      'queued' => 'Queued',
      'stopped' => 'Stopped',
      _ => 'Done',
    };

/// Status at the end of a card's first line: a sign and a word, in the state's colour.
class WorkerStatusChip extends StatelessWidget {
  const WorkerStatusChip(this.status, {super.key});
  final String status;

  @override
  Widget build(BuildContext context) {
    final c = workerStatusColor(status);
    return Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        SizedBox.square(
          dimension: 16,
          child: Center(
            child: status == 'running'
                ? PulseDot(color: c)
                : Icon(
                    switch (status) {
                      'failed' => Icons.error_outline_rounded,
                      'queued' => Icons.schedule_rounded,
                      'stopped' => Icons.stop_rounded,
                      _ => Icons.check_rounded,
                    },
                    size: MuIcon.sm,
                    color: c,
                  ),
          ),
        ),
        const SizedBox(width: MuSpace.x1),
        Text(workerStatusWord(status), style: MuText.label.copyWith(color: c)),
      ],
    );
  }
}

/// "Coder #1", the number quiet: it only tells two of a kind apart.
class _Name extends StatelessWidget {
  const _Name(this.role, this.number);
  final String role;
  final int number;

  @override
  Widget build(BuildContext context) => Text.rich(
        TextSpan(children: [
          TextSpan(text: role.isEmpty ? 'Worker' : role),
          if (number > 0) TextSpan(text: ' #$number', style: TextStyle(color: MuColors.ink3, fontWeight: FontWeight.w400)),
        ]),
        style: MuText.headline,
        maxLines: 1,
        overflow: TextOverflow.ellipsis,
      );
}

/// The task without the role's name in front: the card's first line has it already.
String taskText(String task, String role) {
  final t = task.trim(), r = role.toLowerCase();
  if (r.isEmpty || !t.toLowerCase().startsWith('$r:')) return t;
  final rest = t.substring(r.length + 1).trim();
  return rest.isEmpty ? t : rest[0].toUpperCase() + rest.substring(1);
}

/// The failure of a worker, shown directly under its header.
class _ErrorBlock extends StatelessWidget {
  const _ErrorBlock(this.text, {required this.expanded});
  final String text;
  final bool expanded;

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.only(top: MuSpace.x2),
      child: Text(
        text,
        style: MuText.bodySmall.copyWith(color: MuColors.danger),
        maxLines: expanded ? null : 2,
        overflow: expanded ? TextOverflow.visible : TextOverflow.ellipsis,
      ),
    );
  }
}

/// One subagent. Collapsed (about 150 dp): header, model line, task, one live line, and the action row. Tap the
/// card to expand it in place: counters, Recent, Slowest and "What it's saying". The expanded state is owned by
/// the parent (so it survives scrolling the card out of the list).
class WorkerCard extends StatefulWidget {
  const WorkerCard({
    super.key,
    required this.worker,
    this.onCancel,
    this.bubble,
    this.number = 0,
    this.effort = '',
    this.sandbox = '',
    this.clock,
    this.paused = false,
    this.onViewOutput,
    this.expanded = false,
    this.onExpandedChanged,
  });

  final Worker worker;

  /// Called after the user confirmed "Stop" (shown for queued / running workers when given).
  final VoidCallback? onCancel;

  /// The worker's delegated chat bubble, when the desktop sent one.
  final DelegatedTurn? bubble;

  /// The "#n" after the role (hidden when 0).
  final int number;
  final String effort, sandbox;

  /// Desktop "now" in epoch ms; live timers are hidden without it.
  final int Function()? clock;

  /// The clock is frozen (the phone is offline): the timers stop ticking.
  final bool paused;

  /// Opens the full output reader; defaults to [WorkerOutputScreen].
  final VoidCallback? onViewOutput;

  final bool expanded;
  final ValueChanged<bool>? onExpandedChanged;

  @override
  State<WorkerCard> createState() => _WorkerCardState();
}

class _WorkerCardState extends State<WorkerCard> {
  bool _recentOpen = false, _slowOpen = false;

  Future<void> _stop() async {
    final w = widget.worker;
    final name = w.role.isEmpty ? 'this worker' : w.role;
    final ok = await confirmDialog(
      context,
      title: 'Stop $name?',
      message: 'The worker is cancelled and its unfinished step is dropped. The lead is told it stopped.',
      confirmLabel: 'Stop worker',
      destructive: true,
    );
    if (ok) widget.onCancel?.call();
  }

  /// What the single activity line says right now (also used by the accessibility label and the de-duplication).
  String _lineText(Worker w, WorkerActivity? act, String status) {
    final clock = widget.clock;
    if (status == 'queued') return '';
    if (status == 'running' && act != null && clock != null) {
      final l = workerLine(act, clock());
      return '${l.label}${l.target == null ? '' : ' ${l.target}'}';
    }
    // A failed or stopped worker has no "live" line: its last tool call is stale (the error block says why).
    if (status == 'failed' || status == 'stopped') return '';
    if (w.preview.isNotEmpty) return w.preview;
    final b = widget.bubble;
    return b == null ? '' : lastLine(b.bodyTail);
  }

  @override
  Widget build(BuildContext context) {
    final w = widget.worker;
    final status = workerStatus(w.status);
    final live = workerLive(status);
    final act = w.activity;
    final b = widget.bubble;
    final expanded = widget.expanded;
    final title = '${w.role.isEmpty ? 'Worker' : w.role}${widget.number > 0 ? ' #${widget.number}' : ''}';
    final meta = [
      if (w.model.isNotEmpty) w.model,
      if (widget.effort.isNotEmpty) widget.effort,
      if (widget.sandbox.isNotEmpty) widget.sandbox,
    ].join('  ·  ');
    final error = b?.error ?? '';
    final lineText = _lineText(w, act, status);
    final canView = b != null || (w.id.isNotEmpty && status != 'queued');
    final canStop = live && widget.onCancel != null;
    final details = _details(context, w, act, b, status, live, title, lineText);

    return Semantics(
      container: true,
      child: Container(
        padding: const EdgeInsets.fromLTRB(MuSpace.x4, MuSpace.x1, MuSpace.x4, MuSpace.x1),
        decoration: muSurface(MuLevel.raised),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Pressable(
              radius: MuRadius.sm,
              minSize: const Size(48, 48),
              semanticLabel: [
                '$title, ${workerStatusWord(status)}',
                if (error.isNotEmpty) 'Error: $error',
                if (meta.isNotEmpty) meta,
                if (w.task.isNotEmpty) 'Task: ${w.task}',
                if (lineText.isNotEmpty) lineText,
                expanded ? 'Tap to collapse.' : 'Tap to expand.',
              ].join('. '),
              onTap: widget.onExpandedChanged == null ? null : () => widget.onExpandedChanged!(!expanded),
              dimDisabled: false,
              child: Padding(
                padding: const EdgeInsets.symmetric(vertical: MuSpace.x2),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    Row(
                      children: [
                        ProviderMark(provider: w.provider, model: w.model, size: MuIcon.md),
                        const SizedBox(width: MuSpace.x2),
                        Expanded(child: _Name(w.role, widget.number)),
                        const SizedBox(width: MuSpace.x2),
                        WorkerStatusChip(status),
                      ],
                    ),
                    if (w.task.isNotEmpty)
                      Padding(
                        padding: const EdgeInsets.only(top: MuSpace.x2),
                        child: Text(
                          taskText(w.task, w.role),
                          style: MuText.body.copyWith(height: 1.35),
                          maxLines: expanded ? null : 2,
                          overflow: expanded ? TextOverflow.visible : TextOverflow.ellipsis,
                        ),
                      ),
                    if (error.isNotEmpty) _ErrorBlock(error, expanded: expanded),
                    if (lineText.isNotEmpty || (status == 'running' && act != null && widget.clock != null))
                      Padding(padding: const EdgeInsets.only(top: MuSpace.x2), child: _activityLine(w, act, status)),
                    Padding(
                      padding: const EdgeInsets.only(top: MuSpace.x2),
                      child: Row(
                        children: [
                          Expanded(child: Text(meta, style: MuText.caption, maxLines: 1, overflow: TextOverflow.ellipsis)),
                          AnimatedRotation(
                            turns: expanded ? 0.5 : 0,
                            duration: MuMotion.d(context, MuMotion.base),
                            curve: MuMotion.out,
                            child: Icon(Icons.expand_more_rounded, size: MuIcon.md, color: MuColors.ink3),
                          ),
                        ],
                      ),
                    ),
                  ],
                ),
              ),
            ),
            MuSize(
              duration: MuMotion.d(context, MuMotion.base),
              curve: MuMotion.out,
              alignment: Alignment.topCenter,
              child: !expanded
                  ? const SizedBox(width: double.infinity)
                  : Column(
                      crossAxisAlignment: CrossAxisAlignment.stretch,
                      children: [
                        if (details != null) Padding(padding: const EdgeInsets.only(top: MuSpace.x1), child: details),
                        if (canView || canStop)
                          Padding(
                            padding: const EdgeInsets.only(top: MuSpace.x2, bottom: MuSpace.x3),
                            child: Wrap(
                              spacing: MuSpace.x2,
                              runSpacing: MuSpace.x2,
                              alignment: WrapAlignment.spaceBetween,
                              crossAxisAlignment: WrapCrossAlignment.center,
                              children: [
                                if (canView)
                                  MuButton(
                                    label: 'View output',
                                    icon: Icons.article_outlined,
                                    kind: MuButtonKind.secondary,
                                    semanticLabel: 'View output, $title',
                                    onPressed:
                                        widget.onViewOutput ?? () => _openOutput(context, w.id, title, b?.bodyTail ?? w.preview),
                                  ),
                                if (canStop)
                                  MuButton(
                                    label: 'Stop',
                                    icon: Icons.stop_rounded,
                                    kind: MuButtonKind.secondary,
                                    semanticLabel: 'Stop ${w.role.isEmpty ? 'worker' : w.role}',
                                    onPressed: _stop,
                                  ),
                              ],
                            ),
                          ),
                      ],
                    ),
            ),
          ],
        ),
      ),
    );
  }

  static void _openOutput(BuildContext context, String id, String title, String fallback) =>
      WorkerOutputScreen.open(context, id: id, title: title, fallback: fallback);

  /// The one live line: what the worker is doing now (running), "Queued", or its last words.
  Widget _activityLine(Worker w, WorkerActivity? act, String status) {
    final clock = widget.clock;
    if (status == 'running' && act != null && clock != null) {
      return LiveClock(
        active: !widget.paused,
        builder: (context) {
          final now = clock();
          final line = workerLine(act, now);
          final approval = act.phase == 'approval';
          final color = approval ? MuColors.warn : MuColors.ink1;
          return Row(
            children: [
              // The pulsing dot is in the first line already.
              if (approval) ...[Icon(Icons.hourglass_top_rounded, size: MuIcon.sm, color: MuColors.warn), const SizedBox(width: MuSpace.x2)],
              Expanded(
                child: Text.rich(
                  TextSpan(
                    children: [
                      TextSpan(text: line.label, style: MuText.label.copyWith(color: color)),
                      if (line.target != null) const TextSpan(text: '  '),
                      if (line.target != null)
                        TextSpan(text: line.target, style: MuText.monoSmall),
                      if (line.elapsedMs != null)
                        TextSpan(text: '  ·  ${fmtClock(line.elapsedMs!)}', style: MuText.tabular),
                    ],
                  ),
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                ),
              ),
            ],
          );
        },
      );
    }
    final text = _lineText(w, act, status);
    if (text.isEmpty) return const SizedBox.shrink();
    return Text(text, style: MuText.bodySmall, maxLines: 1, overflow: TextOverflow.ellipsis);
  }

  /// The expanded part: counters, Recent, Slowest, "What it's saying" (null when there is nothing to show).
  Widget? _details(BuildContext context, Worker w, WorkerActivity? act, DelegatedTurn? b, String status, bool live,
      String title, String lineText) {
    final counters = _counters(w, act, b, status, live);
    final saying = b == null ? null : SayingSection(bubble: b, dedupAgainst: lineText, counted: true);
    final hasSaying = b != null && SayingSection.hasContent(b, dedupAgainst: lineText, counted: true);
    if (counters == null && (act == null || (act.recent.isEmpty && act.slowest.isEmpty)) && !hasSaying) return null;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (counters != null) counters,
        if (act != null && act.recent.isNotEmpty)
          _ActionList(
            title: 'Recent',
            actions: act.recent.reversed.toList(),
            open: _recentOpen,
            onToggle: () => setState(() => _recentOpen = !_recentOpen),
          ),
        if (act != null && act.slowest.isNotEmpty)
          _ActionList(
            title: 'Slowest',
            actions: act.slowest,
            open: _slowOpen,
            onToggle: () => setState(() => _slowOpen = !_slowOpen),
          ),
        if (hasSaying) saying!,
      ],
    );
  }

  Widget? _counters(Worker w, WorkerActivity? act, DelegatedTurn? b, String status, bool live) {
    final clock = widget.clock;
    Widget build(int now, bool liveNow) {
      final elapsed = liveNow && act != null && act.startedMs > 0 ? now - act.startedMs : w.durationMs;
      final counters = _numbers(w, act, b, elapsed);
      final split = act == null ? '' : workerSplit(act, now, live: liveNow);
      return Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          if (counters.isNotEmpty) Text(counters, style: MuText.tabular, maxLines: 2, overflow: TextOverflow.ellipsis),
          if (split.isNotEmpty) Text(split, style: MuText.tabular, maxLines: 2, overflow: TextOverflow.ellipsis),
        ],
      );
    }

    if (live && act != null && clock != null && status == 'running') {
      return Padding(
        padding: const EdgeInsets.only(bottom: MuSpace.x1),
        child: LiveClock(active: !widget.paused, builder: (_) => build(clock(), true)),
      );
    }
    final counters = _numbers(w, act, b, w.durationMs);
    final split = act == null ? '' : workerSplit(act, 0, live: false);
    if (counters.isEmpty && split.isEmpty) return null;
    return Padding(padding: const EdgeInsets.only(bottom: MuSpace.x1), child: build(0, false));
  }

  /// The bubble's own time and tool count stand in where the worker's time and steps are not known.
  static String _numbers(Worker w, WorkerActivity? act, DelegatedTurn? b, int elapsedMs) {
    final steps = act?.steps ?? 0;
    return [
      if (elapsedMs <= 0 && b != null && SayingSection._time(b).isNotEmpty) SayingSection._time(b),
      workerCounters(elapsedMs: elapsedMs, steps: steps, tokens: w.tokens),
      if (steps <= 0 && b != null && b.toolCount > 0) SayingSection._tools(b),
      if (w.changedFiles > 0) '${w.changedFiles} ${w.changedFiles == 1 ? 'file' : 'files'} changed',
    ].where((x) => x.isNotEmpty).join('  ·  ');
  }
}

/// Expandable list of the last / slowest actions of a worker (ok / failed + duration).
class _ActionList extends StatelessWidget {
  const _ActionList({required this.title, required this.actions, required this.open, required this.onToggle});
  final String title;
  final List<WorkerAction> actions;
  final bool open;
  final VoidCallback onToggle;

  @override
  Widget build(BuildContext context) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Pressable(
          radius: MuRadius.sm,
          minSize: const Size(48, 48),
          semanticLabel: '$title actions, ${actions.length}. ${open ? 'Collapse' : 'Expand'}.',
          onTap: onToggle,
          child: Container(
            width: double.infinity,
            constraints: const BoxConstraints(minHeight: 48),
            alignment: Alignment.centerLeft,
            child: Row(
              children: [
                Expanded(child: Text('$title  ·  ${actions.length}', style: MuText.label.copyWith(color: MuColors.ink2))),
                AnimatedRotation(
                  turns: open ? 0.5 : 0,
                  duration: MuMotion.d(context, MuMotion.base),
                  curve: MuMotion.out,
                  child: Icon(Icons.expand_more_rounded, size: MuIcon.md, color: MuColors.ink3),
                ),
              ],
            ),
          ),
        ),
        if (open)
          for (final a in actions)
            Padding(
              padding: const EdgeInsets.only(bottom: 6),
              child: Row(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Padding(
                    padding: const EdgeInsets.only(top: 1),
                    child: Icon(a.ok ? Icons.check_rounded : Icons.close_rounded,
                        size: MuIcon.sm, color: a.ok ? MuColors.ok : MuColors.danger, semanticLabel: a.ok ? null : 'Failed'),
                  ),
                  const SizedBox(width: MuSpace.x2),
                  Expanded(
                    child: Text.rich(
                      TextSpan(
                        children: [
                          TextSpan(text: a.tool, style: MuText.monoSmall),
                          if (a.arg.isNotEmpty)
                            TextSpan(text: '  ${a.arg}', style: MuText.monoSmall.copyWith(color: MuColors.ink3)),
                        ],
                      ),
                      maxLines: 2,
                      overflow: TextOverflow.ellipsis,
                    ),
                  ),
                  const SizedBox(width: MuSpace.x2),
                  Text(fmtSplit(a.ms), style: MuText.tabular),
                ],
              ),
            ),
      ],
    );
  }
}

/// "What it's saying": the tail of a worker's reply as markdown, streaming / thinking state and the tool count.
/// Text that only repeats [dedupAgainst] (the card's live line) is left out, so the same sentence is never shown
/// twice. The failure is shown by the card header, not here.
class SayingSection extends StatelessWidget {
  const SayingSection({super.key, required this.bubble, this.dedupAgainst = '', this.counted = false});
  final DelegatedTurn bubble;
  final String dedupAgainst;

  /// The card's numbers line has the tool count and the time already.
  final bool counted;

  static String _tools(DelegatedTurn b) => '${b.toolCount} ${b.toolCount == 1 ? 'tool' : 'tools'}';
  static String _time(DelegatedTurn b) => b.duration == 'live' ? '' : b.duration;

  /// Keeps the tail short enough to show whole (cut on a line boundary).
  static String clipTail(String s, {int max = 700}) {
    final t = s.trim();
    if (t.length <= max) return t;
    var cut = t.substring(t.length - max);
    final nl = cut.indexOf('\n');
    if (nl >= 0 && nl < max ~/ 2) cut = cut.substring(nl + 1);
    return '…\n$cut';
  }

  static bool _showText(DelegatedTurn b, String dedup) {
    final tail = b.bodyTail.trim();
    return tail.isNotEmpty && !sameText(tail, dedup);
  }

  static String _toolLine(DelegatedTurn b, String dedup, bool counted) {
    final last = b.lastTool;
    final lastText = last == null ? '' : '${last.verb} ${last.target}'.trim();
    // "last: Edit src/x.rs" repeats a live line that already names that target.
    final repeats = lastText.isEmpty ||
        (last!.target.isNotEmpty && dedup.toLowerCase().contains(last.target.toLowerCase())) ||
        sameText(lastText, dedup);
    return [
      if (!counted && b.toolCount > 0) _tools(b),
      if (!repeats) 'last: $lastText',
      if (!counted && _time(b).isNotEmpty) _time(b),
    ].join('  ·  ');
  }

  /// Whether the section has anything to show beyond what the card already says.
  static bool hasContent(DelegatedTurn b, {String dedupAgainst = '', bool counted = false}) =>
      _showText(b, dedupAgainst) || b.thinking || _toolLine(b, dedupAgainst, counted).isNotEmpty;

  @override
  Widget build(BuildContext context) {
    final b = bubble;
    final tail = _showText(b, dedupAgainst) ? clipTail(b.bodyTail) : '';
    final toolLine = _toolLine(b, dedupAgainst, counted);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        const SizedBox(height: MuSpace.x2),
        Container(height: 1, color: MuColors.line),
        const SizedBox(height: MuSpace.x2),
        if (tail.isNotEmpty || b.thinking || dedupAgainst.isEmpty) ...[
          SectionLabel(
            "What it's saying",
            trailing: b.thinking
                ? Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      Icon(Icons.psychology_alt_outlined, size: MuIcon.sm, color: MuColors.ink3),
                      const SizedBox(width: 4),
                      Text('Thinking…', style: MuText.caption),
                    ],
                  )
                : (b.streaming
                    ? Semantics(
                        label: 'Streaming',
                        child: Padding(padding: const EdgeInsets.only(right: 2), child: PulseDot(color: MuColors.signal, size: 7)),
                      )
                    : null),
          ),
          const SizedBox(height: MuSpace.x2),
        ],
        if (tail.isNotEmpty)
          MarkdownView(data: tail, style: MuText.bodySmall.copyWith(color: MuColors.ink1))
        else if (dedupAgainst.isEmpty)
          Text(b.hasError ? '' : (b.streaming ? 'Waiting for the first words…' : 'No text yet.'), style: MuText.caption),
        if (toolLine.isNotEmpty)
          Padding(
            padding: const EdgeInsets.only(top: MuSpace.x2),
            child: Text(toolLine, style: MuText.tabular, maxLines: 2, overflow: TextOverflow.ellipsis),
          ),
        const SizedBox(height: MuSpace.x1),
      ],
    );
  }
}

/// A delegated bubble that matches no worker row (finished earlier, or the desktop sent no row for it).
class BubbleCard extends StatelessWidget {
  const BubbleCard({super.key, required this.bubble, this.number = 0, this.onViewOutput, this.expanded = false, this.onExpandedChanged});
  final DelegatedTurn bubble;
  final int number;
  final VoidCallback? onViewOutput;
  final bool expanded;
  final ValueChanged<bool>? onExpandedChanged;

  @override
  Widget build(BuildContext context) {
    final b = bubble;
    final status = b.hasError ? 'failed' : (b.streaming ? 'running' : 'done');
    final title = '${b.role.isEmpty ? 'Worker' : b.role}${number > 0 ? ' #$number' : ''}';
    final line = lastLine(b.bodyTail);
    return Semantics(
      container: true,
      child: Container(
        padding: const EdgeInsets.fromLTRB(MuSpace.x4, MuSpace.x1, MuSpace.x4, MuSpace.x1),
        decoration: muSurface(MuLevel.raised),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Pressable(
              radius: MuRadius.sm,
              semanticLabel: [
                '$title, ${workerStatusWord(status)}',
                if (b.hasError) 'Error: ${b.error}',
                if (b.model.isNotEmpty) b.model,
                if (line.isNotEmpty) line,
                expanded ? 'Tap to collapse.' : 'Tap to expand.',
              ].join('. '),
              onTap: onExpandedChanged == null ? null : () => onExpandedChanged!(!expanded),
              dimDisabled: false,
              child: Padding(
                padding: const EdgeInsets.symmetric(vertical: MuSpace.x2),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    Row(
                      children: [
                        ProviderMark(provider: b.provider, model: b.model, size: MuIcon.md),
                        const SizedBox(width: MuSpace.x2),
                        Expanded(child: _Name(b.role, number)),
                        WorkerStatusChip(status),
                      ],
                    ),
                    if (b.hasError) _ErrorBlock(b.error, expanded: expanded),
                    if (b.model.isNotEmpty)
                      Padding(padding: const EdgeInsets.only(top: 2), child: Text(b.model, style: MuText.caption, maxLines: 1, overflow: TextOverflow.ellipsis)),
                    if (line.isNotEmpty)
                      Padding(
                        padding: const EdgeInsets.only(top: MuSpace.x2),
                        child: Text(line, style: MuText.bodySmall, maxLines: 1, overflow: TextOverflow.ellipsis),
                      ),
                  ],
                ),
              ),
            ),
            if (expanded && SayingSection.hasContent(b, dedupAgainst: line)) SayingSection(bubble: b, dedupAgainst: line),
            if (expanded)
              Padding(
              padding: const EdgeInsets.only(top: MuSpace.x2, bottom: MuSpace.x3),
              child: Row(
                children: [
                  MuButton(
                    label: 'View output',
                    icon: Icons.article_outlined,
                    kind: MuButtonKind.secondary,
                    semanticLabel: 'View output, $title',
                    onPressed: onViewOutput ?? () => WorkerOutputScreen.open(context, id: b.id, title: title, fallback: b.bodyTail),
                  ),
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }
}
