import '../../protocol/protocol.dart';
import '../core_scope.dart';
import '../material.dart';
import '../motion.dart';
import '../screens/home_screen.dart' show nestSessions, sessionPlace, visibleSessions;
import '../screens/limits_screen.dart';
import '../screens/new_session_sheet.dart';
import '../screens/session_screen.dart';
import '../screens/settings_screen.dart';
import '../theme.dart';
import 'common.dart';
import 'pressable.dart';
import 'session_actions.dart';

/// The other sessions, one swipe away from any session.
class SessionDrawer extends StatelessWidget {
  const SessionDrawer({super.key, required this.current});
  final String current;

  @override
  Widget build(BuildContext context) {
    final core = CoreScope.of(context);
    final store = core.store;
    void close() => MuDrawer.of(context)?.close();
    return SafeArea(
      right: false,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(MuSpace.x4, MuSpace.x2, MuSpace.x2, MuSpace.x2),
            child: Row(
              children: [
                const MuLogo(size: 24),
                const SizedBox(width: MuSpace.x3),
                Expanded(child: Text('Sessions', style: MuText.title, maxLines: 1, overflow: TextOverflow.ellipsis)),
                MuIconButton(
                  icon: Icons.add_rounded,
                  label: 'New session',
                  color: MuColors.ink1,
                  filled: true,
                  onPressed: core.connection.isConnected
                      ? () {
                          close();
                          // The drawer is gone before the sheet is answered.
                          startNewSession(Navigator.of(context).context, replace: true);
                        }
                      : null,
                ),
              ],
            ),
          ),
          Expanded(
            child: ValueListenableBuilder<List<SessionSummary>>(
              valueListenable: store.sessions,
              builder: (context, all, _) {
                final shown = visibleSessions(all);
                final asking = shown.where(sessionNeedsYou);
                final rows = [for (final s in asking) (s, false), ...nestSessions(shown.where((s) => !sessionNeedsYou(s)).toList())];
                return ListView.builder(
                  padding: const EdgeInsets.symmetric(horizontal: MuSpace.x2),
                  itemCount: rows.length,
                  itemBuilder: (_, i) {
                    final (s, child) = rows[i];
                    return _Row(
                      s,
                      child: child,
                      last: i + 1 == rows.length || !rows[i + 1].$2,
                      here: s.id == current,
                      onTap: () {
                        close();
                        if (s.id != current) SessionScreen.swap(context, s.id);
                      },
                    );
                  },
                );
              },
            ),
          ),
          Container(height: 1, color: MuColors.line),
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: MuSpace.x2, vertical: MuSpace.x1),
            child: Row(
              children: [
                Expanded(
                  child: Padding(
                    padding: const EdgeInsets.only(left: MuSpace.x2),
                    child: Text(core.connection.host, style: MuText.caption, maxLines: 1, overflow: TextOverflow.ellipsis),
                  ),
                ),
                MuIconButton(icon: Icons.speed_rounded, label: 'Usage', onPressed: () => LimitsScreen.open(context)),
                MuIconButton(icon: Icons.settings_outlined, label: 'Settings', onPressed: () => SettingsScreen.open(context)),
              ],
            ),
          ),
        ],
      ),
    );
  }
}

class _Row extends StatelessWidget {
  const _Row(this.s, {required this.child, required this.last, required this.here, required this.onTap});
  final SessionSummary s;
  final bool child, last, here;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final asks = sessionNeedsYou(s);
    final title = s.title.isEmpty ? 'Untitled session' : s.title;
    final place = sessionPlace(s);
    final state = asks ? 'needs you' : sessionWord(s).toLowerCase();
    final row = Container(
      width: double.infinity,
      padding: EdgeInsets.fromLTRB(child ? MuSpace.x3 + 30 : MuSpace.x3, MuSpace.x3, MuSpace.x3, MuSpace.x3),
      decoration: BoxDecoration(color: here ? MuColors.bg2 : null, borderRadius: MuRadius.rLg),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          SessionSign(s),
          const SizedBox(width: MuSpace.x3),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(title, style: MuText.headline.copyWith(fontWeight: here || asks ? FontWeight.w600 : FontWeight.w500), maxLines: 1, overflow: TextOverflow.ellipsis),
                if (place.isNotEmpty) ...[const SizedBox(height: 2), Text(place, style: MuText.caption, maxLines: 1, overflow: TextOverflow.ellipsis)],
              ],
            ),
          ),
        ],
      ),
    );
    return Pressable(
      radius: MuRadius.lg,
      selected: here,
      semanticLabel: [title, if (place.isNotEmpty) place, if (state.isNotEmpty) state].join(', '),
      onTap: onTap,
      child: child ? BranchLine(last: last, x: MuSpace.x3 + 10, child: row) : row,
    );
  }
}
