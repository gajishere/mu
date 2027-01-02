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

/// Bottom sheet to change the model and effort of one stage of the chain (`models` + `set_stage_model`),
/// or remove a helper stage (`remove_stage`).
/// Everything is disabled with an explanation while a run is active (the desktop refuses it then).
Future<void> showStageModelSheet(
  BuildContext context, {
  required SessionStore store,
  required int stage,
  required StageNode node,
}) {
  return showMuSheet<void>(context, (_) => _StageModelSheet(store: store, stage: stage, node: node));
}

/// Two-step tall sheet to add a helper stage (`stage_roles` -> model & effort -> `add_stage`).
Future<void> showAddStageSheet(
  BuildContext context, {
  required SessionStore store,
}) {
  return showMuSheet<void>(context, (_) => _AddStageSheet(store: store));
}

/// Display title for a provider group in the model picker: uses the desktop's `provider_name` when present,
/// falling back to known names for older desktops.
String modelProviderTitle(String provider, Iterable<ModelOption> items) {
  for (final m in items) {
    if (m.providerName.isNotEmpty) return m.providerName;
  }
  return switch (providerOf(provider)) {
    'claude' => 'Claude',
    'openai' => 'Codex',
    'gemini' => 'Gemini',
    'grok' => 'Grok',
    _ => switch (provider.toLowerCase()) {
        'local' => 'On this PC',
        'opencode' => 'OpenCode',
        '' => 'Other',
        _ => provider,
      },
  };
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

  bool get _selectedIsMu {
    final id = _modelId;
    if (id == null) return widget.node.provider == 'mu';
    final c = _catalog;
    if (c != null) {
      for (final m in c.models) {
        if (m.id == id) return m.provider == 'mu';
      }
    }
    return id == 'mu-agent';
  }

  String get _existingEffortForMu {
    final e = normalizeEffort(widget.node.effort);
    return e.isEmpty ? 'medium' : e;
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
        if (_effort.isEmpty && c.efforts.isNotEmpty) {
          _effort = c.efforts.contains('medium') ? 'medium' : c.efforts.first;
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
    final effortToSend = _selectedIsMu ? _existingEffortForMu : _effort;
    final r = await widget.store.setStageModel(widget.stage, id, effortToSend, sessionId: _sid);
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

  Future<void> _remove() async {
    if (_saving) return;
    final role = widget.node.role.isEmpty ? 'Stage ${widget.stage + 1}' : widget.node.role;
    final ok = await confirmDialog(
      context,
      title: 'Remove $role?',
      message: 'This removes $role from this session.',
      confirmLabel: 'Remove',
      destructive: true,
    );
    if (!ok || !mounted) return;
    setState(() {
      _saving = true;
      _error = '';
    });
    final r = await widget.store.removeStage(widget.stage, widget.node.role, sessionId: _sid);
    if (!r.ok) refreshIfStale(widget.store, r);
    if (!mounted) return;
    if (r.ok) {
      Navigator.of(context).pop();
      showMuSnack(context, '$role removed.');
    } else {
      setState(() {
        _saving = false;
        _error = humanError(r);
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: Listenable.merge([widget.store.header, widget.store.caps, widget.store.unsupported]),
      builder: (context, _) {
        final running = widget.store.header.value.running;
        final canRemove = widget.stage > 0 && widget.store.caps.value.stages && widget.store.supports('remove_stage');
        final c = _catalog;
        final role = widget.node.role.isEmpty ? 'Stage ${widget.stage + 1}' : widget.node.role;
        final currentProvider = c?.models.where((m) => m.name == widget.node.model || m.id == widget.node.model).firstOrNull?.provider;
        final nodeIsMu = widget.node.provider == 'mu';
        final selectedIsMu = _selectedIsMu;
        return MuSheet(
          title: selectedIsMu ? 'Model' : 'Model and effort',
          pinned: Padding(
            padding: const EdgeInsets.fromLTRB(MuSpace.x4, 0, MuSpace.x4, MuSpace.x2),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                Text(
                  '$role  ·  now ${widget.node.model}${nodeIsMu || widget.node.effort.isEmpty ? '' : ' · ${widget.node.effort}'}',
                  style: MuText.caption,
                  textAlign: TextAlign.center,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                ),
                if (running)
                  const _RunningLockRow()
                else if ((c?.models.length ?? 0) > 8)
                  _ModelSearchField(controller: _query, onChanged: () => setState(() {})),
              ],
            ),
          ),
          footer: _ModelPickerFooter(
            catalog: c,
            effort: _effort,
            showEffort: !selectedIsMu,
            running: running,
            saving: _saving,
            error: _error,
            primaryLabel: 'Save',
            canSubmit: _modelId != null,
            onEffortChanged: (e) => setState(() => _effort = e),
            onSubmit: _save,
            onRemove: canRemove ? _remove : null,
          ),
          child: _ModelPickerBody(
            loading: _loading,
            catalog: c,
            error: _error,
            query: _query.text,
            selectedId: _modelId,
            currentKey: _current,
            firstProvider: currentProvider,
            allowMuAgent: widget.stage == 0,
            running: running,
            onRetry: _load,
            onSelect: (id) => setState(() => _modelId = id),
          ),
        );
      },
    );
  }
}

enum _AddStep { role, model }

class _AddStageSheet extends StatefulWidget {
  const _AddStageSheet({required this.store});
  final SessionStore store;

  @override
  State<_AddStageSheet> createState() => _AddStageSheetState();
}

class _AddStageSheetState extends State<_AddStageSheet> {
  _AddStep _step = _AddStep.role;
  List<StageRole>? _roles;
  ModelCatalog? _catalog;
  bool _loadingRoles = true;
  bool _loadingModels = true;
  bool _saving = false;
  StageRole? _role;
  String? _modelId;
  String _effort = 'medium';
  String _rolesError = '';
  String _modelsError = '';
  String _submitError = '';
  final TextEditingController _query = TextEditingController();
  late final String _sid;

  @override
  void initState() {
    super.initState();
    _sid = widget.store.sessionId;
    _loadRoles();
    _loadModels();
  }

  @override
  void dispose() {
    _query.dispose();
    super.dispose();
  }

  Future<void> _loadRoles() async {
    setState(() {
      _loadingRoles = _roles == null;
      _rolesError = '';
    });
    final roles = await widget.store.loadStageRoles(force: true);
    if (!mounted) return;
    setState(() {
      _loadingRoles = false;
      _roles = roles;
      if (roles == null) _rolesError = 'Could not load roles from the desktop.';
    });
  }

  Future<void> _loadModels() async {
    setState(() {
      _catalog = widget.store.modelCatalog.value;
      _loadingModels = _catalog == null;
      _modelsError = '';
    });
    final c = await widget.store.loadModels(force: true);
    if (!mounted) return;
    setState(() {
      _loadingModels = false;
      _catalog = c;
      if (c == null) {
        _modelsError = 'Could not load the model list from the desktop.';
      } else {
        if (c.efforts.isNotEmpty && !c.efforts.contains(_effort)) {
          _effort = c.efforts.contains('medium') ? 'medium' : c.efforts.first;
        }
      }
    });
  }

  Future<void> _add() async {
    final role = _role;
    final id = _modelId;
    if (role == null || id == null || _saving) return;
    setState(() {
      _saving = true;
      _submitError = '';
    });
    final r = await widget.store.addStage(role.id, id, _effort, sessionId: _sid);
    if (!r.ok) refreshIfStale(widget.store, r);
    if (!mounted) return;
    if (r.ok) {
      Navigator.of(context).pop();
      showMuSnack(context, '${role.name} added.');
    } else {
      setState(() {
        _saving = false;
        _submitError = humanError(r);
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    return PopScope(
      canPop: _step == _AddStep.role,
      onPopInvokedWithResult: (didPop, _) {
        if (didPop || _saving || _step != _AddStep.model) return;
        setState(() {
          _step = _AddStep.role;
          _submitError = '';
        });
      },
      child: ListenableBuilder(
        listenable: widget.store.header,
        builder: (context, _) {
          final running = widget.store.header.value.running;
          if (_step == _AddStep.role) {
            return MuTallSheet(
              title: 'What should it do?',
              slivers: [
                if (running)
                  const SliverPadding(
                    padding: EdgeInsets.fromLTRB(MuSpace.x4, 0, MuSpace.x4, MuSpace.x2),
                    sliver: SliverToBoxAdapter(child: _RunningLockRow()),
                  ),
                SliverToBoxAdapter(child: _buildRoleStep(running)),
              ],
            );
          }
          final role = _role!;
          final c = _catalog;
          return MuSheet(
            title: 'Model and effort',
            onClose: () => Navigator.of(context).pop(),
            pinned: Padding(
              padding: const EdgeInsets.fromLTRB(MuSpace.x4, 0, MuSpace.x4, MuSpace.x2),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  Row(
                    children: [
                      Pressable(
                        radius: MuRadius.md,
                        semanticLabel: 'Back to roles',
                        onTap: _saving
                            ? null
                            : () => setState(() {
                                  _step = _AddStep.role;
                                  _submitError = '';
                                }),
                        child: Padding(
                          padding: const EdgeInsets.symmetric(horizontal: MuSpace.x2, vertical: MuSpace.x2),
                          child: Row(
                            mainAxisSize: MainAxisSize.min,
                            children: [
                              Icon(Icons.arrow_back_rounded, size: MuIcon.sm, color: MuColors.ink2),
                              const SizedBox(width: MuSpace.x1),
                              Text('Back', style: MuText.label.copyWith(color: MuColors.ink2)),
                            ],
                          ),
                        ),
                      ),
                      const SizedBox(width: MuSpace.x2),
                      Expanded(
                        child: Text(
                          role.name,
                          style: MuText.caption,
                          textAlign: TextAlign.end,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                        ),
                      ),
                    ],
                  ),
                  if (running)
                    const _RunningLockRow()
                  else if ((c?.models.length ?? 0) > 8)
                    _ModelSearchField(controller: _query, onChanged: () => setState(() {})),
                ],
              ),
            ),
            footer: _ModelPickerFooter(
              catalog: c,
              effort: _effort,
              running: running,
              saving: _saving,
              error: _submitError,
              primaryLabel: 'Add ${role.name}',
              canSubmit: _modelId != null,
              onEffortChanged: (e) => setState(() => _effort = e),
              onSubmit: _add,
            ),
            child: _ModelPickerBody(
              loading: _loadingModels,
              catalog: c,
              error: _modelsError,
              query: _query.text,
              selectedId: _modelId,
              allowMuAgent: false,
              running: running,
              onRetry: _loadModels,
              onSelect: (id) => setState(() => _modelId = id),
            ),
          );
        },
      ),
    );
  }

  Widget _buildRoleStep(bool running) {
    if (_loadingRoles) {
      return const Padding(padding: EdgeInsets.all(MuSpace.x8), child: Center(child: CircularProgressIndicator(strokeWidth: 2)));
    }
    final roles = _roles;
    if (roles == null) {
      return Padding(
        padding: const EdgeInsets.all(MuSpace.x4),
        child: Column(
          children: [
            Text(_rolesError, style: MuText.bodySmall, textAlign: TextAlign.center),
            const SizedBox(height: MuSpace.x2),
            MuButton(label: 'Retry', onPressed: _loadRoles),
          ],
        ),
      );
    }
    final groups = <String, List<StageRole>>{};
    for (final r in roles) {
      final cat = r.category.isEmpty ? 'Other' : r.category;
      (groups[cat] ??= []).add(r);
    }
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: MuSpace.x3),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          for (final entry in groups.entries) ...[
            Padding(
              padding: const EdgeInsets.fromLTRB(MuSpace.x1, MuSpace.x4, MuSpace.x1, MuSpace.x2),
              child: SectionLabel(entry.key),
            ),
            MuGroup(
              children: [
                for (final r in entry.value)
                  _RoleRow(
                    role: r,
                    selected: _role?.id == r.id,
                    enabled: !running,
                    onTap: () => setState(() {
                      _role = r;
                      _submitError = '';
                      _step = _AddStep.model;
                    }),
                  ),
              ],
            ),
          ],
        ],
      ),
    );
  }
}

