import '../../protocol/protocol.dart';
import '../core_scope.dart';
import '../errors.dart';
import '../material.dart';
import '../motion.dart';
import '../theme.dart';
import 'common.dart';
import 'live_clock.dart';
import 'pressable.dart';

/// Whether the desktop reports this session as waiting for an approval or an answer.
bool sessionNeedsYou(SessionSummary s) => s.status == 'needs_approval' || s.status == 'needs_input' || s.needsInput;

/// How a session is doing, in words ('' when there is nothing to say).
String sessionWord(SessionSummary s) => switch (s.status) {
      'needs_approval' => 'Needs approval',
      _ when sessionNeedsYou(s) => 'Needs your answer',
      _ when s.running => 'Running',
      'done' => 'Finished',
      _ => '',
    };

/// How a session is doing, as the sign at the start of its row: filled pink-red = needs you, a pulsing dot = runs, a
/// green check = finished. A quiet one shows what kind it is.
class SessionSign extends StatelessWidget {
  const SessionSign(this.s, {super.key});
  final SessionSummary s;

  @override
  Widget build(BuildContext context) {
    final Widget sign;
    if (sessionNeedsYou(s)) {
      sign = Container(
        width: 20,
        height: 20,
        decoration: BoxDecoration(color: MuColors.attention, shape: BoxShape.circle),
        child: Icon(Icons.priority_high_rounded, size: 14, color: MuColors.onAttention),
      );
    } else if (s.running) {
      sign = Container(
        width: 20,
        height: 20,
        alignment: Alignment.center,
        decoration: BoxDecoration(shape: BoxShape.circle, color: MuColors.signalSoft),
        child: PulseDot(color: MuColors.signal),
      );
    } else if (s.status == 'done') {
      sign = Icon(Icons.check_circle_rounded, size: MuIcon.md, color: MuColors.ok);
    } else {
      sign = Icon(
        s.archived
            ? Icons.archive_outlined
            : s.chat
                ? Icons.chat_bubble_outline_rounded
                : switch (s.mode) { 'research' => Icons.travel_explore_rounded, 'plan' => Icons.map_outlined, _ => Icons.terminal_rounded },
        size: MuIcon.md,
        color: MuColors.ink3,
      );
    }
    return ExcludeSemantics(child: SizedBox.square(dimension: 20, child: Center(child: sign)));
  }
}

/// The line from a session down to the ones it started. [last]: no more of them below.
class BranchLine extends StatelessWidget {
  const BranchLine({super.key, required this.last, required this.child, this.x = MuSpace.x4 + 10, this.y = 22});
  final bool last;
  final Widget child;

  /// Where the parent's sign stands, and the middle of this row's own.
  final double x, y;

  @override
  Widget build(BuildContext context) => CustomPaint(painter: _BranchPainter(MuColors.lineStrong, last, x, MediaQuery.textScalerOf(context).scale(y)), child: child);
}

class _BranchPainter extends CustomPainter {
  _BranchPainter(this.color, this.last, this.x, this.y);
  final Color color;
  final bool last;
  final double x, y;

  @override
  void paint(Canvas canvas, Size size) {
    final pen = Paint()
      ..color = color
      ..style = PaintingStyle.stroke
      ..strokeWidth = 1.5;
    // Up to the sign of the row above.
    final top = -y * 1.1;
    if (!last) canvas.drawLine(Offset(x, top), Offset(x, size.height), pen);
    canvas.drawPath(
      Path()
        ..moveTo(x, last ? top : y - 8)
        ..lineTo(x, y - 8)
        ..arcToPoint(Offset(x + 8, y), radius: const Radius.circular(8), clockwise: false)
        ..lineTo(x + 14, y),
      pen,
    );
  }

  @override
  bool shouldRepaint(_BranchPainter old) => old.color != color || old.last != last || old.y != y;
}

/// Runs a command and shows its error, if any. Returns whether it worked.
Future<bool> runAndReport(BuildContext context, Future<Reply> job) async {
  final store = CoreScope.of(context).store;
  final r = await job;
  if (!r.ok) {
    refreshIfStale(store, r);
    if (context.mounted) showMuSnack(context, humanError(r), error: true);
  }
  return r.ok;
}

