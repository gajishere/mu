import 'dart:async';
import 'dart:math' as math;

import '../../protocol/protocol.dart';
import '../../state/session_store.dart';
import '../core_scope.dart';
import '../errors.dart';
import '../material.dart';
import '../widgets/approval_card.dart';
import '../widgets/chat_deck.dart';
import '../widgets/next_step.dart';
import '../widgets/composer.dart';
import '../widgets/question_card.dart';
import '../widgets/transcript.dart';

enum _Slot { transcript, group, composer }

/// Composer at the bottom, the status/decision group above the composer (capped at [groupFraction]
/// of the height AND at what the composer leaves over, scrolling inside), the transcript in what remains.
/// Doing this in one layout pass means a tall approval card, a huge font or the keyboard can never overflow.
class _ChatLayout extends MultiChildLayoutDelegate {
  _ChatLayout(this.groupFraction);
  final double groupFraction;

  @override
  void performLayout(Size size) {
    final w = size.width;
    final composer = layoutChild(_Slot.composer, BoxConstraints(minWidth: w, maxWidth: w, maxHeight: size.height));
    final room = math.max(0.0, size.height - composer.height);
    final group = layoutChild(
        _Slot.group, BoxConstraints(minWidth: w, maxWidth: w, maxHeight: math.min(size.height * groupFraction, room)));
    final transcriptH = math.max(0.0, room - group.height);
    layoutChild(_Slot.transcript, BoxConstraints.tight(Size(w, transcriptH)));
    positionChild(_Slot.transcript, Offset.zero);
    positionChild(_Slot.group, Offset(0, transcriptH));
    positionChild(_Slot.composer, Offset(0, transcriptH + group.height));
  }

  @override
  bool shouldRelayout(_ChatLayout old) => old.groupFraction != groupFraction;
}

/// Chat tab: transcript, then a bottom group (next step, [ChatDeck], approval / question) and the
/// composer. Every part listens to exactly the store listenables it needs, so typing or a streaming token
/// rebuilds only its own part.
///
/// The bottom group is capped (40% of the height, 60% while a decision card shows, 30% with the keyboard) and
/// scrolls, anchored to the composer. The measured height of group + composer is published to [MuSnackAnchor]
/// so snackbars float above them instead of covering the composer.
class ChatScreen extends StatefulWidget {
  const ChatScreen({super.key});

  @override
  State<ChatScreen> createState() => _ChatScreenState();
}

class _ChatScreenState extends State<ChatScreen> {
  static const Duration _optimisticFallback = Duration(seconds: 10);