class _RoleRow extends StatelessWidget {
  const _RoleRow({required this.role, required this.selected, required this.enabled, required this.onTap});
  final StageRole role;
  final bool selected, enabled;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    return Pressable(
      radius: 0,
      selected: selected,
      semanticLabel: '${role.name}${role.about.isEmpty ? '' : '. ${role.about}'}${selected ? ', selected' : ''}',
      onTap: enabled ? onTap : null,
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: MuSpace.x4, vertical: MuSpace.x3),
        child: Row(
          children: [
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(role.name, style: MuText.headline, maxLines: 1, overflow: TextOverflow.ellipsis),
                  if (role.about.isNotEmpty) ...[
                    const SizedBox(height: 2),
                    Text(role.about, style: MuText.caption.copyWith(color: MuColors.ink2)),
                  ],
                ],
              ),
            ),
            const SizedBox(width: MuSpace.x2),
            if (selected) Icon(Icons.check_rounded, size: MuIcon.md, color: MuColors.ink1),
            Icon(Icons.chevron_right_rounded, size: MuIcon.md, color: MuColors.ink3),
          ],
        ),
      ),
    );
  }
}

class _RunningLockRow extends StatelessWidget {
  const _RunningLockRow();

  @override
  Widget build(BuildContext context) => Padding(
        padding: const EdgeInsets.only(top: MuSpace.x3),
        child: Row(
          children: [
            Icon(Icons.lock_outline_rounded, size: MuIcon.sm, color: MuColors.warn),
            const SizedBox(width: MuSpace.x2),
            Expanded(child: Text('A run is active. Change it when the run ends.', style: MuText.bodySmall)),
          ],
        ),
      );
}

