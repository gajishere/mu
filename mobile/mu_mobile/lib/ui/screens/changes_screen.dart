import 'dart:async';
import 'dart:math' as math;

import '../../protocol/protocol.dart';
import '../../state/session_store.dart';
import '../core_scope.dart';
import '../errors.dart';
import '../material.dart';
import '../theme.dart';
import '../widgets/common.dart';
import '../widgets/pressable.dart';
import '../widgets/session_actions.dart';
import '../widgets/tab_gate.dart';
import 'diff_screen.dart';

/// Changes tab: the uncommitted files of the session's folder; tap one to read its diff. The list reloads when the
/// desktop reports different totals. An older desktop only sends the totals and the top files.
class ChangesScreen extends StatefulWidget {
  const ChangesScreen({super.key});

  @override
  State<ChangesScreen> createState() => _ChangesScreenState();
}

class _ChangesScreenState extends State<ChangesScreen> {
  late final SessionStore _store = CoreScope.of(context).store;
  String _sid = '';
  DiffSummary? _loadedFor;
  List<DiffFile>? _files;
  String? _error;
  bool _loading = false;

  Future<void> _load() async {
    if (_loading) return;
    final sid = _store.sessionId;
    _loadedFor = _store.diff.value;
    setState(() {
      _loading = true;
      if (sid != _sid) _files = null;
      _sid = sid;
    });
    final r = await _store.diffFiles(sid);
    if (!mounted) return;
    setState(() {
      _loading = false;
      _error = r.ok ? null : humanError(r);
      if (r.ok) _files = [for (final f in mapsOf(r.data['files'])) DiffFile.parse(f)];
    });
  }

  @override
  Widget build(BuildContext context) {
    final conn = CoreScope.of(context).connection;
    return GatedBuilder(
      listenable: Listenable.merge([_store.diff, _store.caps, _store.activeId, _store.actions, conn]),
      builder: (context) {
        final sum = _store.diff.value;
        final readable = _store.caps.value.diffs;
        final stale = _store.sessionId != _sid || sum != _loadedFor;
        if (readable && conn.isConnected && TabActive.of(context) && stale && !_loading) {
          WidgetsBinding.instance.addPostFrameCallback((_) {
            if (mounted) unawaited(_load());
          });
        }
        final files = readable ? _files : sum?.top;
        if (files == null) {
          if (_error != null) return _center(_error!, action: _load);
          if (readable && !conn.isConnected) return _center('The changes load when the desktop is back.');
          if (!readable) return _center('This session has no folder with changes to show.');
          return const Center(child: CircularProgressIndicator(strokeWidth: 2));
        }
        final most = files.fold(1, (m, f) => math.max(m, f.added + f.removed));
        final body = files.isEmpty
            ? const MuEmpty(icon: Icons.difference_outlined, title: 'No uncommitted changes', text: 'Files show up here as soon as they change.')
            : ListView.builder(
                padding: EdgeInsets.only(bottom: MuSpace.x6 + MediaQuery.viewPaddingOf(context).bottom),
                itemCount: files.length + 2,
                itemBuilder: (_, i) => i == 0
                    ? _head(files, sum, conn.isConnected)
                    : i <= files.length
                        ? _FileRow(files[i - 1], most: most, onTap: readable ? () => DiffScreen.open(context, _sid, files[i - 1]) : null)
                        : readable
                            ? const SizedBox.shrink()
                            : Padding(
                                padding: const EdgeInsets.all(MuSpace.x4),
                                child: Text('Update mu on the desktop to read the changes here.', style: MuText.caption),
                              ),
              );
        if (!readable) return body;
        return RefreshIndicator(
          color: MuColors.ink1,
          backgroundColor: MuColors.bg2,
          onRefresh: _load,
          child: files.isEmpty ? CustomScrollView(slivers: [SliverFillRemaining(child: body)]) : body,
        );
      },
    );
  }

