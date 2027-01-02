import 'package:flutter/physics.dart';
import 'package:flutter/services.dart';

import '../../protocol/protocol.dart';
import '../../state/connection_controller.dart';
import '../../state/mu_core.dart';
import '../../state/session_store.dart';
import '../core_scope.dart';
import '../errors.dart';
import '../format.dart';
import '../material.dart';
import '../motion.dart';
import '../theme.dart';
import '../widgets/approval_card.dart';
import '../widgets/bypass_strip.dart';
import '../widgets/chat_extras.dart';
import '../widgets/common.dart';
import '../widgets/connection_banner.dart';
import '../widgets/pressable.dart';
import '../widgets/session_actions.dart';
import '../widgets/top_bar.dart';
import 'limits_screen.dart';
import 'new_session_sheet.dart';
import 'session_screen.dart';
import 'settings_screen.dart';

/// Sessions to show: archived hidden unless [showArchived], filtered by [query] (title / project / branch,
/// case-insensitive). Pinned ones first, then the desktop's order.
List<SessionSummary> visibleSessions(List<SessionSummary> all, {String query = '', bool showArchived = false}) {
  final q = query.trim().toLowerCase();
  bool match(SessionSummary s) =>
      q.isEmpty || s.title.toLowerCase().contains(q) || s.project.toLowerCase().contains(q) || s.branch.toLowerCase().contains(q);
  final shown = [for (final s in all) if ((showArchived || !s.archived) && match(s)) s];
  return [...shown.where((s) => s.pinned), ...shown.where((s) => !s.pinned)];
}

/// [list] with every session right below the one it was started from, when that one is in the list too. True: a child.
List<(SessionSummary, bool)> nestSessions(List<SessionSummary> list) {
  final out = <(SessionSummary, bool)>[];
  final ids = {for (final s in list) s.id}, done = <String>{};
  void add(SessionSummary s, bool child) {
    if (!done.add(s.id)) return;
    out.add((s, child));
    for (final c in list) {
      if (c.parentId == s.id) add(c, true);
    }
  }

  for (final s in list) {
    if (!ids.contains(s.parentId)) add(s, false);
  }
  for (final s in list) {
    add(s, false); // two that name each other as parent
  }
  return out;
}

/// What the row says below the title: where it works, and in which mode when that is not Build.
String sessionPlace(SessionSummary s) => [
      if (s.chat) 'Chat' else [s.project, s.branch].where((x) => x.isNotEmpty).join(' / '),
      if (s.mode == 'plan') 'Plan',
      if (s.mode == 'research') 'Research',
    ].where((x) => x.isNotEmpty).join('  ·  ');

/// The first screen: what is waiting for the user (answered right here), what is running, then the other sessions.
class HomeScreen extends StatefulWidget {
  const HomeScreen({super.key});

  @override
  State<HomeScreen> createState() => _HomeScreenState();
}

class _HomeScreenState extends State<HomeScreen> {
  final TextEditingController _query = TextEditingController();
  late final FocusNode _focus = FocusNode()
    ..addListener(() {
      if (_focus.hasFocus && !_searching) setState(() => _searching = true);
    });
  late final MuCore _core = CoreScope.of(context);
  final ScrollController _scroll = ScrollController();
  final Map<String, double> _rowY = {};
  Set<String>? _knownRows;
  bool _searching = false, _showArchived = false;
  Set<String> _seen = {};

  /// The list ends above the New session button, so its words cover nothing.
  final ValueNotifier<bool> _fits = ValueNotifier(false);

  @override
  void initState() {
    super.initState();
    _core.openRequests.addListener(_onTapped);
    _core.store.needsYou.addListener(_onNeedsYou);
    _seen = _waitingIds();
    // The app was started from a notification.
    WidgetsBinding.instance.addPostFrameCallback((_) => _onTapped());
  }

