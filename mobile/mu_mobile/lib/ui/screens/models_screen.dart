import '../../protocol/protocol.dart';
import '../../state/session_store.dart';
import '../core_scope.dart';
import '../errors.dart';
import '../material.dart';
import '../motion.dart';
import '../theme.dart';
import '../widgets/common.dart';
import '../widgets/connection_banner.dart';
import '../widgets/pressable.dart';
import '../widgets/provider_mark.dart';
import '../widgets/stage_model_sheet.dart';
import '../widgets/top_bar.dart';

/// The models of the shown session: the lead and the stages after it. Tap one to change it between runs.
class ModelsScreen extends StatefulWidget {
  const ModelsScreen({super.key});

  static Future<void> open(BuildContext context) =>
      Navigator.of(context).push(MaterialPageRoute<void>(builder: (_) => const ModelsScreen()));

  @override
  State<ModelsScreen> createState() => _ModelsScreenState();
}

class _ModelsScreenState extends State<ModelsScreen> {
  String _sessionId = '';
  int _seenCount = 0;

  @override
  Widget build(BuildContext context) {
    final store = CoreScope.of(context).store;
    return Scaffold(
      backgroundColor: MuColors.bg0,
      body: SafeArea(
        bottom: false,
        child: Column(
          children: [
            const MuTopBar(title: 'Models', back: true),
            const ConnectionBanner(compact: true),
            Expanded(
              child: ListenableBuilder(
                listenable: Listenable.merge([store.nodes, store.header, store.caps, store.unsupported]),
                builder: (context, _) {
                  final nodes = store.nodes.value;
                  final sid = store.header.value.id;
                  if (_sessionId != sid) {
                    _sessionId = sid;
                    _seenCount = nodes.length;
                  }
                  final animateFrom = _seenCount;
                  if (nodes.length != _seenCount) {
                    WidgetsBinding.instance.addPostFrameCallback((_) {
                      if (mounted && _sessionId == sid) _seenCount = nodes.length;
                    });
                  }
                  return ListView(
                    padding: EdgeInsets.fromLTRB(MuSpace.x3, MuSpace.x2, MuSpace.x3, MuSpace.x6 + MediaQuery.viewPaddingOf(context).bottom),
                    children: [_ChainCard(store: store, nodes: nodes, animateFrom: animateFrom)],
                  );
                },
              ),
            ),
          ],
        ),
      ),
    );
  }
}

class _ChainCard extends StatelessWidget {
  const _ChainCard({required this.store, required this.nodes, required this.animateFrom});
  final SessionStore store;
  final List<StageNode> nodes;
  final int animateFrom;

  @override
  Widget build(BuildContext context) {
    final header = store.header.value;
    final running = header.running;
    final canChange = store.supports('set_stage_model') && store.supports('models') && store.caps.value.models;
    final canAdd = !header.chat &&
        store.caps.value.stages &&
        store.supports('stage_roles') &&
        store.supports('add_stage') &&
        store.supports('models');
    if (nodes.isEmpty) {
      return const Padding(
        padding: EdgeInsets.only(top: MuSpace.x8),
        child: MuEmpty(icon: Icons.tune_rounded, title: 'No models yet', text: 'They show up when the session has a setup.'),
      );
    }
    Widget row(int i) {
      final built = _StageRow(
        node: nodes[i],
        index: i,
        onChange: canChange ? () => showStageModelSheet(context, store: store, stage: i, node: nodes[i]) : null,
        locked: running,
      );
      if (i == 0) return built;
      return MuEnter(
        key: ValueKey('stage-$i-${nodes[i].role}-${nodes[i].model}'),
        animate: i >= animateFrom,
        child: built,
      );
    }

    Widget label(String text) => Padding(padding: const EdgeInsets.fromLTRB(MuSpace.x1, MuSpace.x4, 0, MuSpace.x2), child: SectionLabel(text));
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (!canChange || running)
          Padding(
            padding: const EdgeInsets.fromLTRB(MuSpace.x1, 0, MuSpace.x1, 0),
            child: Row(
              children: [
                Icon(canChange ? Icons.lock_outline_rounded : Icons.info_outline_rounded, size: MuIcon.sm, color: MuColors.ink3),
                const SizedBox(width: MuSpace.x2),
                Expanded(
                  child: Text(canChange ? 'Models can only be changed between runs.' : 'Update mu on the desktop to change models here.', style: MuText.bodySmall),
                ),
              ],
            ),
          ),
        label('Talks to you'),
        MuGroup(children: [row(0)]),
        if (nodes.length > 1 || canAdd) ...[
          label('Helps'),
          if (nodes.length <= 1)
            Padding(
              padding: const EdgeInsets.fromLTRB(MuSpace.x1, 0, MuSpace.x1, MuSpace.x2),
              child: Text('Helpers take on tasks the lead hands off, like coding or reviewing.', style: MuText.bodySmall),
            ),
          MuGroup(
            inset: MuSpace.x4 + 36 + MuSpace.x3,
            children: [
              for (var i = 1; i < nodes.length; i++) row(i),
              if (canAdd)
                _AddStageRow(
                  locked: running,
                  onTap: () => showAddStageSheet(context, store: store),
                ),
            ],
          ),
        ],
      ],
    );
  }
}

