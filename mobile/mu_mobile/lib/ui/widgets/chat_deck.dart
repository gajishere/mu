import '../core_scope.dart';
import '../material.dart';
import '../theme.dart';
import 'chat_extras.dart';
import 'checklist_card.dart';
import 'queue_strip.dart';

/// What goes on besides the conversation, in one surface above the message box: tasks the lead suggests, then one line
/// with the steps, the check and the waiting messages. The first of those gets the room, the others are a sign and a
/// number; each opens its details in a sheet. Nothing to say, no surface.
class ChatDeck extends StatelessWidget {
  const ChatDeck({super.key, this.queueOnly = false});

  /// While the keyboard is up there is only room for what was just sent.
  final bool queueOnly;

  @override
  Widget build(BuildContext context) {
    final core = CoreScope.of(context);
    final store = core.store;
    return ListenableBuilder(
      listenable: Listenable.merge([store.checklist, store.check, store.held, store.header, store.sideTasks, core.connection]),
      builder: (context, _) {
        final steps = !queueOnly && store.checklist.value.isNotEmpty;
        final check = queueOnly ? null : store.check.value;
        final waiting = waitingMessages(store);
        final tasks = queueOnly ? const <Never>[] : store.sideTasks.value;
        final line = <Widget>[
          if (steps) Expanded(child: StepsLine(store.checklist.value)),
          if (check != null) _room(!steps, CheckLine(check, wide: !steps)),
          if (waiting > 0) _room(!steps && check == null, QueueLine(waiting, wide: !steps && check == null)),
        ];
        if (line.isEmpty && tasks.isEmpty) return const SizedBox.shrink();
        return MuDeckSurface(children: [
          for (final t in tasks) SideTaskRow(t, key: ValueKey(t.id), store: store, online: core.connection.isConnected),
          if (line.isNotEmpty)
            IntrinsicHeight(
              child: Row(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  for (final (i, w) in line.indexed) ...[
                    if (i > 0) Container(width: 1, margin: const EdgeInsets.symmetric(vertical: MuSpace.x3), color: MuColors.lineStrong),
                    w,
                  ],
                ],
              ),
            ),
        ]);
      },
    );
  }

  static Widget _room(bool wide, Widget child) => wide ? Expanded(child: child) : child;
}

class MuDeckSurface extends StatelessWidget {
  const MuDeckSurface({super.key, required this.children});
  final List<Widget> children;

  @override
  Widget build(BuildContext context) => Container(
        margin: const EdgeInsets.fromLTRB(MuSpace.x3, MuSpace.x1, MuSpace.x3, 0),
        decoration: muSurface(MuLevel.raised),
        clipBehavior: Clip.antiAlias,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            for (final (i, c) in children.indexed) ...[if (i > 0) Container(height: 1, color: MuColors.line), c],
          ],
        ),
      );
}