  /// How much changed in all, and the review button.
  Widget _head(List<DiffFile> files, DiffSummary? sum, bool online) {
    final all = DiffFile(added: files.fold(0, (n, f) => n + f.added), removed: files.fold(0, (n, f) => n + f.removed));
    return Padding(
      padding: const EdgeInsets.fromLTRB(MuSpace.x4, MuSpace.x2, MuSpace.x3, MuSpace.x2),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          ConstrainedBox(
            constraints: const BoxConstraints(minHeight: 48),
            child: Row(
              children: [
                Flexible(child: Text(_total(files, sum), style: MuText.headline)),
                const SizedBox(width: MuSpace.x3),
                DiffCounts(all),
                const Spacer(),
                if (_store.actions.value.review)
                  MuButton(
                    label: 'Review',
                    icon: Icons.rate_review_outlined,
                    semanticLabel: 'Review the changes on the desktop',
                    onPressed: online ? () => runAndReport(context, _store.runAction('review')) : null,
                  ),
              ],
            ),
          ),
          if (_error != null) Text(_error!, style: MuText.caption.copyWith(color: MuColors.danger)),
        ],
      ),
    );
  }

  static String _total(List<DiffFile> files, DiffSummary? sum) {
    final n = sum != null && sum.files > files.length ? sum.files : files.length;
    return n == 1 ? '1 file changed' : '$n files changed';
  }

  Widget _center(String text, {VoidCallback? action}) =>
      MuEmpty(icon: Icons.difference_outlined, title: text, action: action == null ? null : ('Try again', action));
}

/// File name first (that is what one looks for), its folder below, then the added / removed counts.
class _FileRow extends StatelessWidget {
  const _FileRow(this.f, {required this.most, required this.onTap});
  final DiffFile f;

  /// Lines changed in the file that changed most: its bar is full.
  final int most;
  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context) {
    final cut = f.path.lastIndexOf('/');
    final name = f.path.substring(cut + 1), folder = cut < 0 ? '' : f.path.substring(0, cut);
    return Pressable(
      radius: 0,
      dimDisabled: false,
      minSize: const Size(48, 60),
      semanticLabel: '$name${folder.isEmpty ? '' : ' in $folder'}, ${f.binary ? 'binary file' : '${f.added} added, ${f.removed} removed'}',
      onTap: onTap,
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: MuSpace.x4, vertical: MuSpace.x2),
        child: Row(
          children: [
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                mainAxisSize: MainAxisSize.min,
                children: [
                  Text(name, style: MuText.headline, maxLines: 1, overflow: TextOverflow.ellipsis),
                  if (folder.isNotEmpty) Text(folder, style: MuText.caption, maxLines: 1, overflow: TextOverflow.ellipsis),
                ],
              ),
            ),
            const SizedBox(width: MuSpace.x3),
            Column(
              crossAxisAlignment: CrossAxisAlignment.end,
              children: [
                DiffCounts(f),
                if (!f.binary && f.added + f.removed > 0) ...[const SizedBox(height: 6), _DiffBar(f, most)],
              ],
            ),
            if (onTap != null) ...[const SizedBox(width: MuSpace.x1), Icon(Icons.chevron_right_rounded, size: MuIcon.md, color: MuColors.ink3)],
          ],
        ),
      ),
    );
  }
}

/// How big the change is next to the other files, green and rose in proportion.
class _DiffBar extends StatelessWidget {
  const _DiffBar(this.f, this.most);
  final DiffFile f;
  final int most;
  static const double _full = 56;

  @override
  Widget build(BuildContext context) => Container(
        width: _full,
        height: 4,
        decoration: BoxDecoration(color: MuColors.bg3, borderRadius: BorderRadius.circular(2)),
        clipBehavior: Clip.antiAlias,
        alignment: Alignment.centerRight,
        child: SizedBox(
          width: math.max(4, _full * (f.added + f.removed) / most),
          child: Row(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              if (f.added > 0) Expanded(flex: f.added, child: ColoredBox(color: MuColors.added)),
              if (f.removed > 0) Expanded(flex: f.removed, child: ColoredBox(color: MuColors.danger)),
            ],
          ),
        ),
      );
}

/// `+12 −3`, or "binary".
class DiffCounts extends StatelessWidget {
  const DiffCounts(this.f, {super.key});
  final DiffFile f;

  @override
  Widget build(BuildContext context) {
    if (f.binary) return Text('binary', style: MuText.tabular);
    return Text.rich(
      TextSpan(children: [
        if (f.added > 0) TextSpan(text: '+${f.added}', style: TextStyle(color: MuColors.added)),
        if (f.added > 0 && f.removed > 0) const TextSpan(text: '  '),
        if (f.removed > 0) TextSpan(text: '\u2212${f.removed}', style: TextStyle(color: MuColors.danger)),
      ]),
      style: MuText.tabular,
    );
  }
}
