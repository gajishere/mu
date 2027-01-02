import '../material.dart';
import '../motion.dart';
import '../squad_logic.dart';
import '../theme.dart';
import 'pressable.dart';

/// The desktop's button variants. primary: ink fill (the one main action). secondary: raised fill, hairline.
/// danger: filled rose. dangerSoft: soft rose. Both danger kinds always show an icon (a warning glyph by default).
enum MuButtonKind { primary, secondary, danger, dangerSoft, ghost }

/// 48 dp high text button with optional icon / progress.
///
/// Disabled filled buttons switch to a `bg3` fill with `ink3` text so the label stays readable. [armProgress]
/// (0..1) is for buttons that are deliberately not tappable yet: the button looks disabled and fills from the
/// left as the delay runs out.
class MuButton extends StatelessWidget {
  const MuButton({
    super.key,
    required this.label,
    required this.onPressed,
    this.icon,
    this.kind = MuButtonKind.secondary,
    this.loading = false,
    this.expand = false,
    this.pill = false,
    this.labelShare = 1,
    this.semanticLabel,
    this.armProgress,
  });

  final String label;
  final VoidCallback? onPressed;
  final IconData? icon;
  final MuButtonKind kind;
  final bool loading, expand;

  /// Fully round ends, for a button that floats over a list.
  final bool pill;

  /// How much of the label's width shows, 0 to 1: at 0 a [pill] is a circle with only its icon.
  final double labelShare;
  final String? semanticLabel;
  final double? armProgress;

  bool get _isDanger => kind == MuButtonKind.danger || kind == MuButtonKind.dangerSoft;

  @override
  Widget build(BuildContext context) {
    final arming = armProgress != null && armProgress! < 1;
    final disabled = (onPressed == null || arming) && !loading;
    var (bg, fg, border) = switch (kind) {
      MuButtonKind.primary => (MuColors.primary, MuColors.onPrimary, MuColors.primary),
      MuButtonKind.danger => (MuColors.danger, MuColors.onDanger, MuColors.danger),
      MuButtonKind.dangerSoft => (MuColors.dangerSoft, MuColors.danger, MuColors.dangerLine),
      MuButtonKind.secondary => (MuColors.bg2, MuColors.ink1, MuColors.lineStrong),
      MuButtonKind.ghost => (Colors.transparent, MuColors.ink1, Colors.transparent),
    };
    if (disabled) {
      if (kind == MuButtonKind.ghost) {
        fg = MuColors.ink3;
      } else {
        (bg, fg, border) = (MuColors.bg3, MuColors.ink3, MuColors.lineStrong);
      }
    }
    final shownIcon = icon ?? (_isDanger ? Icons.warning_amber_rounded : null);
    final text = Text(
      label,
      maxLines: 2,
      overflow: TextOverflow.ellipsis,
      style: MuText.headline.copyWith(color: fg, fontSize: 14),
    );
    final content = Row(
      mainAxisSize: expand ? MainAxisSize.max : MainAxisSize.min,
      mainAxisAlignment: MainAxisAlignment.center,
      children: [
        if (loading)
          SizedBox(
            width: 16,
            height: 16,
            child: CircularProgressIndicator(strokeWidth: 2, color: fg),
          )
        else if (shownIcon != null)
          Icon(shownIcon, size: MuIcon.md, color: fg),
        if (loading || shownIcon != null) SizedBox(width: MuSpace.x2 * labelShare),
        if (labelShare == 1)
          Flexible(child: text)
        else if (labelShare > 0)
          Flexible(child: ClipRect(child: Align(alignment: Alignment.centerLeft, widthFactor: labelShare, heightFactor: 1, child: Opacity(opacity: labelShare, child: text)))),
      ],
    );
    final Widget inner = armProgress == null
        ? content
        : Stack(
            alignment: Alignment.center,
            children: [
              if (arming)
                Positioned.fill(
                  child: Align(
                    alignment: Alignment.centerLeft,
                    child: FractionallySizedBox(
                      widthFactor: armProgress!.clamp(0.0, 1.0),
                      heightFactor: 1,
                      child: ColoredBox(color: MuColors.ink1.withValues(alpha: 0.2)),
                    ),
                  ),
                ),
              content,
            ],
          );
    final box = Container(
      constraints: const BoxConstraints(minHeight: 48),
      // 13 + the border + the icon: 48 wide without the label.
      padding: EdgeInsets.symmetric(horizontal: 13 + (MuSpace.x4 - 13) * labelShare, vertical: MuSpace.x2),
      decoration: BoxDecoration(
        color: bg,
        borderRadius: pill ? BorderRadius.circular(24) : MuRadius.rMd,
        border: Border.all(color: border),
      ),
      clipBehavior: armProgress != null ? Clip.antiAlias : Clip.none,
      child: inner,
    );
    final p = Pressable(
      radius: pill ? 24 : MuRadius.md,
      onTap: loading || arming ? null : onPressed,
      semanticLabel: semanticLabel ?? label,
      dimDisabled: false,
      child: expand ? SizedBox(width: double.infinity, child: box) : box,
    );
    return expand ? SizedBox(width: double.infinity, child: p) : p;
  }
}