class _ModelSearchField extends StatelessWidget {
  const _ModelSearchField({required this.controller, required this.onChanged});
  final TextEditingController controller;
  final VoidCallback onChanged;

  @override
  Widget build(BuildContext context) => Padding(
        padding: const EdgeInsets.only(top: MuSpace.x3),
        child: TextField(
          controller: controller,
          style: MuText.body,
          cursorColor: MuColors.ink1,
          onChanged: (_) => onChanged(),
          textInputAction: TextInputAction.search,
          decoration: InputDecoration(
            filled: true,
            fillColor: MuColors.bg2,
            hintText: 'Search models',
            hintStyle: MuText.body.copyWith(color: MuColors.ink3),
            contentPadding: const EdgeInsets.symmetric(vertical: MuSpace.x3),
            prefixIcon: Icon(Icons.search_rounded, size: MuIcon.md, color: MuColors.ink3),
            suffixIcon: controller.text.isEmpty
                ? null
                : MuIconButton(
                    icon: Icons.close_rounded,
                    label: 'Clear search',
                    size: MuIcon.md,
                    onPressed: () {
                      controller.clear();
                      onChanged();
                    },
                  ),
            border: OutlineInputBorder(borderRadius: BorderRadius.circular(MuSpace.x6), borderSide: BorderSide.none),
          ),
        ),
      );
}

