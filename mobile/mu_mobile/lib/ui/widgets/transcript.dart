import 'dart:math' as math;

import 'package:flutter/foundation.dart' show ValueListenable, listEquals;
import 'package:flutter/rendering.dart' show ScrollDirection;
import 'package:flutter/scheduler.dart';

import '../../protocol/protocol.dart';
import '../../state/session_store.dart';
import '../core_scope.dart';
import '../errors.dart';
import '../material.dart';
import '../motion.dart';
import '../theme.dart';
import 'common.dart';
import 'entry_rows.dart';
import 'pressable.dart';
import 'workers_strip.dart';

/// An outgoing user prompt shown immediately on Send before the desktop confirms it in `store.entries`.
class OptimisticPrompt {
  const OptimisticPrompt({
    required this.id,
    required this.sessionId,
    required this.text,
    required this.knownPromptIds,
    required this.expectedEmptyIdCount,
  });

  final int id;
  final String sessionId;
  final String text;

  /// Non-empty `PromptEntry` ids already in `store.entries` when this prompt was sent.
  final Set<String> knownPromptIds;

  /// Fallback for old desktops whose `PromptEntry.id` is empty: count of empty-id matching prompts needed to settle.
  final int expectedEmptyIdCount;
}

/// One item of the flattened transcript: an entry, an optimistic prompt, or the workers strip that follows a lead turn.
class TranscriptItem {
  const TranscriptItem.entry(this.entry, this.key)
      : workers = null,
        optimistic = null,
        parentId = '';
  const TranscriptItem.optimistic(this.optimistic, this.key)
      : entry = null,
        workers = null,
        parentId = '';
  const TranscriptItem.workers(this.workers, this.parentId, this.key)
      : entry = null,
        optimistic = null;

  final MuEntry? entry;
  final OptimisticPrompt? optimistic;
  final List<DelegatedTurn>? workers;
  final String parentId;
  final String key;
}

/// Flattens [entries] and places [delegated] bubbles right after the lead turn they belong to. Running bubbles
/// whose turn is not in the list end up in one strip at the end; finished ones are only in the Workers tab.
///
/// Keys: only prompt ids are unique (a lead reuses one turn id for every reply), so every other row is named by
/// its place after the prompt before it. That stays the same when rows are added at either end.
List<TranscriptItem> buildTranscriptItems(List<MuEntry> entries, List<DelegatedTurn> delegated) {
  final keys = <String>[];
  final promptAt = <String, int>{};
  var anchor = '';
  var n = 0;
  for (var i = 0; i < entries.length; i++) {
    final e = entries[i];
    if (e is PromptEntry && e.id.isNotEmpty && !promptAt.containsKey(e.id)) {
      promptAt[e.id] = i;
      anchor = e.id;
      n = 0;
      keys.add('e:${e.id}');
    } else {
      keys.add('e:$anchor/${n++}');
    }
  }
  final firstPrompt = promptAt.values.firstOrNull ?? entries.length;

  /// The last turn of [d]'s lead before the next prompt; a run that got a follow-up has its turn above it.
  int turnOf(DelegatedTurn d) {
    var end = entries.length;
    if (d.promptId.isNotEmpty) {
      final at = promptAt[d.promptId];
      end = at == null ? firstPrompt : promptAt.values.firstWhere((p) => p > at, orElse: () => entries.length);
    }
    return entries.lastIndexWhere((e) => e is TurnEntry && e.id == d.parentId, end - 1);
  }

  final kids = <int, List<DelegatedTurn>>{};
  final orphans = <DelegatedTurn>[];
  for (final d in delegated) {
    final at = d.parentId.isEmpty ? -1 : turnOf(d);
    if (at >= 0) {
      kids.putIfAbsent(at, () => []).add(d);
    } else if (d.streaming) {
      orphans.add(d);
    }
  }
  final out = <TranscriptItem>[];
  for (var i = 0; i < entries.length; i++) {
    out.add(TranscriptItem.entry(entries[i], keys[i]));
    final k = kids[i];
    if (k != null) out.add(TranscriptItem.workers(k, entries[i].id, 'w:${keys[i]}'));
  }
  if (orphans.isNotEmpty) out.add(TranscriptItem.workers(orphans, '', 'w:orphans'));
  return out;
}