/// 48 dp icon-only button; [label] is the Semantics label (required).
class MuIconButton extends StatelessWidget {
  const MuIconButton({
    super.key,
    required this.icon,
    required this.label,
    required this.onPressed,
    Color? color,
    this.size = MuIcon.lg,
    this.selected,
    this.filled = false,
  }) : _color = color;

  final IconData icon;
  final String label;
  final VoidCallback? onPressed;
  final Color? _color;
  Color get color => _color ?? MuColors.ink2;
  final double size;
  final bool? selected;

  /// On its own round plate, for the few buttons that stand apart from a row.
  final bool filled;

  @override
  Widget build(BuildContext context) {
    return Pressable(
      onTap: onPressed,
      semanticLabel: label,
      selected: selected,
      radius: 24,
      child: SizedBox(
        width: 48,
        height: 48,
        child: Center(
          child: filled
              ? Container(
                  width: 38,
                  height: 38,
                  decoration: BoxDecoration(color: MuColors.bg2, shape: BoxShape.circle),
                  child: Icon(icon, size: size, color: color),
                )
              : Icon(icon, size: size, color: color),
        ),
      ),
    );
  }
}

/// Small label. Plain, it is the desktop's status badge: a soft fill without a border. Tappable (hit target stays
/// 48 dp high) it has a hairline, and [selected] lifts the fill.
class MuChip extends StatelessWidget {
  const MuChip({
    super.key,
    required this.label,
    this.leading,
    this.onTap,
    Color? color,
    Color? fill,
    this.semanticLabel,
    this.mono = false,
    this.selected,
  })  : _color = color,
        _fill = fill;

  final String label;
  final Widget? leading;
  final VoidCallback? onTap;
  final Color? _color, _fill;
  Color get color => _color ?? MuColors.ink2;
  Color get fill => _fill ?? MuColors.bg2;
  final String? semanticLabel;
  final bool mono;

  /// null = not a toggle. true/false = a toggle in that state (restyles the chip).
  final bool? selected;

  @override
  Widget build(BuildContext context) {
    final on = selected == true;
    final pill = Container(
      constraints: BoxConstraints(minHeight: onTap == null ? 22 : 36),
      padding: EdgeInsets.symmetric(horizontal: onTap == null ? 7 : MuSpace.x3, vertical: 3),
      decoration: BoxDecoration(
        color: selected == null ? fill : (on ? MuColors.bg3 : MuColors.bg0),
        borderRadius: BorderRadius.circular(onTap == null ? 5 : MuRadius.sm),
        border: onTap == null ? null : Border.all(color: on ? MuColors.ink2 : MuColors.lineStrong),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          if (leading != null) ...[leading!, const SizedBox(width: 6)],
          Flexible(
            child: Text(
              label,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: (mono ? MuText.mono : MuText.caption).copyWith(
                color: selected == null ? color : (on ? MuColors.ink1 : MuColors.ink2),
                fontWeight: FontWeight.w500,
              ),
            ),
          ),
        ],
      ),
    );
    if (onTap == null) return pill;
    return Pressable(onTap: onTap, semanticLabel: semanticLabel ?? label, selected: selected, radius: MuRadius.sm, child: pill);
  }
}

class StatusDot extends StatelessWidget {
  const StatusDot({super.key, required this.color, this.size = 8, this.glow = false});
  final Color color;
  final double size;
  final bool glow;