class _ModelPickerBody extends StatelessWidget {
  const _ModelPickerBody({
    required this.loading,
    required this.catalog,
    required this.error,
    required this.query,
    required this.selectedId,
    required this.allowMuAgent,
    required this.running,
    required this.onRetry,
    required this.onSelect,
    this.currentKey,
    this.firstProvider,
  });

  final bool loading, allowMuAgent, running;
  final ModelCatalog? catalog;
  final String error, query;
  final String? selectedId, firstProvider;
  final GlobalKey? currentKey;
  final VoidCallback onRetry;
  final ValueChanged<String> onSelect;

  @override
  Widget build(BuildContext context) {
    if (loading) {
      return const Padding(padding: EdgeInsets.all(MuSpace.x8), child: Center(child: CircularProgressIndicator(strokeWidth: 2)));
    }
    final c = catalog;
    if (c == null) {
      return Padding(
        padding: const EdgeInsets.all(MuSpace.x4),
        child: Column(
          children: [
            Text(error, style: MuText.bodySmall, textAlign: TextAlign.center),
            const SizedBox(height: MuSpace.x2),
            MuButton(label: 'Retry', onPressed: onRetry),
          ],
        ),
      );
    }
    final q = query.trim().toLowerCase();
    bool match(ModelOption m) =>
        q.isEmpty ||
        m.name.toLowerCase().contains(q) ||
        m.id.toLowerCase().contains(q) ||
        modelProviderTitle(m.provider, [m]).toLowerCase().contains(q);
    final agents = [for (final m in c.models) if (m.provider == 'mu' && allowMuAgent && match(m)) m];
    final groups = <String, List<ModelOption>>{};
    for (final m in c.models) {
      if (m.provider != 'mu' && match(m)) (groups[m.provider] ??= []).add(m);
    }
    final makers = [if (groups.containsKey(firstProvider)) firstProvider!, for (final p in groups.keys) if (p != firstProvider) p];
    Widget row(ModelOption m, {String about = ''}) => _ModelRow(
          key: m.id == selectedId ? currentKey : null,
          model: m,
          about: about,
          selected: m.id == selectedId,
          enabled: !running,
          onTap: () => onSelect(m.id),
        );
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        for (final m in agents) row(m, about: 'Answers easy things itself and finds the right AI for the rest.'),
        for (final p in makers) ...[
          Padding(
            padding: const EdgeInsets.fromLTRB(MuSpace.x5, MuSpace.x4, MuSpace.x5, MuSpace.x1),
            child: SectionLabel(modelProviderTitle(p, groups[p]!)),
          ),
          for (final m in groups[p]!) row(m),
        ],
        if (agents.isEmpty && groups.isEmpty)
          Padding(
            padding: const EdgeInsets.all(MuSpace.x6),
            child: Text('No model matches.', textAlign: TextAlign.center, style: MuText.bodySmall),
          ),
      ],
    );
  }
}