/// Where the list starts laying out rows: far enough from the end to surely fill [side] pixels, so opening a long chat
/// at its newest message does not lay out every message before it. 0 when the chat may be shorter than that.
int openingRow(List<TranscriptItem> items, double side) {
  var filled = 0.0;
  for (var i = items.length - 1; i > 0; i--) {
    final e = items[i].entry;
    final text = switch (e) { TurnEntry() => e.body.length, PromptEntry() => e.text.length, _ => 0 };
    // The least a row can take: its own padding, and small text of narrow letters on lines as wide as the screen.
    filled += 30 + text * 72 / side;
    if (filled >= side) return i;
  }
  return 0;
}

/// The transcript list with follow-the-stream scrolling: it glides with growing content until the user
/// scrolls up, then shows a "Latest" pill. Rows have stable keys and skip rebuilds when unchanged.
class Transcript extends StatefulWidget {
  const Transcript({super.key, this.optimistic});

  /// Outgoing prompts shown immediately on Send until the desktop echoes them in `store.entries`.
  final ValueListenable<List<OptimisticPrompt>>? optimistic;

  @override
  State<Transcript> createState() => TranscriptState();
}

class TranscriptState extends State<Transcript> with SingleTickerProviderStateMixin {
  final ScrollController _sc = ScrollController();
  final ValueNotifier<bool> _showLatest = ValueNotifier(false);

  /// Shown while the user scrolls back, gone when they turn round.
  final ValueNotifier<bool> _showPrevious = ValueNotifier(false);
  late SessionStore _store;
  bool _init = false;
  bool _follow = true;
  bool _stickQueued = false;
  Ticker? _glideTicker;
  Duration? _lastGlide;

  /// Real prompt item keys (`e:<id>`) that replaced an optimistic bubble and must skip their entrance animation.
  final Set<String> _skipEnterKeys = {};

  /// Fallback for old desktops whose `PromptEntry.id` is empty: prompt texts that replaced an optimistic bubble.
  final List<String> _skipEnterTexts = [];

  /// Marks a real prompt as having settled an optimistic bubble so it skips its entrance animation.
  void skipPromptEnter({String id = '', String text = ''}) {
    if (id.isNotEmpty) {
      _skipEnterKeys.add('e:$id');
    } else if (text.isNotEmpty) {
      _skipEnterTexts.add(text);
    }
  }