  @override
  Widget build(BuildContext context) {
    return Container(
      width: size,
      height: size,
      decoration: BoxDecoration(
        color: color,
        shape: BoxShape.circle,
        boxShadow: glow ? [BoxShadow(color: color.withValues(alpha: 0.5), blurRadius: 6)] : null,
      ),
    );
  }
}

/// Number badge for the navigation. One colour for everything that needs the user ([MuColors.attention]);
/// [neutral] is the quiet variant (a plain count, e.g. running workers) and never asks for attention.
class CountBadge extends StatelessWidget {
  const CountBadge({super.key, required this.count, this.neutral = false});
  final int count;
  Color get color => MuColors.attention;
  final bool neutral;

  @override
  Widget build(BuildContext context) {
    if (count <= 0) return const SizedBox.shrink();
    return Container(
      constraints: const BoxConstraints(minWidth: 18, minHeight: 18),
      padding: const EdgeInsets.symmetric(horizontal: 5),
      decoration: BoxDecoration(
        color: neutral ? MuColors.bg3 : color,
        borderRadius: BorderRadius.circular(9),
        border: neutral ? Border.all(color: MuColors.lineStrong) : null,
      ),
      alignment: Alignment.center,
      child: Text(
        count > 9 ? '9+' : '$count',
        style: MuText.caption.copyWith(
          height: 1.1,
          fontWeight: FontWeight.w600,
          color: neutral ? MuColors.ink2 : MuColors.onAttention,
          fontFeatures: const [FontFeature.tabularFigures()],
        ),
      ),
    );
  }
}

/// Small dot badge (no number): "something failed" on a nav item.
class DotBadge extends StatelessWidget {
  const DotBadge({super.key});
  Color get color => MuColors.danger;

  @override
  Widget build(BuildContext context) => Container(
        width: 10,
        height: 10,
        decoration: BoxDecoration(color: color, shape: BoxShape.circle, border: Border.all(color: MuColors.bg1, width: 1.5)),
      );
}

/// Fill / text colour of a usage gauge at [pct]: neutral, amber from 65 %, red-orange from 85 %.
Color usageColor(double pct) => switch (usageLevel(pct)) {
      UsageLevel.hot => MuColors.danger,
      UsageLevel.warn => MuColors.warn,
      UsageLevel.calm => MuColors.ink2,
    };

/// Section heading, in normal words.
class SectionLabel extends StatelessWidget {
  const SectionLabel(this.text, {super.key, this.trailing});
  final String text;
  final Widget? trailing;

  @override
  Widget build(BuildContext context) {
    return Row(
      mainAxisAlignment: MainAxisAlignment.spaceBetween,
      children: [
        Flexible(
          child: Semantics(
            header: true,
            child: Text(text, style: MuText.overline, maxLines: 1, overflow: TextOverflow.ellipsis),
          ),
        ),
        if (trailing != null) Flexible(child: trailing!),
      ],
    );
  }
}

/// Rows that belong together on one quiet surface, split by hairlines. [inset]: where the hairline starts (rows with
/// an icon let it start at their text).
class MuGroup extends StatelessWidget {
  const MuGroup({super.key, required this.children, this.margin, this.inset = MuSpace.x4, this.border});
  final List<Widget> children;
  final EdgeInsets? margin;
  final double inset;
  final Color? border;

  @override
  Widget build(BuildContext context) => Container(
        width: double.infinity,
        margin: margin,
        decoration: muSurface(MuLevel.raised),
        foregroundDecoration: muEdge(border: border),
        clipBehavior: Clip.antiAlias,
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          mainAxisSize: MainAxisSize.min,
          children: [
            for (final (i, c) in children.indexed) ...[
              if (i > 0) Container(height: 1, margin: EdgeInsets.only(left: inset), color: MuColors.line),
              c,
            ],
          ],
        ),
      );
}

/// A card of its own: a heading and what belongs to it.
class MuCard extends StatelessWidget {
  const MuCard({super.key, required this.header, required this.child, this.margin});
  final Widget header, child;
  final EdgeInsets? margin;

