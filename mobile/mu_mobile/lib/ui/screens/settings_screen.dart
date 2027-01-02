import 'dart:async';

import '../../protocol/protocol.dart';
import '../../state/app_version.dart';
import '../../state/connection_controller.dart';
import '../../state/mu_core.dart';
import '../../state/notification_backend.dart' show NotifPermission;
import '../../state/notification_service.dart' show StayStatus;
import '../../state/session_store.dart';
import '../core_scope.dart';
import '../errors.dart';
import '../material.dart';
import '../theme.dart';
import '../widgets/bypass_strip.dart';
import '../widgets/common.dart';
import '../widgets/forget.dart';
import '../widgets/pressable.dart';
import '../widgets/top_bar.dart';

/// Settings route: background connection and notifications, bypass state, the paired desktop, About.
class SettingsScreen extends StatelessWidget {
  const SettingsScreen({super.key});

  static Future<void> open(BuildContext context) =>
      Navigator.of(context).push(MaterialPageRoute<void>(builder: (_) => const SettingsScreen()));

  @override
  Widget build(BuildContext context) {
    final core = CoreScope.of(context);
    final conn = core.connection;
    final store = core.store;
    final notif = core.notifications;
    return Scaffold(
      backgroundColor: MuColors.bg0,
      body: SafeArea(
        child: Column(
          children: [
            const MuTopBar(title: 'Settings', back: true),
            Expanded(
              child: ListView(
                padding: const EdgeInsets.fromLTRB(MuSpace.x3, 0, MuSpace.x3, MuSpace.x8),
                children: [
                  const _Head('Notifications', first: true),
                  if (notif.supported)
                    ListenableBuilder(
                      listenable: Listenable.merge([notif.stayConnected, notif.permissionState, notif.stayStatus, notif.notifyApprovals, notif.notifyFinished]),
                      builder: (context, _) {
                        final stay = notif.stayConnected.value;
                        final trouble = switch (notif.permissionState.value) {
                          NotifPermission.denied => 'Notifications are blocked. Turn Stay connected on to be asked again.',
                          NotifPermission.permanentlyDenied => 'Notifications are blocked. Allow them for mu in Android Settings.',
                          _ => switch (notif.stayStatus.value) {
                              StayStatus.pausedByAndroid => 'Android paused the link. It resumes when you open mu.',
                              StayStatus.gaveUpOffline => 'Stopped after 30 minutes offline.',
                              _ => '',
                            },
                        };
                        return Column(
                          crossAxisAlignment: CrossAxisAlignment.stretch,
                          children: [
                            MuGroup(children: [
                              SwitchRow(
                                title: 'Stay connected',
                                subtitle: 'Alerts you while the phone is locked.',
                                value: stay,
                                onChanged: (v) async {
                                  final ok = await notif.setStayConnected(v);
                                  if (!ok && v && context.mounted) {
                                    showMuSnack(
                                      context,
                                      notif.permissionDenied.value
                                          ? 'Notifications are blocked. Allow them for mu in Android Settings.'
                                          : 'Could not start the background connection.',
                                      error: true,
                                    );
                                  }
                                },
                              ),
                              SwitchRow(
                                title: 'Approvals and questions',
                                value: notif.notifyApprovals.value,
                                onChanged: (v) async {
                                  await notif.setNotifyApprovals(v);
                                  if (v) await notif.ensurePermission();
                                },
                              ),
                              SwitchRow(
                                title: 'Run finished or failed',
                                value: notif.notifyFinished.value,
                                onChanged: (v) async {
                                  await notif.setNotifyFinished(v);
                                  if (v) await notif.ensurePermission();
                                },
                              ),
                              Pressable(
                                radius: 0,
                                semanticLabel: 'Send test notification',
                                onTap: () async {
                                  final ok = await notif.sendTest();
                                  if (context.mounted) {
                                    showMuSnack(context, ok ? 'Test notification sent.' : 'Could not show it. Check the notification permission.', error: !ok);
                                  }
                                },
                                child: MuRow(title: 'Send test notification', trailing: Icon(Icons.chevron_right_rounded, size: MuIcon.md, color: MuColors.ink3)),
                              ),
                            ]),
                            _Note(
                              trouble.isNotEmpty
                                  ? trouble
                                  : stay
                                      ? 'Android shows a permanent notification. Swiping mu away stops it.'
                                      : 'With Stay connected off, alerts stop soon after you leave mu.',
                              warn: trouble.isNotEmpty,
                            ),
                          ],
                        );
                      },
                    )
                  else
                    const MuGroup(children: [MuRow(title: 'Only in the Android app', icon: Icons.notifications_off_outlined)]),
                  const _Head('Approvals'),
                  ListenableBuilder(
                    listenable: Listenable.merge([store.header, store.caps]),
                    builder: (context, _) => _ApprovalsCard(store: store),
                  ),
                  const _Head('Appearance'),
                  ValueListenableBuilder<Brightness?>(
                    valueListenable: core.appearance,
                    builder: (_, b, __) => MuSegmented<Brightness?>(
                      options: const [(null, 'System'), (Brightness.light, 'Light'), (Brightness.dark, 'Dark')],
                      value: b,
                      spoken: (l) => l,
                      onChanged: core.setAppearance,
                    ),
                  ),
                  const _Head('Desktop'),
                  ListenableBuilder(
                    listenable: Listenable.merge([conn, store.caps]),
                    builder: (context, _) {
                      final caps = store.caps.value;
                      return MuGroup(children: [
                        _Kv('Name', conn.host.isEmpty ? 'Unknown' : conn.host),
                        _Kv('Status', _stateWord(conn.state)),
                        _Kv('This phone', conn.deviceName),
                        _Kv('Protocol', caps.isLegacy ? 'Older desktop' : 'v${caps.proto}'),
                        const _DataUsageRow(),
                        Pressable(
                          radius: 0,
                          semanticLabel: 'Forget this desktop',
                          onTap: () async {
                            final done = await confirmForgetDesktop(context);
                            if (done && context.mounted) Navigator.of(context).maybePop();
                          },
                          child: MuRow(
                            title: 'Forget this desktop',
                            titleColor: MuColors.danger,
                            trailing: Icon(Icons.delete_outline_rounded, size: MuIcon.md, color: MuColors.danger),
                          ),
                        ),
                      ]);
                    },
                  ),
                  const _Head('About'),
                  MuGroup(children: [
                    const _Kv('mu Mobile', 'Version $kAppVersion'),
                    MuRow(icon: Icons.lock_outline_rounded, iconColor: MuColors.ok, title: 'End-to-end encrypted', subtitle: 'Only this phone and your desktop can read it.'),
                  ]),
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }

  static String _stateWord(ConnState s) => switch (s) {
        ConnState.connected => 'Connected',
        ConnState.connecting => 'Connecting',
        ConnState.reconnecting => 'Reconnecting',
        ConnState.offline => 'Offline',
        ConnState.needsRepair => 'Needs re-pairing',
        ConnState.unpaired => 'Not paired',
      };
}

/// "Approvals": the state of the desktop's approvals and, when they are off, a cream button to turn them on.
class _ApprovalsCard extends StatelessWidget {
  const _ApprovalsCard({required this.store});
  final SessionStore store;

  @override
  Widget build(BuildContext context) {
    final off = store.header.value.bypass;
    final Caps caps = store.caps.value;
    final canTurnOn = store.supports('set_bypass');
    final known = caps.bypass || off;
    return MuGroup(
      border: off ? MuColors.dangerLine : null,
      children: [
        Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            MuRow(
              icon: off ? Icons.gpp_maybe_outlined : Icons.verified_user_outlined,
              iconColor: off ? MuColors.danger : MuColors.ok,
              title: known ? (off ? 'Approvals are off' : 'Approvals are on') : 'Approvals status unknown',
              titleColor: off ? MuColors.danger : null,
              subtitle: off
                  ? 'The desktop runs commands without asking you.'
                  : (caps.bypass ? 'The desktop asks before it runs commands.' : 'This desktop does not report it.'),
            ),
            if (off && canTurnOn)
              Padding(
                padding: const EdgeInsets.fromLTRB(MuSpace.x4, MuSpace.x1, MuSpace.x4, MuSpace.x4),
                child: MuButton(label: 'Turn approvals on', kind: MuButtonKind.primary, expand: true, onPressed: () => turnBypassOff(context)),
              ),
          ],
        ),
      ],
    );
  }
}

class _Head extends StatelessWidget {
  const _Head(this.text, {this.first = false});
  final String text;
  final bool first;

  @override
  Widget build(BuildContext context) =>
      Padding(padding: EdgeInsets.fromLTRB(MuSpace.x1, first ? MuSpace.x2 : MuSpace.x6, 0, MuSpace.x2), child: SectionLabel(text));
}

/// The one line below a group: what to know, or ([warn]) what is wrong.
class _Note extends StatelessWidget {
  const _Note(this.text, {required this.warn});
  final String text;
  final bool warn;

  @override
  Widget build(BuildContext context) => Padding(
        padding: const EdgeInsets.fromLTRB(MuSpace.x1, MuSpace.x2, MuSpace.x1, 0),
        child: Semantics(liveRegion: warn, child: Text(text, style: MuText.caption.copyWith(color: warn ? MuColors.warn : null))),
      );
}

/// Shows monthly data usage and refreshes when Settings opens and every 5 s while visible.
class _DataUsageRow extends StatefulWidget {
  const _DataUsageRow();

  @override
  State<_DataUsageRow> createState() => _DataUsageRowState();
}

class _DataUsageRowState extends State<_DataUsageRow> {
  Timer? _timer;
  MuCore? _core;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final core = CoreScope.of(context);
    if (!identical(_core, core)) {
      _core = core;
      core.refreshDataUsage();
      _timer?.cancel();
      _timer = Timer.periodic(const Duration(seconds: 5), (_) => core.refreshDataUsage());
    }
  }

  @override
  void dispose() {
    _timer?.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final core = _core ?? CoreScope.of(context);
    return ValueListenableBuilder<int>(
      valueListenable: core.dataUsedThisMonth,
      builder: (_, bytes, __) => _Kv('Data used this month', MuCore.formatDataUsage(bytes)),
    );
  }
}

/// A fact: its name on the left, its value at the end, or below it when the text is large.
class _Kv extends StatelessWidget {
  const _Kv(this.k, this.v);
  final String k, v;

  @override
  Widget build(BuildContext context) {
    final stacked = MediaQuery.textScalerOf(context).scale(12) > 12 * 1.35;
    final value = Text(
      v,
      style: MuText.bodySmall,
      textAlign: stacked ? TextAlign.start : TextAlign.end,
      maxLines: 2,
      overflow: TextOverflow.ellipsis,
    );
    return Container(
      constraints: const BoxConstraints(minHeight: 48),
      padding: const EdgeInsets.symmetric(horizontal: MuSpace.x4, vertical: MuSpace.x2),
      alignment: Alignment.centerLeft,
      child: stacked
          ? Column(crossAxisAlignment: CrossAxisAlignment.start, children: [Text(k, style: MuText.body), value])
          : LayoutBuilder(
              builder: (context, constraints) => Row(
                children: [
                  Expanded(
                    child: Text(k, style: MuText.body.copyWith(height: 1.3), maxLines: 2, overflow: TextOverflow.ellipsis),
                  ),
                  const SizedBox(width: MuSpace.x4),
                  ConstrainedBox(
                    constraints: BoxConstraints(maxWidth: constraints.maxWidth * 0.55),
                    child: value,
                  ),
                ],
              ),
            ),
    );
  }
}