class _ModelPickerFooter extends StatelessWidget {
  const _ModelPickerFooter({
    required this.catalog,
    required this.effort,
    required this.running,
    required this.saving,
    required this.error,
    required this.primaryLabel,
    required this.canSubmit,
    required this.onEffortChanged,
    required this.onSubmit,
    this.showEffort = true,
    this.onRemove,
  });

  final ModelCatalog? catalog;
  final String effort, error, primaryLabel;
  final bool running, saving, canSubmit, showEffort;
  final ValueChanged<String> onEffortChanged;
  final VoidCallback onSubmit;
  final VoidCallback? onRemove;

  @override
  Widget build(BuildContext context) {
    final c = catalog;
    final hasEffort = showEffort && c != null && c.efforts.isNotEmpty;
    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        MuSize(
          duration: MuMotion.d(context, MuMotion.base),
          curve: kSettle,
          alignment: Alignment.topCenter,
          child: hasEffort
              ? Column(
                  mainAxisSize: MainAxisSize.min,
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    const SectionLabel('Effort'),
                    const SizedBox(height: MuSpace.x2),
                    MuSegmented<String>(
                      options: [for (final e in c.efforts) (e, effortLabel(e))],
                      value: effort,
                      spoken: (l) => 'Effort $l${effortLabel(effort) == l ? ', selected' : ''}',
                      onChanged: running ? null : onEffortChanged,
                    ),
                    const SizedBox(height: MuSpace.x3),
                  ],
                )
              : const SizedBox(width: double.infinity),
        ),
        if (error.isNotEmpty && c != null)
          Padding(
            padding: const EdgeInsets.only(bottom: MuSpace.x3),
            child: Text(error, style: MuText.bodySmall.copyWith(color: MuColors.danger)),
          ),
        MuButton(
          label: primaryLabel,
          kind: MuButtonKind.primary,
          expand: true,
          loading: saving,
          onPressed: (running || !canSubmit || c == null) ? null : onSubmit,
        ),
        if (onRemove != null) ...[
          const SizedBox(height: MuSpace.x2),
          MuButton(
            label: 'Remove',
            kind: MuButtonKind.ghost,
            expand: true,
            onPressed: (running || saving) ? null : onRemove,
          ),
        ],
      ],
    );
  }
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
