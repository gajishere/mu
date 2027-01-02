import '../../protocol/protocol.dart';
import '../core_scope.dart';
import '../material.dart';
import '../squad_logic.dart';
import '../theme.dart';
import '../widgets/chat_extras.dart';
import '../widgets/common.dart';
import '../widgets/connection_banner.dart';
import '../widgets/provider_mark.dart';
import '../widgets/top_bar.dart';

/// How much of each provider's allowance is used. It covers the whole desktop, not one session.
class LimitsScreen extends StatelessWidget {
  const LimitsScreen({super.key});

  static Future<void> open(BuildContext context) =>
      Navigator.of(context).push(MaterialPageRoute<void>(builder: (_) => const LimitsScreen()));

  @override
  Widget build(BuildContext context) {
    final store = CoreScope.of(context).store;
    return Scaffold(
      backgroundColor: MuColors.bg0,
      body: SafeArea(
        bottom: false,
        child: Column(
          children: [
            const MuTopBar(title: 'Usage', back: true),
            const ConnectionBanner(compact: true),
            Expanded(
              child: ListenableBuilder(
                listenable: store.quotas,
                builder: (context, _) {
                  final q = store.quotas.value;
                  final all = [
                    ('Claude', 'claude', q.claude),
                    ('Codex', 'openai', q.codex),
                    ('Gemini', 'gemini', q.gemini),
                    if (q.grok != null) ('Grok', 'grok', q.grok),
                  ];
                  final metered = [for (final p in all) if (p.$3 case final u? when u.fiveHour != null || u.weekly != null || u.monthly != null) p];
                  final silent = [for (final p in all) if (!metered.contains(p)) p];
                  return ListView(
                    padding: EdgeInsets.fromLTRB(MuSpace.x3, MuSpace.x2, MuSpace.x3, MuSpace.x6 + MediaQuery.viewPaddingOf(context).bottom),
                    children: [
                      if (q.pace.isNotEmpty) const PaceStrip(),
                      for (final (name, provider, quota) in metered) _ProviderCard(name: name, provider: provider, q: quota!),
                      if (silent.isNotEmpty)
                        MuGroup(
                          inset: MuSpace.x4 + MuIcon.md + MuSpace.x3,
                          children: [
                            for (final (name, provider, quota) in silent)
                              MuRow(
                                leading: ProviderMark(provider: provider, size: MuIcon.md),
                                title: name,
                                // Google reports limits only for some plans: nothing is missing then.
                                subtitle: provider == 'gemini' || quota != null ? 'No usage meter for this plan' : 'No usage yet. Sign in on the desktop.',
                                trailing: quota == null || quota.plan.isEmpty ? null : MuChip(label: quota.plan),
                              ),
                          ],
                        ),
                    ],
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

// ---------------------------------------------------------------------------
// shared bits
// ---------------------------------------------------------------------------

/// Horizontal usage bar (static fill): neutral, amber from 65 %, red-orange with a warning icon from 85 %
/// (the same thresholds as the chat context chip, see [usageLevel]). Pink is not used: it means "live".
class UsageBar extends StatelessWidget {
  const UsageBar({super.key, required this.pct, this.height = 6, this.label});
  final double pct;
  final double height;
  final String? label;

  static Color colorFor(double pct) => usageColor(pct);

  @override
  Widget build(BuildContext context) {
    final p = pct.isNaN ? 0.0 : pct.clamp(0, 100).toDouble();
    final hot = usageLevel(p) == UsageLevel.hot;
    final bar = ClipRRect(
      borderRadius: BorderRadius.circular(height / 2),
      child: Container(
        height: height,
        color: MuColors.bg3,
        alignment: Alignment.centerLeft,
        child: FractionallySizedBox(
          widthFactor: p <= 0 ? 0 : (p / 100).clamp(0.02, 1.0),
          child: Container(color: colorFor(p)),
        ),
      ),
    );
    return Semantics(
      label: label,
      value: '${p.toStringAsFixed(0)} percent${hot ? ', close to the limit' : ''}',
      child: ExcludeSemantics(
        child: hot
            ? Row(
                children: [
                  Expanded(child: bar),
                  const SizedBox(width: MuSpace.x2),
                  Icon(Icons.warning_amber_rounded, size: MuIcon.sm, color: MuColors.danger),
                ],
              )
            : bar,
      ),
    );
  }
}

// ---------------------------------------------------------------------------
// providers
// ---------------------------------------------------------------------------

class _ProviderCard extends StatelessWidget {
  const _ProviderCard({required this.name, required this.provider, required this.q});
  final String name, provider;
  final ProviderQuota q;

  @override
  Widget build(BuildContext context) => MuCard(
        margin: const EdgeInsets.only(bottom: MuSpace.x3),
        header: Row(
          children: [
            ProviderMark(provider: provider, size: MuIcon.md),
            const SizedBox(width: MuSpace.x3),
            Expanded(child: Text(name, style: MuText.headline)),
            if (q.plan.isNotEmpty) MuChip(label: q.plan),
          ],
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            for (final (label, w) in [('5-hour', q.fiveHour), ('Weekly', q.weekly), ('Monthly', q.monthly)])
              if (w != null) _Window(label: label, who: name, w: w),
          ],
        ),
      );
}

class _Window extends StatelessWidget {
  const _Window({required this.label, required this.who, required this.w});
  final String label, who;
  final QuotaWindow w;

  @override
  Widget build(BuildContext context) {
    final pct = w.usedPct.isNaN ? 0.0 : w.usedPct.clamp(0, 100).toDouble();
    final reset = w.reset.trim();
    // "1h 2m" reads as a countdown; anything else ("tomorrow 09:00", "in 3d") is shown as given.
    final resets = reset.isEmpty
        ? const SizedBox.shrink()
        : Text(RegExp(r'^\d').hasMatch(reset) ? 'Resets in $reset' : 'Resets $reset', style: MuText.caption, maxLines: 1, overflow: TextOverflow.ellipsis);
    final large = MediaQuery.textScalerOf(context).scale(12) > 12 * 1.35;
    return Padding(
      padding: const EdgeInsets.only(top: MuSpace.x3),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Row(
            children: [
              if (large)
                Expanded(child: Text(label, style: MuText.label))
              else ...[
                Text(label, style: MuText.label),
                const SizedBox(width: MuSpace.x2),
                Expanded(child: resets),
              ],
              const SizedBox(width: MuSpace.x2),
              Text('${pct.toStringAsFixed(0)}% used', style: MuText.label.copyWith(fontFeatures: const [FontFeature.tabularFigures()])),
            ],
          ),
          if (large) resets,
          const SizedBox(height: MuSpace.x2),
          UsageBar(pct: pct, label: '$who $label window'),
        ],
      ),
    );
  }
}