  /// Test hook.
  bool get following => _follow;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (_init) return;
    _init = true;
    _store = CoreScope.of(context).store;
    _store.entries.addListener(_contentChanged);
    _store.delegated.addListener(_contentChanged);
    _store.activeId.addListener(_sessionChanged);
    widget.optimistic?.addListener(_contentChanged);
    stick();
  }

  @override
  void didUpdateWidget(Transcript oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.optimistic != widget.optimistic) {
      oldWidget.optimistic?.removeListener(_contentChanged);
      widget.optimistic?.addListener(_contentChanged);
    }
  }

  @override
  void dispose() {
    if (_init) {
      _store.entries.removeListener(_contentChanged);
      _store.delegated.removeListener(_contentChanged);
      _store.activeId.removeListener(_sessionChanged);
      widget.optimistic?.removeListener(_contentChanged);
    }
    _glideTicker?.dispose();
    _sc.dispose();
    _showLatest.dispose();
    _showPrevious.dispose();
    super.dispose();
  }

  void _stopGlide() {
    if (_glideTicker != null && _glideTicker!.isActive) _glideTicker!.stop();
    _lastGlide = null;
  }

  void _startGlide() {
    if (!_follow || !mounted || !_sc.hasClients) return;
    if (MediaQuery.maybeDisableAnimationsOf(context) == true) {
      stick();
      return;
    }
    final p = _sc.position;
    final diff = p.maxScrollExtent - p.pixels;
    if (diff.abs() <= 0.5) return;
    if (diff.abs() > p.viewportDimension * 1.5) {
      _sc.jumpTo(p.maxScrollExtent);
      return;
    }
    _glideTicker ??= createTicker(_onGlide);
    if (!_glideTicker!.isActive) {
      _lastGlide = null;
      _glideTicker!.start();
    }
  }

  void _onGlide(Duration elapsed) {
    if (!mounted || !_follow || !_sc.hasClients) {
      _stopGlide();
      return;
    }
    final p = _sc.position;
    final diff = p.maxScrollExtent - p.pixels;
    if (diff.abs() <= 0.5) {
      if (diff != 0) _sc.jumpTo(p.maxScrollExtent);
      _stopGlide();
      return;
    }
    final dt = _lastGlide == null ? 0.016 : (elapsed - _lastGlide!).inMicroseconds / 1e6;
    _lastGlide = elapsed;
    if (dt <= 0) return;
    final step = diff * (1 - math.exp(-dt * 14));
    final next = (p.pixels + step).clamp(p.minScrollExtent, p.maxScrollExtent);
    _sc.jumpTo(next);
    if ((p.maxScrollExtent - next).abs() <= 0.5) {
      _sc.jumpTo(p.maxScrollExtent);
      _stopGlide();
    }
  }

  void _contentChanged() {
    if (!_follow) return;
    // Glide smoothly with growing content once the session is already open.
    if (_known != null) {
      WidgetsBinding.instance.addPostFrameCallback((_) => _startGlide());
    } else {
      stick();
    }
  }

  void _sessionChanged() {
    _stopGlide();
    _follow = true;
    _known = null;
    _skipEnterKeys.clear();
    _skipEnterTexts.clear();
    stick();
  }

  /// Resume following (after sending a message).
  void followLatest() {
    _follow = true;
    _showLatest.value = false;
    WidgetsBinding.instance.addPostFrameCallback((_) => _startGlide());
  }

  /// Jumps to the newest content after the next frame (twice, as lazily built extents settle).
  void stick({int pass = 0}) {
    if (_stickQueued && pass == 0) return;
    _stickQueued = true;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      _stickQueued = false;
      if (!mounted || !_sc.hasClients) return;
      final p = _sc.position;
      // Past the end too: the extent is an estimate until the last rows are laid out.
      if ((p.maxScrollExtent - p.pixels).abs() > 0.5) {
        _sc.jumpTo(p.maxScrollExtent);
        if (pass < 2) {
          _stickQueued = true;
          stick(pass: pass + 1);
        }
      }
      _showLatest.value = false;
      _showPrevious.value = false;
    });
  }

  bool _atBottom(ScrollMetrics m) => m.maxScrollExtent - m.pixels < 56;

  bool _onScroll(ScrollNotification n) {
    if (n.depth != 0) return false;
    final m = n.metrics;
    final bottom = _atBottom(m);
    if (n is UserScrollNotification) {
      if (n.direction == ScrollDirection.forward) {
        _follow = false; // moving toward older content
        _stopGlide();
      }
      if (n.direction != ScrollDirection.idle) _showPrevious.value = n.direction == ScrollDirection.forward && !bottom && _above() != null;
      if (n.direction == ScrollDirection.idle && bottom) _follow = true;
    } else if (n is ScrollUpdateNotification && n.dragDetails != null && !bottom) {
      _follow = false;
      _stopGlide();
    } else if (n is ScrollEndNotification && bottom) {
      _follow = true;
    }
    final show = !bottom && !_follow;
    if (_showLatest.value != show) _showLatest.value = show;
    if (!show || m.pixels <= m.minScrollExtent) _showPrevious.value = false;
    return false;
  }

  /// Content or viewport size changed (streaming growth, keyboard): glide along with the newest content.
  bool _onMetrics(ScrollMetricsNotification n) {
    if (_follow && (n.metrics.maxScrollExtent - n.metrics.pixels).abs() > 0.5) {
      if (_known != null) {
        WidgetsBinding.instance.addPostFrameCallback((_) => _startGlide());
      } else {
        stick();
      }
    }
    return false;
  }

  Future<void> _toLatest() async {
    _follow = true;
    _showLatest.value = false;
    if (!_sc.hasClients) return;
    final reduce = MediaQuery.maybeDisableAnimationsOf(context) == true;
    if (reduce) {
      _sc.jumpTo(_sc.position.maxScrollExtent);
    } else {
      await _sc.animateTo(_sc.position.maxScrollExtent, duration: MuMotion.slow, curve: kSettle);
    }
    stick();
  }

  /// The nearest of the user's messages that starts above the top edge, among the rows that are laid out.
  RenderBox? _above() {
    final list = context.findRenderObject();
    if (list is! RenderBox) return null;
    RenderBox? best;
    var at = double.negativeInfinity;
    void visit(Element e) {
      final w = e.widget;
      if (w is EntryRow) {
        final box = e.findRenderObject();
        if (w.entry is PromptEntry && box is RenderBox && box.attached && box.hasSize) {
          final y = box.localToGlobal(Offset.zero, ancestor: list).dy;
          if (y < -4 && y > at) (best, at) = (box, y);
        }
        return;
      }
      e.visitChildElements(visit);
    }

    context.visitChildElements(visit);
    return best;
  }

  Future<void> _toPrevious() async {
    // Rows far above are not laid out yet: page up until one of the user's messages is.
    for (var i = 0; i < 200 && _sc.hasClients; i++) {
      final box = _above();
      if (box != null) {
        // ignore: use_build_context_synchronously
        final top = box.localToGlobal(Offset.zero, ancestor: context.findRenderObject()).dy;
        final to = (_sc.offset + top - 52).clamp(_sc.position.minScrollExtent, _sc.position.maxScrollExtent);
        await _sc.animateTo(to, duration: MuMotion.d(context, MuMotion.slow), curve: kSettle);
        if (mounted) _showPrevious.value = _above() != null;
        return;
      }
      final p = _sc.position;
      if (p.pixels <= p.minScrollExtent) break;
      _sc.jumpTo((p.pixels - p.viewportDimension * 0.9).clamp(p.minScrollExtent, p.maxScrollExtent));
      await WidgetsBinding.instance.endOfFrame;
      if (!mounted) return;
    }
    if (mounted) _showPrevious.value = false;
  }

  Future<void> _loadOlder() async {
    final r = await _store.loadOlder();
    if (mounted && r != null && !r.ok) showMuSnack(context, humanError(r), error: true);
  }

  /// The row at scroll offset 0. Rows above it grow upwards, so loading older messages moves nothing on screen.
  String _pivot = '';

  /// Whether the pivot was put near the end because the chat is long.
  bool _skipped = false;
  static const _pivotSliver = ValueKey('transcript-pivot');

  /// key -> (payload, widget). The same widget instance is returned while the payload is structurally
  /// unchanged, so Flutter skips rebuilding that row (it only checks `identical`).
  final Map<String, (Object, Widget)> _cache = {};
  bool _light = MuColors.isLight;

  /// Keys already in the chat; null right after opening one. Only rows added at the end after that animate in.
  Set<String>? _known;
  final Set<String> _fresh = {};

  Widget _rowFor(TranscriptItem it) {
    final Object payload = it.workers ?? it.optimistic ?? it.entry!;
    final hit = _cache[it.key];
    if (hit != null) {
      final old = hit.$1;
      final same = identical(old, payload) ||
          (old is List<DelegatedTurn> && payload is List<DelegatedTurn> ? listEquals(old, payload) : old == payload);
      if (same) return hit.$2;
    }
    final w = it.workers;
    final opt = it.optimistic;
    final Widget built = w != null
        ? WorkersStrip(w)
        : opt != null
            ? EntryRow(PromptEntry(text: opt.text), optimistic: true)
            : EntryRow(it.entry!);
    final fresh = _fresh.remove(it.key);
    final row = MuEnter(
      key: ValueKey(it.key),
      animate: fresh,
      distance: opt != null ? 26 : 10,
      spring: opt != null,
      child: built,
    );
    _cache[it.key] = (payload, row);
    return row;
  }

  @override
  Widget build(BuildContext context) {
    final store = _store;
    final listenables = <Listenable>[store.entries, store.delegated, if (widget.optimistic != null) widget.optimistic!];
    return Stack(
      children: [
        ListenableBuilder(
          listenable: Listenable.merge(listenables),
          builder: (context, _) {
            final baseItems = buildTranscriptItems(store.entries.value, store.delegated.value);
            final opts = widget.optimistic?.value ?? const <OptimisticPrompt>[];
            final items = opts.isEmpty
                ? baseItems
                : [
                    ...baseItems,
                    for (final o in opts) TranscriptItem.optimistic(o, 'opt:${o.id}'),
                  ];
            if (items.isEmpty) return _Empty(host: CoreScope.of(context).connection.host);
            final index = <String, int>{for (var i = 0; i < items.length; i++) items[i].key: i};
            final side = MediaQuery.sizeOf(context).longestSide;
            // Also when messages at the end went away: rows after the pivot must keep filling the screen.
            if (!index.containsKey(_pivot) || (_skipped && openingRow(items, side) < index[_pivot]!)) {
              final at = openingRow(items, side);
              _skipped = at > 0;
              _pivot = items[at].key;
            }
            final pivot = index[_pivot]!;
            final known = _known;
            if (known != null) {
              _fresh.clear();
              for (var i = items.length - 1; i >= 0 && !known.contains(items[i].key); i--) {
                final item = items[i];
                // If a real prompt replaces an optimistic bubble, take its place without re-entering.
                if (item.entry case final PromptEntry p) {
                  if (_skipEnterKeys.remove(item.key)) continue;
                  if (p.id.isEmpty) {
                    final idx = _skipEnterTexts.indexOf(p.text.trim());
                    if (idx >= 0) {
                      _skipEnterTexts.removeAt(idx);
                      continue;
                    }
                  }
                }
                _fresh.add(item.key);
              }
              // A whole chat that changed at once is not news.
              if (_fresh.length > 4) _fresh.clear();
            }
            _known = index.keys.toSet();
            int? indexOf(Key k) => k is ValueKey<String> ? index[k.value] : null;
            _cache.removeWhere((k, _) => !index.containsKey(k) || _light != MuColors.isLight);
            _light = MuColors.isLight;
            return NotificationListener<ScrollMetricsNotification>(
              onNotification: _onMetrics,
              child: NotificationListener<ScrollNotification>(
                onNotification: _onScroll,
                child: CustomScrollView(
                  controller: _sc,
                  center: _pivotSliver,
                  slivers: [
                    SliverPadding(
                      padding: EdgeInsets.fromLTRB(MuSpace.x4, pivot > 0 ? MuSpace.x2 : 0, MuSpace.x4, 0),
                      sliver: SliverList.builder(
                        itemCount: pivot + 1,
                        findChildIndexCallback: (k) {
                          final i = indexOf(k);
                          return i != null && i < pivot ? pivot - 1 - i : null;
                        },
                        itemBuilder: (context, i) => i == pivot
                            ? _OlderHeader(store: store, onLoad: _loadOlder)
                            : _rowFor(items[pivot - 1 - i]),
                      ),
                    ),
                    SliverPadding(
                      key: _pivotSliver,
                      padding: const EdgeInsets.fromLTRB(MuSpace.x4, MuSpace.x2, MuSpace.x4, MuSpace.x4),
                      sliver: SliverList.builder(
                        itemCount: items.length - pivot,
                        findChildIndexCallback: (k) {
                          final i = indexOf(k);
                          return i != null && i >= pivot ? i - pivot : null;
                        },
                        itemBuilder: (context, i) => _rowFor(items[pivot + i]),
                      ),
                    ),
                  ],
                ),
              ),
            );
          },
        ),
        // Text fades out towards the header and the message box instead of being cut.
        const _Edge(top: true),
        const _Edge(top: false),
        Positioned(
          left: 0,
          right: 0,
          top: MuSpace.x2,
          child: _Float(
            show: _showPrevious,
            alignment: Alignment.topCenter,
            child: Pressable(
              radius: 99,
              onTap: _toPrevious,
              semanticLabel: 'Go to your previous message',
              child: Container(
                padding: const EdgeInsets.symmetric(horizontal: MuSpace.x4, vertical: MuSpace.x2),
                decoration: muSurface(MuLevel.floating, radius: 99),
                child: Row(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Icon(Icons.keyboard_arrow_up_rounded, size: MuIcon.sm, color: MuColors.ink1),
                    const SizedBox(width: 6),
                    Text('Previous message', style: MuText.label),
                  ],
                ),
              ),
            ),
          ),
        ),
        Positioned(
          left: 0,
          right: 0,
          bottom: MuSpace.x2,
          child: _Float(
            show: _showLatest,
            alignment: Alignment.bottomCenter,
            child: Pressable(
              radius: 99,
              onTap: _toLatest,
              semanticLabel: 'Jump to latest message',
              child: Container(
                width: 40,
                height: 40,
                decoration: muSurface(MuLevel.floating, radius: 99),
                child: Icon(Icons.arrow_downward_rounded, size: MuIcon.md, color: MuColors.ink1),
              ),
            ),
          ),
        ),
      ],
    );
  }
}