  final GlobalKey<TranscriptState> _transcript = GlobalKey<TranscriptState>();
  final GlobalKey _group = GlobalKey();
  final GlobalKey _composer = GlobalKey();
  final ValueNotifier<List<OptimisticPrompt>> _optimistic = ValueNotifier(const []);
  final Map<Object, Timer> _fallbackTimers = {};
  final Set<String> _claimedPromptIds = {};
  String _lastActiveId = '';
  SessionStore? _store;
  int _nextOptId = 1;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (_store != null) return;
    final store = _store = CoreScope.of(context).store;
    _lastActiveId = store.activeId.value;
    store.entries.addListener(_reconcileOptimistic);
    store.activeId.addListener(_reconcileOptimistic);
  }

  Object _startOptimistic(String sessionId, String text, int attachmentCount) {
    final store = _store;
    final sameSession = store != null && store.activeId.value == sessionId;
    final knownIds = <String>{
      if (sameSession)
        for (final e in store.entries.value)
          if (e is PromptEntry && e.id.isNotEmpty) e.id,
    };
    final existingEmpty = sameSession
        ? store.entries.value.where((e) => e is PromptEntry && e.id.isEmpty && e.text.trim() == text).length
        : 0;
    final pending = _optimistic.value.where((p) => p.sessionId == sessionId && p.text == text).length;
    final opt = OptimisticPrompt(
      id: _nextOptId++,
      sessionId: sessionId,
      text: text,
      knownPromptIds: knownIds,
      expectedEmptyIdCount: existingEmpty + pending + 1,
    );
    _optimistic.value = [..._optimistic.value, opt];
    return opt;
  }

  void _cancelFallback(Object token) {
    _fallbackTimers.remove(token)?.cancel();
  }

  void _removeOptimistic(Object token) {
    _cancelFallback(token);
    if (!mounted) return;
    final cur = _optimistic.value;
    if (!cur.contains(token)) return;
    _optimistic.value = [for (final p in cur) if (!identical(p, token)) p];
  }

  void _ackOptimistic(Object token, {bool queued = false}) {
    if (!mounted) return;
    if (!_optimistic.value.contains(token)) return;
    if (queued) {
      _removeOptimistic(token);
      return;
    }
    _cancelFallback(token);
    _fallbackTimers[token] = Timer(_optimisticFallback, () => _removeOptimistic(token));
  }

  void _failOptimistic(Object token) => _removeOptimistic(token);

  void _reconcileOptimistic() {
    final store = _store;
    if (store == null) return;
    final active = store.activeId.value;
    if (active != _lastActiveId) {
      _lastActiveId = active;
      _claimedPromptIds.clear();
    }
    final cur = _optimistic.value;
    if (cur.isEmpty) return;
    final entries = store.entries.value;
    final promptIds = [for (final e in entries) if (e is PromptEntry && e.id.isNotEmpty) e.id];
    final kept = <OptimisticPrompt>[];
    for (final p in cur) {
      if (p.sessionId != active) {
        _cancelFallback(p);
        continue;
      }
      String? matchedId;
      for (final id in promptIds) {
        if (!p.knownPromptIds.contains(id) && !_claimedPromptIds.contains(id)) {
          matchedId = id;
          break;
        }
      }
      if (matchedId != null) {
        _claimedPromptIds.add(matchedId);
        _cancelFallback(p);
        _transcript.currentState?.skipPromptEnter(id: matchedId);
        continue;
      }
      final emptyCount = entries.where((e) => e is PromptEntry && e.id.isEmpty && e.text.trim() == p.text).length;
      if (emptyCount >= p.expectedEmptyIdCount) {
        _cancelFallback(p);
        _transcript.currentState?.skipPromptEnter(text: p.text);
        continue;
      }
      kept.add(p);
    }
    if (kept.length != cur.length) _optimistic.value = kept;
  }

  double _heightOf(GlobalKey k) {
    final box = k.currentContext?.findRenderObject();
    return box is RenderBox && box.hasSize ? box.size.height : 0;
  }

  void _measure() {
    if (!mounted) return;
    MuSnackAnchor.owner = this;
    MuSnackAnchor.bottomGroupHeight = _heightOf(_group) + _heightOf(_composer);
  }

  @override
  void dispose() {
    for (final t in _fallbackTimers.values) {
      t.cancel();
    }
    _fallbackTimers.clear();
    _store?.entries.removeListener(_reconcileOptimistic);
    _store?.activeId.removeListener(_reconcileOptimistic);
    _optimistic.dispose();
    if (identical(MuSnackAnchor.owner, this)) MuSnackAnchor.bottomGroupHeight = 0;
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final store = CoreScope.of(context).store;
    WidgetsBinding.instance.addPostFrameCallback((_) => _measure());
    final keyboard = MediaQuery.viewInsetsOf(context).bottom > 0;
    return ListenableBuilder(
      listenable: Listenable.merge([store.approval, store.question]),
      builder: (context, _) {
        // The status rows are hidden while a card needs an answer: the group is anchored to the
        // composer, so when it overflows they would peek out half-clipped at the top.
        final waiting = store.approval.value != null || store.question.value != null;
        return CustomMultiChildLayout(
          delegate: _ChatLayout(waiting ? 1 : (keyboard ? 0.3 : 0.4)),
          children: [
            LayoutId(id: _Slot.transcript, child: Transcript(key: _transcript, optimistic: _optimistic)),
            LayoutId(
              id: _Slot.group,
              // When a card does not fit it starts at its top, and every new request starts there again: the
              // command has to pass the screen before Approve can be reached.
              child: KeyedSubtree(
                  key: _group,
                  child: ListView(
                    key: ValueKey(store.approval.value?.id ?? store.question.value?.id),
                    shrinkWrap: true,
                    reverse: !waiting,
                    padding: EdgeInsets.zero,
                    children: [
                      Column(
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          if (!keyboard && !waiting) const NextStep(),
                          if (!waiting) ChatDeck(queueOnly: keyboard),
                          const ApprovalCard(),
                          const QuestionCard(),
                        ],
                      ),
                    ],
                  )),
            ),
            LayoutId(
              id: _Slot.composer,
              child: Composer(
                key: _composer,
                onSent: () => _transcript.currentState?.followLatest(),
                onOptimisticStart: _startOptimistic,
                onOptimisticAck: _ackOptimistic,
                onOptimisticFail: _failOptimistic,
              ),
            ),
          ],
        );
      },
    );
  }
}
