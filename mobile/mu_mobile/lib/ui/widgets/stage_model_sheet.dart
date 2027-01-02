import 'dart:async';

import '../../protocol/protocol.dart';
import '../../state/session_store.dart';
import '../errors.dart';
import '../format.dart';
import '../material.dart';
import '../motion.dart';
import '../squad_logic.dart';
import '../theme.dart';
import 'common.dart';
import 'pressable.dart';
import 'provider_mark.dart';

/// Bottom sheet to change the model and effort of one stage of the chain (`models` + `set_stage_model`).
/// Everything is disabled with an explanation while a run is active (the desktop refuses it then).
Future<void> showStageModelSheet(
  BuildContext context, {
  required SessionStore store,
  required int stage,
  required StageNode node,
}) {
  return showMuSheet<void>(context, (_) => _StageModelSheet(store: store, stage: stage, node: node));
}

class _StageModelSheet extends StatefulWidget {
  const _StageModelSheet({required this.store, required this.stage, required this.node});
  final SessionStore store;
  final int stage;
  final StageNode node;

  @override
  State<_StageModelSheet> createState() => _StageModelSheetState();
}

class _StageModelSheetState extends State<_StageModelSheet> {
  ModelCatalog? _catalog;
  bool _loading = true;
  bool _saving = false;
  String? _modelId;
  late String _effort = normalizeEffort(widget.node.effort);
  String _error = '';
  final TextEditingController _query = TextEditingController();

  /// The row of the current choice: the list opens with it in view.
  final GlobalKey _current = GlobalKey();

  Timer? _reveal;

  @override
  void dispose() {
    _reveal?.cancel();
    _query.dispose();
    super.dispose();
  }

  /// The session the sheet was opened for (guard id of the change).
  late final String _sid;

  @override
  void initState() {
    super.initState();
    _sid = widget.store.sessionId;
    _load();
  }

  Future<void> _load() async {
    setState(() {
      _catalog = widget.store.modelCatalog.value;
      _loading = _catalog == null;
      _error = '';
    });
    // The list changes when the user adds a provider on the desktop.
    final c = await widget.store.loadModels(force: true);
    if (!mounted) return;
    setState(() {
      _loading = false;
      _catalog = c;
      if (c == null) {
        _error = 'Could not load the model list from the desktop.';
      } else {
        for (final m in c.models) {
          if (_modelId == null && (m.name == widget.node.model || m.id == widget.node.model)) _modelId = m.id;
        }
      }
    });
    // Once the sheet has its full height: before that there is nothing to scroll to.
    _reveal?.cancel();
    _reveal = Timer(const Duration(milliseconds: 300), () {
      final row = _current.currentContext;
      if (row != null && row.mounted && _query.text.isEmpty) {
        Scrollable.ensureVisible(row, duration: MuMotion.d(context, MuMotion.base), curve: MuMotion.out, alignmentPolicy: ScrollPositionAlignmentPolicy.keepVisibleAtEnd);
      }
    });
  }