/// A soft edge between the chat and what lies above or below it.
class _Edge extends StatelessWidget {
  const _Edge({required this.top});
  final bool top;

  @override
  Widget build(BuildContext context) => Positioned(
        left: 0,
        right: 0,
        top: top ? 0 : null,
        bottom: top ? null : 0,
        height: 20,
        child: IgnorePointer(
          child: DecoratedBox(
            decoration: BoxDecoration(
              gradient: LinearGradient(
                begin: top ? Alignment.topCenter : Alignment.bottomCenter,
                end: top ? Alignment.bottomCenter : Alignment.topCenter,
                colors: [MuColors.bg0, MuColors.bg0.withValues(alpha: 0)],
              ),
            ),
          ),
        ),
      );
}

/// A button over the chat that grows in and fades out. Hidden, it takes no taps and is not read out.
class _Float extends StatelessWidget {
  const _Float({required this.show, required this.alignment, required this.child});
  final ValueNotifier<bool> show;
  final Alignment alignment;
  final Widget child;

  @override
  Widget build(BuildContext context) => ValueListenableBuilder<bool>(
        valueListenable: show,
        child: child,
        builder: (context, on, child) => IgnorePointer(
          ignoring: !on,
          child: ExcludeSemantics(
            excluding: !on,
            child: AnimatedOpacity(
              opacity: on ? 1 : 0,
              duration: MuMotion.d(context, MuMotion.page),
              child: AnimatedScale(
                scale: on ? 1 : 0.87,
                alignment: alignment,
                duration: MuMotion.d(context, MuMotion.base),
                curve: MuMotion.out,
                child: Center(child: child),
              ),
            ),
          ),
        ),
      );
}