  @override
  Widget build(BuildContext context) => Container(
        width: double.infinity,
        margin: margin,
        padding: const EdgeInsets.fromLTRB(MuSpace.x4, MuSpace.x1, MuSpace.x4, MuSpace.x4),
        decoration: muSurface(MuLevel.raised),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          mainAxisSize: MainAxisSize.min,
          children: [
            ConstrainedBox(constraints: const BoxConstraints(minHeight: 40), child: Align(alignment: Alignment.centerLeft, heightFactor: 1, child: header)),
            child,
          ],
        ),
      );
}

/// One of a few choices, side by side; the chosen one is lifted. [spoken] names it for a screen reader.
class MuSegmented<T> extends StatelessWidget {
  const MuSegmented({super.key, required this.options, required this.value, required this.onChanged, required this.spoken});
  final List<(T, String)> options;
  final T value;
  final ValueChanged<T>? onChanged;
  final String Function(String label) spoken;

  static Color get lifted => MuColors.isLight ? MuColors.bg0 : MuColors.lineStrong;

  @override
  Widget build(BuildContext context) {
    final idx = options.indexWhere((o) => o.$1 == value);
    final alignX = options.length <= 1 || idx < 0 ? 0.0 : -1.0 + 2.0 * idx / (options.length - 1);
    return Container(
      padding: const EdgeInsets.all(2),
      decoration: BoxDecoration(color: MuColors.bg2, borderRadius: MuRadius.rMd),
      child: Stack(
        children: [
          if (idx >= 0)
            Positioned.fill(
              child: AnimatedAlign(
                duration: MuMotion.d(context, MuMotion.base),
                curve: kSettle,
                alignment: Alignment(alignX, 0),
                child: FractionallySizedBox(
                  widthFactor: 1 / options.length,
                  heightFactor: 1,
                  child: DecoratedBox(
                    decoration: BoxDecoration(color: lifted, borderRadius: BorderRadius.circular(MuRadius.md - 2)),
                  ),
                ),
              ),
            ),
          Row(
            children: [
              for (final (v, label) in options)
                Expanded(
                  child: Pressable(
                    radius: MuRadius.md - 2,
                    selected: v == value,
                    semanticLabel: spoken(label),
                    onTap: onChanged == null ? null : () => onChanged!(v),
                    child: Container(
                      width: double.infinity,
                      height: 48,
                      alignment: Alignment.center,
                      padding: const EdgeInsets.symmetric(horizontal: MuSpace.x1),
                      child: FittedBox(
                        fit: BoxFit.scaleDown,
                        child: Text(
                          label,
                          maxLines: 1,
                          style: MuText.label.copyWith(
                            color: v == value ? MuColors.ink1 : MuColors.ink2,
                            fontWeight: v == value ? FontWeight.w600 : null,
                          ),
                        ),
                      ),
                    ),
                  ),
                ),
            ],
          ),
        ],
      ),
    );
  }
}

/// A page with nothing on it yet: what it is for, in one or two lines, and what to do.
class MuEmpty extends StatelessWidget {
  const MuEmpty({super.key, required this.icon, required this.title, this.text = '', this.action});
  final IconData icon;
  final String title, text;
  final (String, VoidCallback?)? action;

  @override
  Widget build(BuildContext context) => Center(
        child: SingleChildScrollView(
          padding: const EdgeInsets.all(MuSpace.x8),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              Container(
                width: 56,
                height: 56,
                decoration: BoxDecoration(color: MuColors.bg2, shape: BoxShape.circle),
                child: Icon(icon, size: MuIcon.lg, color: MuColors.ink2),
              ),
              const SizedBox(height: MuSpace.x4),
              Text(title, textAlign: TextAlign.center, style: MuText.headline),
              if (text.isNotEmpty) ...[
                const SizedBox(height: MuSpace.x1),
                Text(text, textAlign: TextAlign.center, style: MuText.bodySmall),
              ],
              if (action != null) ...[
                const SizedBox(height: MuSpace.x5),
                MuButton(label: action!.$1, onPressed: action!.$2),
              ],
            ],
          ),
        ),
      );
}

class SheetHandle extends StatelessWidget {
  const SheetHandle({super.key});
  @override
  Widget build(BuildContext context) => Center(
        child: Container(
          width: 36,
          height: 4,
          margin: const EdgeInsets.symmetric(vertical: MuSpace.x2),
          decoration: BoxDecoration(color: MuColors.lineStrong, borderRadius: BorderRadius.circular(99)),
        ),
      );
}