/// Bottom sheet with rename / pin / archive for one session.
Future<void> showSessionActions(BuildContext context, SessionSummary s) => showMuSheet<void>(
      context,
      (ctx) => MuSheet(
        title: s.title.isEmpty ? 'Untitled session' : s.title,
        child: Column(children: sessionActionRows(context, s, close: () => Navigator.pop(ctx))),
      ),
    );

/// The rows themselves; [context] outlives the sheet, [close] dismisses it.
List<Widget> sessionActionRows(BuildContext context, SessionSummary s, {required VoidCallback close, bool dense = false}) {
  final store = CoreScope.of(context).store;
  return [
    if (store.supports('rename_session'))
      SheetAction(Icons.edit_outlined, 'Rename', () async {
        close();
        // The dialog owns its controller: it is disposed with the dialog's State, after the exit animation.
        final name = await showDialog<String>(context: context, builder: (_) => _RenameDialog(initial: s.title));
        if (name == null || name.trim().isEmpty || name.trim() == s.title || !context.mounted) return;
        await runAndReport(context, store.renameSession(s.id, name));
      }, dense: dense),
    if (store.supports('pin_session'))
      SheetAction(s.pinned ? Icons.push_pin_outlined : Icons.push_pin_rounded, s.pinned ? 'Unpin' : 'Pin to top', () {
        close();
        runAndReport(context, store.pinSession(s.id, !s.pinned));
      }, dense: dense),
    if (store.supports('archive_session'))
      SheetAction(s.archived ? Icons.unarchive_outlined : Icons.archive_outlined, s.archived ? 'Unarchive' : 'Archive', () {
        close();
        runAndReport(context, store.archiveSession(s.id, !s.archived));
      }, dense: dense),
  ];
}

class _RenameDialog extends StatefulWidget {
  const _RenameDialog({required this.initial});
  final String initial;

  @override
  State<_RenameDialog> createState() => _RenameDialogState();
}

class _RenameDialogState extends State<_RenameDialog> {
  late final TextEditingController _ctl = TextEditingController(text: widget.initial);

  @override
  void dispose() {
    _ctl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: const Text('Rename session'),
      content: TextField(
        controller: _ctl,
        autofocus: true,
        maxLength: 80,
        style: MuText.body,
        textInputAction: TextInputAction.done,
        onSubmitted: (v) => Navigator.pop(context, v),
        decoration: const InputDecoration(hintText: 'Session name'),
      ),
      actions: [
        MuButton(label: 'Cancel', kind: MuButtonKind.ghost, onPressed: () => Navigator.pop(context)),
        MuButton(label: 'Rename', kind: MuButtonKind.primary, onPressed: () => Navigator.pop(context, _ctl.text)),
      ],
    );
  }
}

/// One 56 dp row of a bottom sheet.
class SheetAction extends StatelessWidget {
  const SheetAction(this.icon, this.label, this.onTap, {super.key, this.detail = '', this.color, this.dense = false});
  final IconData icon;

  /// Of the icon; ink by default.
  final Color? color;

  /// For menus: a lower, narrower row.
  final bool dense;
  final String label, detail;
  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context) => Pressable(
        onTap: onTap,
        radius: 0,
        minSize: Size(48, dense ? 48 : 56),
        semanticLabel: detail.isEmpty ? label : '$label. $detail',
        child: Padding(
          padding: EdgeInsets.symmetric(horizontal: dense ? MuSpace.x4 : MuSpace.x5, vertical: MuSpace.x2),
          child: Row(
            children: [
              Icon(icon, size: dense ? 20 : 22, color: color ?? MuColors.ink1),
              SizedBox(width: dense ? MuSpace.x3 : MuSpace.x4),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  mainAxisSize: MainAxisSize.min,
                  children: [Text(label, style: MuText.body), if (detail.isNotEmpty) Text(detail, style: MuText.caption)],
                ),
              ),
            ],
          ),
        ),
      );
}