class _Empty extends StatelessWidget {
  const _Empty({required this.host});
  final String host;

  @override
  Widget build(BuildContext context) {
    return Center(
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: MuSpace.x8),
        child: Text(
          'Nothing here yet. Prompts you send run directly on ${host.isEmpty ? 'your desktop' : host}.',
          textAlign: TextAlign.center,
          style: MuText.bodySmall.copyWith(color: MuColors.ink3),
        ),
      ),
    );
  }
}

/// First list item: "Load earlier" when paging is possible, or a note when the phone only has a window.
class _OlderHeader extends StatelessWidget {
  const _OlderHeader({required this.store, required this.onLoad});
  final SessionStore store;
  final VoidCallback onLoad;

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: Listenable.merge([store.hasOlder, store.loadingOlder]),
      builder: (context, _) {
        if (store.hasOlder.value) {
          final loading = store.loadingOlder.value;
          return Padding(
            padding: const EdgeInsets.only(top: MuSpace.x2, bottom: MuSpace.x1),
            child: Center(
              child: MuButton(
                label: loading ? 'Loading…' : 'Load earlier messages',
                icon: Icons.history_rounded,
                loading: loading,
                onPressed: onLoad,
              ),
            ),
          );
        }
        if (store.current.active?.truncatedOlder == true) {
          return Padding(
            padding: const EdgeInsets.only(top: MuSpace.x2, bottom: MuSpace.x1),
            child: Text(
              'Earlier messages are only on the desktop.',
              textAlign: TextAlign.center,
              style: MuText.caption,
            ),
          );
        }
        return const SizedBox.shrink();
      },
    );
  }
}