/// The real μ logo (`assets/mu-logo.png`), with a text fallback if the asset is missing.
class MuLogo extends StatelessWidget {
  const MuLogo({super.key, this.size = 28});
  final double size;

  @override
  Widget build(BuildContext context) {
    // The mark is off-white: on paper it sits on the desktop app's icon tile (same black, corner and margin).
    final tile = MuColors.isLight;
    return ExcludeSemantics(
      child: Container(
        padding: tile ? EdgeInsets.all(size / 6) : null,
        decoration: tile ? BoxDecoration(color: const Color(0xFF0A0A0A), borderRadius: BorderRadius.circular(size * 0.3)) : null,
        child: Image.asset(
          'assets/mu-logo.png',
          width: size,
          height: size,
          fit: BoxFit.contain,
          filterQuality: FilterQuality.high,
          errorBuilder: (_, __, ___) => SizedBox(
            width: size,
            height: size,
            child: Center(child: Text('μ', style: TextStyle(fontSize: size * 0.8, color: tile ? MuColors.bg0 : MuColors.ink1))),
          ),
        ),
      ),
    );
  }
}

/// Standard confirm dialog. Returns true only on the confirm button.
Future<bool> confirmDialog(
  BuildContext context, {
  required String title,
  required String message,
  required String confirmLabel,
  bool destructive = false,
  String cancelLabel = 'Cancel',
}) async {
  final r = await showDialog<bool>(
    context: context,
    builder: (ctx) => AlertDialog(
      title: Text(title),
      content: SingleChildScrollView(child: Text(message)),
      actionsPadding: const EdgeInsets.fromLTRB(MuSpace.x3, 0, MuSpace.x3, MuSpace.x3),
      actions: [
        MuButton(label: cancelLabel, kind: MuButtonKind.ghost, onPressed: () => Navigator.of(ctx).pop(false)),
        MuButton(
          label: confirmLabel,
          kind: destructive ? MuButtonKind.danger : MuButtonKind.primary,
          onPressed: () => Navigator.of(ctx).pop(true),
        ),
      ],
    ),
  );
  return r ?? false;
}

/// A full-width toggle row (the whole row is the tap target): a title and at most one short sentence.
class SwitchRow extends StatelessWidget {
  const SwitchRow({super.key, this.icon, required this.title, this.subtitle = '', required this.value, required this.onChanged});
  final IconData? icon;
  final String title, subtitle;
  final bool value;
  final ValueChanged<bool>? onChanged;

  @override
  Widget build(BuildContext context) => Pressable(
        radius: 0,
        minSize: const Size(48, 56),
        toggled: value,
        semanticLabel: subtitle.isEmpty ? title : '$title. $subtitle',
        onTap: onChanged == null ? null : () => onChanged!(!value),
        child: MuRow(
          icon: icon,
          title: title,
          subtitle: subtitle,
          trailing: IgnorePointer(
            child: ExcludeSemantics(child: Switch(value: value, onChanged: (_) {})),
          ),
        ),
      );
}

/// The one row layout of settings and lists: icon, title, a caption, something at the end.
class MuRow extends StatelessWidget {
  const MuRow({super.key, this.icon, this.iconColor, this.leading, required this.title, this.titleColor, this.subtitle = '', this.trailing});
  final IconData? icon;
  final Color? iconColor, titleColor;
  final Widget? leading, trailing;
  final String title, subtitle;

  @override
  Widget build(BuildContext context) => Container(
        width: double.infinity,
        constraints: const BoxConstraints(minHeight: 56),
        padding: const EdgeInsets.symmetric(horizontal: MuSpace.x4, vertical: MuSpace.x2),
        child: Row(
          children: [
            if (leading != null || icon != null) ...[
              leading ?? Icon(icon, size: MuIcon.md, color: iconColor ?? MuColors.ink2),
              const SizedBox(width: MuSpace.x3),
            ],
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                mainAxisSize: MainAxisSize.min,
                children: [
                  Text(title, style: MuText.body.copyWith(height: 1.3, color: titleColor)),
                  if (subtitle.isNotEmpty) ...[const SizedBox(height: 2), Text(subtitle, style: MuText.caption)],
                ],
              ),
            ),
            if (trailing != null) ...[const SizedBox(width: MuSpace.x3), trailing!],
          ],
        ),
      );
}