  Future<void> _save() async {
    final id = _modelId;
    if (id == null || _saving) return;
    setState(() {
      _saving = true;
      _error = '';
    });
    final r = await widget.store.setStageModel(widget.stage, id, _effort, sessionId: _sid);
    if (!r.ok) refreshIfStale(widget.store, r);
    if (!mounted) return;
    if (r.ok) {
      Navigator.of(context).pop();
      showMuSnack(context, 'Stage updated.');
    } else {
      setState(() {
        _saving = false;
        _error = humanError(r);
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final running = widget.store.header.value.running;
    final c = _catalog;
    final role = widget.node.role.isEmpty ? 'Stage ${widget.stage + 1}' : widget.node.role;
    final q = _query.text.trim().toLowerCase();
    bool match(ModelOption m) => q.isEmpty || m.name.toLowerCase().contains(q) || m.id.toLowerCase().contains(q) || _providerName(m.provider).toLowerCase().contains(q);
    // mu Agent is not a provider's model: it stands alone, and only the lead can be it.
    final agents = [for (final m in c?.models ?? const <ModelOption>[]) if (m.provider == 'mu' && widget.stage == 0 && match(m)) m];
    final groups = <String, List<ModelOption>>{};
    for (final m in c?.models ?? const <ModelOption>[]) {
      if (m.provider != 'mu' && match(m)) (groups[m.provider] ??= []).add(m);
    }
    // The maker of what runs now comes first.
    final now = c?.models.where((m) => m.name == widget.node.model || m.id == widget.node.model).firstOrNull?.provider;
    final makers = [if (groups.containsKey(now)) now!, for (final p in groups.keys) if (p != now) p];
    Widget row(ModelOption m, {String about = ''}) => _ModelRow(
          key: m.id == _modelId ? _current : null,
          model: m,
          about: about,
          selected: m.id == _modelId,
          enabled: !running,
          onTap: () => setState(() => _modelId = m.id),
        );
    return MuSheet(
      title: 'Model and effort',
      pinned: Padding(
        padding: const EdgeInsets.fromLTRB(MuSpace.x4, 0, MuSpace.x4, MuSpace.x2),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Text(
              '$role  ·  now ${widget.node.model}${widget.node.effort.isEmpty ? '' : ' · ${widget.node.effort}'}',
              style: MuText.caption,
              textAlign: TextAlign.center,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
            ),
            if (running)
              Padding(
                padding: const EdgeInsets.only(top: MuSpace.x3),
                child: Row(
                  children: [
                    Icon(Icons.lock_outline_rounded, size: MuIcon.sm, color: MuColors.warn),
                    const SizedBox(width: MuSpace.x2),
                    Expanded(child: Text('A run is active. Change it when the run ends.', style: MuText.bodySmall)),
                  ],
                ),
              )
            else if ((c?.models.length ?? 0) > 8)
              Padding(
                padding: const EdgeInsets.only(top: MuSpace.x3),
                child: TextField(
                  controller: _query,
                  style: MuText.body,
                  cursorColor: MuColors.ink1,
                  onChanged: (_) => setState(() {}),
                  textInputAction: TextInputAction.search,
                  decoration: InputDecoration(
                    filled: true,
                    fillColor: MuColors.bg2,
                    hintText: 'Search models',
                    hintStyle: MuText.body.copyWith(color: MuColors.ink3),
                    contentPadding: const EdgeInsets.symmetric(vertical: MuSpace.x3),
                    prefixIcon: Icon(Icons.search_rounded, size: MuIcon.md, color: MuColors.ink3),
                    suffixIcon: _query.text.isEmpty ? null : MuIconButton(icon: Icons.close_rounded, label: 'Clear search', size: MuIcon.md, onPressed: () => setState(_query.clear)),
                    border: OutlineInputBorder(borderRadius: BorderRadius.circular(MuSpace.x6), borderSide: BorderSide.none),
                  ),
                ),
              ),
          ],
        ),
      ),
      footer: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (c != null && c.efforts.isNotEmpty) ...[
            const SectionLabel('Effort'),
            const SizedBox(height: MuSpace.x2),
            MuSegmented<String>(
              options: [for (final e in c.efforts) (e, effortLabel(e))],
              value: _effort,
              spoken: (l) => 'Effort $l${effortLabel(_effort) == l ? ', selected' : ''}',
              onChanged: running ? null : (e) => setState(() => _effort = e),
            ),
            const SizedBox(height: MuSpace.x3),
          ],
          if (_error.isNotEmpty && c != null)
            Padding(
              padding: const EdgeInsets.only(bottom: MuSpace.x3),
              child: Text(_error, style: MuText.bodySmall.copyWith(color: MuColors.danger)),
            ),
          MuButton(
            label: 'Save',
            kind: MuButtonKind.primary,
            expand: true,
            loading: _saving,
            onPressed: (running || _modelId == null || c == null) ? null : _save,
          ),
        ],
      ),
      child: _loading
          ? const Padding(padding: EdgeInsets.all(MuSpace.x8), child: Center(child: CircularProgressIndicator(strokeWidth: 2)))
          : c == null
              ? Padding(
                  padding: const EdgeInsets.all(MuSpace.x4),
                  child: Column(
                    children: [
                      Text(_error, style: MuText.bodySmall, textAlign: TextAlign.center),
                      const SizedBox(height: MuSpace.x2),
                      MuButton(label: 'Retry', onPressed: _load),
                    ],
                  ),
                )
              : Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    for (final m in agents) row(m, about: 'Answers easy things itself and finds the right AI for the rest.'),
                    for (final p in makers) ...[
                      Padding(
                        padding: const EdgeInsets.fromLTRB(MuSpace.x5, MuSpace.x4, MuSpace.x5, MuSpace.x1),
                        child: SectionLabel(_providerName(p)),
                      ),
                      for (final m in groups[p]!) row(m),
                    ],
                    if (agents.isEmpty && groups.isEmpty)
                      Padding(
                        padding: const EdgeInsets.all(MuSpace.x6),
                        child: Text('No model matches.', textAlign: TextAlign.center, style: MuText.bodySmall),
                      ),
                  ],
                ),
    );
  }

  static String _providerName(String p) => switch (providerOf(p)) {
        'claude' => 'Claude',
        'openai' => 'Codex',
        'gemini' => 'Gemini',
        'grok' => 'Grok',
        _ => p == 'local' ? 'On this PC' : (p.isEmpty ? 'Other' : p),
      };
}

class _ModelRow extends StatelessWidget {
  const _ModelRow({super.key, required this.model, required this.about, required this.selected, required this.enabled, required this.onTap});
  final ModelOption model;
  final String about;
  final bool selected, enabled;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final name = model.name.isEmpty ? model.id : model.name;
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: MuSpace.x2),
      child: Pressable(
        radius: MuRadius.md,
        selected: selected,
        semanticLabel: '$name${selected ? ', selected' : ''}',
        onTap: enabled ? onTap : null,
        child: Container(
          width: double.infinity,
          constraints: const BoxConstraints(minHeight: 48),
          padding: const EdgeInsets.symmetric(horizontal: MuSpace.x3, vertical: MuSpace.x2),
          decoration: BoxDecoration(color: selected ? MuColors.bg3 : null, borderRadius: MuRadius.rMd),
          child: Row(
            children: [
              ProviderMark(provider: model.provider, model: model.id, name: model.name, size: MuIcon.md),
              const SizedBox(width: MuSpace.x3),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Text(name, style: selected || about.isNotEmpty ? MuText.headline : MuText.body.copyWith(height: 1.3), maxLines: 1, overflow: TextOverflow.ellipsis),
                    if (about.isNotEmpty) Text(about, style: MuText.caption.copyWith(color: MuColors.ink2)),
                  ],
                ),
              ),
              if (selected) ...[const SizedBox(width: MuSpace.x2), Icon(Icons.check_rounded, size: MuIcon.md, color: MuColors.ink1)],
            ],
          ),
        ),
      ),
    );
  }
}