  @override
  void dispose() {
    _core.openRequests.removeListener(_onTapped);
    _core.store.needsYou.removeListener(_onNeedsYou);
    _scroll.dispose();
    _query.dispose();
    _fits.dispose();
    _focus.dispose();
    super.dispose();
  }

  /// A notification was tapped: show its session, above whatever was open.
  void _onTapped() {
    if (!mounted) return;
    final id = _core.takeTapped();
    if (id == null) return;
    Navigator.of(context).popUntil((r) => r.isFirst);
    SessionScreen.open(context, id);
  }

  Set<String> _waitingIds() => {
        for (final n in _core.store.needsYou.value) ...[
          if (n.approval != null) n.approval!.id,
          if (n.question != null) '${n.sessionId}?${n.question!.id}',
        ],
      };

  /// Haptic tick when something new waits for the user.
  void _onNeedsYou() {
    final now = _waitingIds();
    if (now.difference(_seen).isNotEmpty) HapticFeedback.heavyImpact();
    _seen = now;
  }

  void _stopSearch() => setState(() {
        _searching = false;
        _query.clear();
        _focus.unfocus();
      });

  @override
  Widget build(BuildContext context) {
    final store = _core.store;
    final conn = _core.connection;
    return PopScope(
      canPop: !_searching,
      onPopInvokedWithResult: (didPop, _) {
        if (!didPop) _stopSearch();
      },
      child: Scaffold(
        backgroundColor: MuColors.bg0,
        floatingActionButton: ListenableBuilder(
          listenable: conn,
          builder: (context, _) => AnimatedSwitcher(
            duration: MuMotion.d(context, MuMotion.page),
            transitionBuilder: (child, a) => FadeTransition(
              opacity: a,
              child: ScaleTransition(scale: Tween(begin: 0.9, end: 1.0).animate(CurvedAnimation(parent: a, curve: MuMotion.out)), child: child),
            ),
            child: conn.isConnected && !_searching
                ? ValueListenableBuilder(
                    valueListenable: _fits,
                    builder: (context, fits, _) => TweenAnimationBuilder<double>(
                      tween: Tween(end: fits ? 1 : 0),
                      duration: MuMotion.d(context, MuMotion.base),
                      curve: MuMotion.out,
                      builder: (context, share, _) => Tooltip(
                        message: 'New session',
                        excludeFromSemantics: true,
                        child: MuButton(
                          label: 'New session',
                          icon: Icons.add_rounded,
                          kind: MuButtonKind.primary,
                          pill: true,
                          labelShare: share,
                          onPressed: () => startNewSession(context),
                        ),
                      ),
                    ),
                  )
                : const SizedBox.shrink(),
          ),
        ),
        body: SafeArea(
          bottom: false,
          child: Column(
            children: [
              // The title folds away and the field takes its place at the top.
              MuSize(
                duration: MuMotion.d(context, MuMotion.base),
                child: _searching ? const SizedBox(width: double.infinity) : _titleBar(conn),
              ),
              if (_searching) const SizedBox(height: MuSpace.x2),
              _searchField(),
              const ConnectionBanner(),
              const BypassStrip(),
              Expanded(
                child: Stack(
                  children: [
                    RefreshIndicator(
                      color: MuColors.ink1,
                      backgroundColor: MuColors.bg2,
                      onRefresh: () async {
                        final r = await store.refresh();
                        if (!r.ok && context.mounted) showMuSnack(context, humanError(r), error: true);
                      },
                      child: NotificationListener<ScrollMetricsNotification>(
                        onNotification: (n) {
                          if (n.depth == 0) _fits.value = n.metrics.maxScrollExtent <= 0;
                          return false;
                        },
                        child: ListenableBuilder(
                          listenable: Listenable.merge([store.sessions, store.needsYou, store.caps]),
                          builder: (context, _) => _list(context, store),
                        ),
                      ),
                    ),
                    Positioned(
                      left: 0,
                      right: 0,
                      bottom: 0,
                      height: 80 + MediaQuery.viewPaddingOf(context).bottom,
                      child: IgnorePointer(
                        child: DecoratedBox(
                          decoration: BoxDecoration(
                            gradient: LinearGradient(
                              begin: Alignment.bottomCenter,
                              end: Alignment.topCenter,
                              stops: const [0, 0.5, 1],
                              colors: [
                                MuColors.bg0,
                                MuColors.bg0.withValues(alpha: 0.85),
                                MuColors.bg0.withValues(alpha: 0),
                              ],
                            ),
                          ),
                        ),
                      ),
                    ),
                  ],
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _titleBar(ConnectionController conn) => ListenableBuilder(
        listenable: conn,
        builder: (context, _) => MuTopBar(
          title: 'Sessions',
          subtitle: conn.host,
          leading: const MuLogo(size: 24),
          actions: [
            MuIconButton(icon: Icons.speed_rounded, label: 'Usage', onPressed: () => LimitsScreen.open(context)),
            MuIconButton(icon: Icons.settings_outlined, label: 'Settings', onPressed: () => SettingsScreen.open(context)),
          ],
        ),
      );

  /// One field in both states: tapping it opens the keyboard and turns the icon into Back.
  Widget _searchField() => Padding(
        padding: const EdgeInsets.fromLTRB(MuSpace.x3, MuSpace.x1, MuSpace.x3, MuSpace.x2),
        child: Container(
          constraints: const BoxConstraints(minHeight: 48),
          decoration: BoxDecoration(color: MuColors.bg2, borderRadius: BorderRadius.circular(24)),
          child: Row(
            children: [
              AnimatedSwitcher(
                duration: MuMotion.d(context, MuMotion.page),
                child: _searching
                    ? MuIconButton(
                        key: const ValueKey('back'),
                        icon: Icons.arrow_back_rounded,
                        label: 'Close search',
                        color: MuColors.ink1,
                        onPressed: _stopSearch,
                      )
                    : SizedBox(
                        key: const ValueKey('icon'),
                        width: 48,
                        height: 48,
                        child: Icon(Icons.search_rounded, size: MuIcon.md, color: MuColors.ink3),
                      ),
              ),
              Expanded(
                child: TextField(
                  controller: _query,
                  focusNode: _focus,
                  style: MuText.body,
                  cursorColor: MuColors.ink1,
                  onChanged: (_) => setState(() {}),
                  textInputAction: TextInputAction.search,
                  decoration: InputDecoration(
                    border: InputBorder.none,
                    hintText: 'Search sessions',
                    hintStyle: MuText.body.copyWith(color: MuColors.ink3),
                  ),
                ),
              ),
              if (_query.text.isNotEmpty)
                MuIconButton(icon: Icons.close_rounded, label: 'Clear search', onPressed: () => setState(_query.clear))
              else
                const SizedBox(width: MuSpace.x3),
            ],
          ),
        ),
      );

  Widget _list(BuildContext context, SessionStore store) {
    final all = store.sessions.value;
    final query = _query.text;
    final pad = EdgeInsets.fromLTRB(0, MuSpace.x2, 0, 96 + MediaQuery.viewPaddingOf(context).bottom);
    final titles = {for (final s in all) s.id: s.title};
    // [from]: say which session started it, where that one is not right above.
    final prevKnown = _knownRows;
    final nextKnown = <String>{
      for (final s in all) 'row-${s.id}',
      for (final n in store.needsYou.value) 'needs-${n.sessionId}',
    };
    _knownRows = nextKnown;
    bool isFresh(String id) => prevKnown != null && !prevKnown.contains(id);

    Widget wrapRow(String id, Widget child) => HomeRowMove(
          key: ValueKey(id),
          id: id,
          positions: _rowY,
          scroll: _scroll,
          fresh: isFresh(id),
          child: child,
        );

    Widget row(SessionSummary s, {bool child = false, bool last = true, bool from = true, bool sayRunning = true}) => wrapRow(
          'row-${s.id}',
          _SessionRow(s: s, child: child, last: last, sayRunning: sayRunning, from: !child && from ? titles[s.parentId] ?? '' : ''),
        );

    if (query.trim().isNotEmpty) {
      final hits = visibleSessions(all, query: query, showArchived: true);
      if (hits.isEmpty) {
        return MuEmpty(
          icon: Icons.search_off_rounded,
          title: 'No session matches',
          text: '"${query.trim()}"',
          action: ('Clear search', () => setState(_query.clear)),
        );
      }
      return ListView.builder(
        padding: pad,
        itemCount: hits.length + 1,
        itemBuilder: (_, i) => i == 0 ? _Section(hits.length == 1 ? '1 session' : '${hits.length} sessions') : row(hits[i - 1]),
      );
    }

    if (_searching) {
      final projects = <String, int>{};
      for (final s in all) {
        if (s.project.isNotEmpty && !s.chat) projects[s.project] = (projects[s.project] ?? 0) + 1;
      }
      final names = projects.keys.toList()..sort((a, b) => a.toLowerCase().compareTo(b.toLowerCase()));
      return ListView(
        padding: pad,
        children: [
          if (names.isNotEmpty) const _Section('Projects'),
          for (final p in names)
            Pressable(
              radius: 0,
              semanticLabel: '$p, ${projects[p]} ${projects[p] == 1 ? 'session' : 'sessions'}',
              onTap: () => setState(() {
                _query.text = p;
                _focus.unfocus();
              }),
              child: MuRow(icon: Icons.folder_outlined, title: p, trailing: Text('${projects[p]}', style: MuText.tabular)),
            ),
        ],
      );
    }

    final cards = store.needsYou.value;
    final carded = {for (final n in cards) n.sessionId};
    final shown = [for (final s in visibleSessions(all)) if (!carded.contains(s.id)) s];
    final waiting = shown.where(sessionNeedsYou).toList();
    final running = shown.where((s) => !sessionNeedsYou(s) && s.running).toList();
    final rest = nestSessions(shown.where((s) => !sessionNeedsYou(s) && !s.running).toList());
    // A child goes with the session above it, whenever it was last used.
    final groups = <String, List<(SessionSummary, bool)>>{};
    var group = '';
    for (final r in rest) {
      if (!r.$2) group = _when(r.$1);
      (groups[group] ??= []).add(r);
    }
    final archived = [for (final s in all) if (s.archived && !carded.contains(s.id)) s];
    // When the list of cards changes, every card may have moved: see [ApprovalBody.armKey].
    final armKey = cards.map((n) => '${n.sessionId}:${n.approval?.id}').join('|');
    if (all.isEmpty && cards.isEmpty) {
      return ListView(
        padding: pad,
        children: [
          const _StayOffer(),
          const SizedBox(height: MuSpace.x8),
          const MuEmpty(icon: Icons.terminal_rounded, title: 'No sessions yet', text: 'Start one and it runs on your desktop.'),
        ],
      );
    }
    // Built one by one while scrolling: the list can be hundreds of sessions long.
    final rows = <Widget Function()>[
      _StayOffer.new,
      () => Padding(padding: const EdgeInsets.symmetric(horizontal: MuSpace.x3), child: PaceStrip(onTap: () => LimitsScreen.open(context))),
      if (cards.isNotEmpty || waiting.isNotEmpty) () => _Section('Needs you', count: cards.length + waiting.length),
      for (final n in cards) () => wrapRow('needs-${n.sessionId}', _NeedsYouCard(item: n, armKey: armKey)),
      for (final s in waiting) () => row(s),
      if (running.isNotEmpty) () => const _Section('Running'),
      for (final s in running) () => row(s, sayRunning: false),
      for (final name in const ['Pinned', 'Today', 'Yesterday', 'Earlier'])
        if (groups[name] case final list?) ...[
          () => _Section(name),
          for (final (i, (s, child)) in list.indexed) () => row(s, child: child, last: i + 1 == list.length || !list[i + 1].$2),
        ],
      if (archived.isNotEmpty) ...[
        () => Padding(
              padding: const EdgeInsets.only(top: MuSpace.x3),
              child: Pressable(
                onTap: () => setState(() => _showArchived = !_showArchived),
                radius: 0,
                semanticLabel: _showArchived ? 'Hide archived sessions' : 'Show ${archived.length} archived ${archived.length == 1 ? 'session' : 'sessions'}',
                child: Padding(
                  padding: const EdgeInsets.symmetric(horizontal: MuSpace.x4),
                  child: Row(
                    children: [
                      Expanded(child: Text('Archived (${archived.length})', style: MuText.overline)),
                      AnimatedRotation(
                        turns: _showArchived ? 0.5 : 0,
                        duration: MuMotion.d(context, MuMotion.base),
                        curve: MuMotion.out,
                        child: Icon(Icons.expand_more_rounded, size: MuIcon.md, color: MuColors.ink3),
                      ),
                    ],
                  ),
                ),
              ),
            ),
        if (_showArchived)
          for (final s in archived) () => MuEnter(key: ValueKey('archived-${s.id}'), animate: true, child: row(s)),
      ],
    ];
    return ListView.builder(controller: _scroll, padding: pad, itemCount: rows.length, itemBuilder: (_, i) => rows[i]());
  }
}

/// The desktop's list headings. A session without a readable date counts as earlier.
String _when(SessionSummary s) {
  if (s.pinned) return 'Pinned';
  final at = DateTime.tryParse(s.updatedAt)?.toLocal();
  if (at == null) return 'Earlier';
  final now = muNow().toLocal();
  final days = DateTime.utc(now.year, now.month, now.day).difference(DateTime.utc(at.year, at.month, at.day)).inDays;
  return days <= 0 ? 'Today' : (days == 1 ? 'Yesterday' : 'Earlier');
}

/// Asked once after pairing: without the background link nothing can reach a locked phone.
class _StayOffer extends StatefulWidget {
  const _StayOffer();

  @override
  State<_StayOffer> createState() => _StayOfferState();
}

class _StayOfferState extends State<_StayOffer> {
  static const _pref = 'mu_stay_offer';
  late final MuCore _core = CoreScope.of(context);
  bool _show = false;

  @override
  void initState() {
    super.initState();
    final n = _core.notifications;
    if (!n.supported || n.stayConnected.value) return;
    _core.tickets.loadFlag(_pref).then((v) {
      if (mounted) setState(() => _show = v);
    });
  }

  Future<void> _answer(bool on) async {
    setState(() => _show = false);
    await _core.tickets.saveFlag(_pref, false);
    if (on && !await _core.notifications.setStayConnected(true) && mounted) {
      showMuSnack(context, 'Notifications are blocked. Allow them for mu in Android Settings.', error: true);
    }
  }

  @override
  Widget build(BuildContext context) {
    if (!_show) return const SizedBox.shrink();
    return Container(
      margin: const EdgeInsets.symmetric(horizontal: MuSpace.x3, vertical: MuSpace.x2),
      padding: const EdgeInsets.all(MuSpace.x4),
      decoration: muSurface(MuLevel.raised),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Text('Get asked while the phone is locked?', style: MuText.headline),
          const SizedBox(height: MuSpace.x1),
          Text(
            'mu stays connected in the background. Android shows a permanent notification for it.',
            style: MuText.bodySmall,
          ),
          const SizedBox(height: MuSpace.x3),
          Wrap(
            spacing: MuSpace.x2,
            runSpacing: MuSpace.x2,
            children: [
              MuButton(label: 'Stay connected', kind: MuButtonKind.primary, onPressed: () => _answer(true)),
              MuButton(label: 'Not now', kind: MuButtonKind.ghost, onPressed: () => _answer(false)),
            ],
          ),
        ],
      ),
    );
  }
}

class _Section extends StatelessWidget {
  const _Section(this.text, {this.count = 0});
  final String text;
  final int count;

  @override
  Widget build(BuildContext context) => Padding(
        padding: const EdgeInsets.fromLTRB(MuSpace.x4, MuSpace.x4, MuSpace.x4, MuSpace.x1),
        child: Semantics(
          header: true,
          label: count > 0 ? '$text, $count' : text,
          excludeSemantics: true,
          child: Row(
            children: [
              Text(text, style: MuText.overline),
              if (count > 0) ...[const SizedBox(width: MuSpace.x2), CountBadge(count: count)],
            ],
          ),
        ),
      );
}

/// An approval (answered here) or a question (answered in its session, where there is room for it).
class _NeedsYouCard extends StatelessWidget {
  const _NeedsYouCard({required this.item, required this.armKey});
  final NeedsYou item;
  final String armKey;

  @override
  Widget build(BuildContext context) {
    final title = item.title.isEmpty ? 'Untitled session' : item.title;
    void open() => SessionScreen.open(context, item.sessionId);
    final a = item.approval;
    if (a != null) {
      return ApprovalBody(
        key: ValueKey(a.id),
        approval: a,
        sessionId: item.sessionId,
        sessionTitle: title,
        onOpen: open,
        armKey: armKey,
      );
    }
    final items = item.question?.items ?? const <QuestionItem>[];
    return MuCard(
      margin: const EdgeInsets.symmetric(horizontal: MuSpace.x3, vertical: MuSpace.x2),
      header: SessionLink(title: title, onOpen: open),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Text(items.isEmpty ? 'The lead has a question.' : items.first.question, style: MuText.headline, maxLines: 4, overflow: TextOverflow.ellipsis),
          if (items.length > 1)
            Padding(
              padding: const EdgeInsets.only(top: MuSpace.x1),
              child: Text('and ${items.length - 1} more', style: MuText.caption),
            ),
          const SizedBox(height: MuSpace.x3),
          MuButton(label: 'Answer', kind: MuButtonKind.primary, expand: true, onPressed: open),
        ],
      ),
    );
  }
}

/// Tap opens the session, long press shows rename / pin / archive (also in the session's own menu). One that runs or
/// waits stands on its own plate; the quiet ones are a plain list.
class _SessionRow extends StatelessWidget {
  const _SessionRow({required this.s, this.child = false, this.last = true, this.from = '', this.sayRunning = true});
  final SessionSummary s;

  /// Started from the session above it; [last] of them.
  final bool child, last;

  /// The title of the session that started it, when that is not the one above.
  final String from;

  /// False below the heading that says it.
  final bool sayRunning;

  @override
  Widget build(BuildContext context) {
    final waiting = sessionNeedsYou(s);
    final live = waiting || s.running;
    final word = sessionWord(s);
    final shownWord = !waiting && s.running && !sayRunning ? '' : word;
    final at = DateTime.tryParse(s.updatedAt);
    final title = s.title.isEmpty ? 'Untitled session' : s.title;
    final place = sessionPlace(s);
    final where = [if (place.isNotEmpty) place, if (from.isNotEmpty) 'from $from'].join('  ·  ');
    final age = at == null || s.running ? '' : fmtAgo(muNow().difference(at));
    final row = Padding(
      padding: EdgeInsets.fromLTRB(child ? MuSpace.x6 + 30 : (live ? MuSpace.x3 : MuSpace.x6), MuSpace.x3, live ? MuSpace.x3 : MuSpace.x6, MuSpace.x3),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          SessionSign(s),
          const SizedBox(width: MuSpace.x3),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              mainAxisSize: MainAxisSize.min,
              children: [
                Row(
                  children: [
                    Expanded(
                      child: Text(title,
                          style: MuText.headline.copyWith(fontWeight: live ? FontWeight.w600 : FontWeight.w500), maxLines: 1, overflow: TextOverflow.ellipsis),
                    ),
                    if (s.pinned) ...[const SizedBox(width: MuSpace.x2), Icon(Icons.push_pin_rounded, size: MuIcon.sm, color: MuColors.ink3)],
                    if (age.isNotEmpty) ...[const SizedBox(width: MuSpace.x2), Text(age, style: MuText.tabular)],
                  ],
                ),
                const SizedBox(height: 2),
                Text.rich(
                  TextSpan(children: [
                    if (shownWord.isNotEmpty)
                      TextSpan(
                        text: shownWord,
                        style: TextStyle(color: waiting ? MuColors.attention : (s.running ? MuColors.ink1 : MuColors.ok), fontWeight: FontWeight.w500),
                      ),
                    if (where.isNotEmpty) TextSpan(text: shownWord.isEmpty ? where : '  ·  $where'),
                  ]),
                  style: MuText.caption,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                ),
              ],
            ),
          ),
        ],
      ),
    );
    return Pressable(
      radius: live ? MuRadius.lg : 0,
      minSize: const Size(48, 60),
      semanticLabel: [
        title,
        if (word.isNotEmpty) word,
        if (where.isNotEmpty) where,
        if (age.isNotEmpty) age,
        if (s.pinned) 'pinned',
        if (s.archived) 'archived',
      ].join(', '),
      onTap: () => SessionScreen.open(context, s.id),
      onLongPress: () => showSessionActions(context, s),
      child: live
          ? Padding(
              padding: const EdgeInsets.symmetric(horizontal: MuSpace.x3, vertical: MuSpace.x1),
              child: DecoratedBox(decoration: muSurface(MuLevel.raised), child: row),
            )
          : child
              ? BranchLine(last: last, x: MuSpace.x6 + 10, child: row)
              : row,
    );
  }
}