class _AddStageRow extends StatelessWidget {
  const _AddStageRow({required this.locked, required this.onTap});
  final bool locked;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    return Pressable(
      radius: 0,
      dimDisabled: false,
      semanticLabel: locked ? 'Add a model. Locked while a run is active.' : 'Add a model',
      onTap: locked ? () => showMuSnack(context, 'Models change between runs') : onTap,
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: MuSpace.x4, vertical: MuSpace.x3),
        child: Row(
          children: [
            Container(
              width: 36,
              height: 36,
              alignment: Alignment.center,
              decoration: BoxDecoration(color: MuColors.bg2, borderRadius: MuRadius.rSm),
              child: Icon(Icons.add_rounded, size: MuIcon.md, color: locked ? MuColors.ink3 : MuColors.ink1),
            ),
            const SizedBox(width: MuSpace.x3),
            Expanded(
              child: Text(
                'Add a model',
                style: MuText.headline.copyWith(color: locked ? MuColors.ink3 : MuColors.ink1),
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
              ),
            ),
            if (!locked) Icon(Icons.chevron_right_rounded, size: MuIcon.md, color: MuColors.ink3),
          ],
        ),
      ),
    );
  }
}

class _StageRow extends StatelessWidget {
  const _StageRow({required this.node, required this.index, required this.onChange, required this.locked});
  final StageNode node;
  final int index;
  final VoidCallback? onChange;
  final bool locked;

  @override
  Widget build(BuildContext context) {
    // When it works and where, as the desktop sets it; the lead always does.
    final detail = [
      switch (node.trigger) {
        '' || 'entry' => '',
        'on delegate' => 'Gets tasks from the lead',
        'auto on diff' => 'Reviews changes',
        final t => '${t[0].toUpperCase()}${t.substring(1)}',
      },
      if (node.sandbox == 'read-only') 'read-only',
    ].where((s) => s.isNotEmpty).join('  ·  ');
    final isMu = node.provider == 'mu';
    final showEffort = !isMu && node.effort.isNotEmpty;
    final label = '${node.role.isEmpty ? 'Stage ${index + 1}' : node.role}: ${node.model}${showEffort ? ', effort ${node.effort}' : ''}${node.leadModel.isEmpty ? '' : ', bigger work: ${node.leadModel}'}';
    final row = Padding(
      padding: const EdgeInsets.symmetric(horizontal: MuSpace.x4, vertical: MuSpace.x3),
      child: Row(
        children: [
          Container(
            width: 36,
            height: 36,
            alignment: Alignment.center,
            decoration: BoxDecoration(color: MuColors.bg2, borderRadius: MuRadius.rSm),
            child: ProviderMark(provider: node.provider, model: node.model, size: MuIcon.md),
          ),
          const SizedBox(width: MuSpace.x3),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(node.role.isEmpty ? 'Stage ${index + 1}' : node.role, style: MuText.caption),
                Text(node.model.isEmpty ? 'No model' : node.model, style: MuText.headline, maxLines: 1, overflow: TextOverflow.ellipsis),
                if (node.leadModel.isNotEmpty) Text('Bigger work: ${node.leadModel}', style: MuText.caption, maxLines: 1, overflow: TextOverflow.ellipsis),
                if (detail.isNotEmpty) Text(detail, style: MuText.caption, maxLines: 1, overflow: TextOverflow.ellipsis),
              ],
            ),
          ),
          const SizedBox(width: MuSpace.x2),
          if (showEffort) Text(node.effort, style: MuText.label.copyWith(color: MuColors.ink2)),
          if (onChange != null && !locked) Icon(Icons.chevron_right_rounded, size: MuIcon.md, color: MuColors.ink3),
        ],
      ),
    );
    if (onChange == null) return Semantics(container: true, label: label, child: row);
    // A locked row stays fully readable; tapping it says why nothing happens.
    return Pressable(
      radius: 0,
      dimDisabled: false,
      semanticLabel: locked ? '$label. Locked while a run is active.' : '$label. ${isMu ? 'Change model.' : 'Change model or effort.'}',
      onTap: locked ? () => showMuSnack(context, 'Models change between runs') : onChange,
      child: row,
    );
  }
}