/// Smoothly moves a home-list row to its new place with [kSoftSpring] whenever rows appear, disappear,
/// or reorder, instead of jumping. Scrolls do not trigger movement because position is measured in content space.
@visibleForTesting
class HomeRowMove extends StatefulWidget {
  const HomeRowMove({
    super.key,
    required this.id,
    required this.positions,
    required this.scroll,
    required this.fresh,
    required this.child,
  });

  final String id;
  final Map<String, double> positions;
  final ScrollController scroll;
  final bool fresh;
  final Widget child;

  @override
  State<HomeRowMove> createState() => _HomeRowMoveState();
}

class _HomeRowMoveState extends State<HomeRowMove> with SingleTickerProviderStateMixin {
  late final AnimationController _c = AnimationController.unbounded(vsync: this, value: 0);
  bool _checkQueued = false;

  double? _contentY() {
    final ro = context.findRenderObject();
    if (ro is! RenderBox || !ro.attached || !ro.hasSize) return null;
    final offset = widget.scroll.hasClients ? widget.scroll.offset : 0.0;
    return ro.localToGlobal(Offset.zero).dy + offset;
  }

  void _scheduleCheck({required bool animate}) {
    if (_checkQueued) return;
    _checkQueued = true;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      _checkQueued = false;
      if (!mounted) return;
      final now = _contentY();
      if (now == null) return;
      final prev = widget.positions[widget.id];
      widget.positions[widget.id] = now;
      if (!animate || prev == null) return;
      if (MediaQuery.maybeDisableAnimationsOf(context) == true) return;
      final delta = prev - now;
      if (delta.abs() > 2 && delta.abs() < 600) {
        final start = _c.value + delta;
        _c.animateWith(SpringSimulation(kSoftSpring, start, 0, 0, snapToEnd: true));
      }
    });
  }

  @override
  void initState() {
    super.initState();
    _scheduleCheck(animate: false);
  }

  @override
  void didUpdateWidget(HomeRowMove old) {
    super.didUpdateWidget(old);
    _scheduleCheck(animate: true);
  }

  @override
  void dispose() {
    _c.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return MuEnter(
      animate: widget.fresh,
      spring: true,
      child: AnimatedBuilder(
        animation: _c,
        child: widget.child,
        builder: (_, child) => Transform.translate(offset: Offset(0, _c.value), child: child),
      ),
    );
  }
}
