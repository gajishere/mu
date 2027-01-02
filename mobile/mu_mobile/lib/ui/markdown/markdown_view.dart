import 'package:flutter/gestures.dart';

import 'package:url_launcher/url_launcher.dart';

import '../errors.dart';
import '../material.dart';
import '../motion.dart';
import '../theme.dart';
import '../widgets/chat_extras.dart';
import '../widgets/common.dart';
import '../widgets/live_clock.dart';
import '../widgets/session_actions.dart';
import '../widgets/pressable.dart';
import 'markdown_parser.dart';

/// Renders markdown. While a reply streams, only its last blocks are parsed and built again.
class MarkdownView extends StatefulWidget {
  const MarkdownView({
    super.key,
    required this.data,
    this.style,
    this.caret = false,
    this.provider = '',
    this.model = '',
    this.fadeTail = 0,
  });

  final String data;
  final TextStyle? style;

  /// The text is still being written: the model's mark breathes right after its last word.
  final bool caret;
  final String provider, model;

  /// Trailing UTF-16 code units in [data] currently fading in (0 when settled).
  final int fadeTail;

  /// Test hook: number of times any [MarkdownView] parsed its body.
  @visibleForTesting
  static int debugParseCount = 0;

  @override
  State<MarkdownView> createState() => _MarkdownViewState();
}

class _MarkdownViewState extends State<MarkdownView> {
  final MarkdownStream _doc = MarkdownStream();

  /// Block -> its widget and link recognizers. The same widget instance lets Flutter skip the block.
  Map<MdBlock, (Widget, List<TapGestureRecognizer>)> _built = Map.identity();
  List<TapGestureRecognizer> _recs = [];
  bool _light = MuColors.isLight;
  bool _settlingCaret = false;

  @override
  void initState() {
    super.initState();
    _parse();
  }

  void _parse() {
    MarkdownView.debugParseCount++;
    _doc.update(widget.data);
  }

  @override
  void didUpdateWidget(MarkdownView old) {
    super.didUpdateWidget(old);
    if (old.data != widget.data) _parse();
    if (old.style != widget.style) _forget(_built);
    if (old.caret && !widget.caret) {
      _settlingCaret = MediaQuery.maybeDisableAnimationsOf(context) != true;
    } else if (widget.caret) {
      _settlingCaret = false;
    }
  }

  @override
  void dispose() {
    _forget(_built);
    super.dispose();
  }

  void _forget(Map<MdBlock, (Widget, List<TapGestureRecognizer>)> built) {
    for (final r in built.values.expand((b) => b.$2)) {
      r.dispose();
    }
    built.clear();
  }

  TextStyle get _base => widget.style ?? MuText.body;

  Widget _caretWidget() => StreamCaret(
        provider: widget.provider,
        model: widget.model,
        active: widget.caret,
        onSettled: () {
          if (mounted && _settlingCaret) setState(() => _settlingCaret = false);
        },
      );

  @override
  Widget build(BuildContext context) {
    if (_light != MuColors.isLight) _forget(_built);
    _light = MuColors.isLight;
    final old = _built;
    _built = Map.identity();
    final kids = <Widget>[];
    final showCaret = widget.caret || _settlingCaret;
    final hasTailEffect = showCaret || widget.fadeTail > 0;
    final end = hasTailEffect ? _doc.blocks.lastOrNull : null;
    for (final b in _doc.blocks) {
      if (kids.isNotEmpty) kids.add(const SizedBox(height: MuSpace.x2));
      // The last block with the caret or active fade is built anew, and once more when it settles.
      final inside = identical(b, end) && (widget.fadeTail > 0 || (showCaret && _takesCaret(b)));
      var hit = inside || identical(b, _carried) ? null : old.remove(b) ?? _built[b];
      if (hit == null) {
        _recs = [];
        _caretHere = identical(b, end) && showCaret && _takesCaret(b);
        _fadeHere = identical(b, end) ? widget.fadeTail : 0;
        hit = (_block(context, b, _base), _recs);
        _caretHere = false;
        _fadeHere = 0;
      }
      _built[b] = hit;
      kids.add(hit.$1);
    }
    _carried = end != null && (widget.fadeTail > 0 || (showCaret && _takesCaret(end))) ? end : null;
    if (showCaret && (end == null || !_takesCaret(end))) {
      kids.add(Padding(padding: const EdgeInsets.only(top: MuSpace.x2), child: _caretWidget()));
    }
    _forget(old);
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, mainAxisSize: MainAxisSize.min, children: kids);
  }

  /// The block that was built with the caret or fade in it.
  MdBlock? _carried;

  /// Whether the text being built ends with the caret.
  bool _caretHere = false;

  /// Trailing UTF-16 code units to softly fade in on the active tail block.
  int _fadeHere = 0;

  static bool _takesCaret(MdBlock b) => b is MdParagraph || b is MdHeading || (b is MdList && b.items.isNotEmpty && b.items.last.children.isEmpty);

  Widget _block(BuildContext context, MdBlock b, TextStyle base) {
    switch (b) {
      case MdParagraph():
        return Text.rich(_rich(context, b.spans, base, caret: _caretHere, fadeTail: _fadeHere), softWrap: true);
      case MdHeading():
        final size = switch (b.level) { 1 => 20.0, _ => 15.0 }; // title role / body role, no half-steps
        final hs = base.copyWith(fontSize: size, fontWeight: FontWeight.w500, height: 1.3, letterSpacing: 0);
        return Padding(
          padding: const EdgeInsets.only(top: MuSpace.x1),
          child: Text.rich(_rich(context, b.spans, hs, caret: _caretHere, fadeTail: _fadeHere)),
        );
      case MdCode():
        if (b.lang == 'mu_research_plan') return ResearchPlanCard(b.code);
        return _CodeBlock(code: b.code, lang: b.lang, closed: b.closed);
      case MdTable():
        return _table(context, b, base);
      case MdImage():
        return MuPicture(b.src, alt: b.alt);
      case MdList():
        return _list(context, b, base);
      case MdQuote():
        return Container(
          padding: const EdgeInsets.only(left: MuSpace.x3),
          decoration: BoxDecoration(border: Border(left: BorderSide(color: MuColors.lineStrong))),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            mainAxisSize: MainAxisSize.min,
            children: [
              for (var i = 0; i < b.blocks.length; i++) ...[
                if (i > 0) const SizedBox(height: MuSpace.x2),
                _block(context, b.blocks[i], base.copyWith(color: MuColors.ink2)),
              ],
            ],
          ),
        );
      case MdRule():
        return Divider(height: MuSpace.x4, color: MuColors.lineStrong);
    }
  }

  /// Columns as wide as their text up to a limit; a table wider than the screen scrolls sideways.
  Widget _table(BuildContext context, MdTable t, TextStyle base) => Align(
        alignment: Alignment.centerLeft,
        child: Container(
        decoration: BoxDecoration(borderRadius: MuRadius.rMd, border: Border.all(color: MuColors.lineStrong)),
        clipBehavior: Clip.antiAlias,
        child: SingleChildScrollView(
          scrollDirection: Axis.horizontal,
          child: Table(
            defaultColumnWidth: const _CellWidth(),
            border: TableBorder(horizontalInside: BorderSide(color: MuColors.line)),
            children: [
              for (final (i, row) in t.rows.indexed)
                TableRow(
                  decoration: i == 0 ? BoxDecoration(color: MuColors.bg2) : null,
                  children: [
                    for (final (k, cell) in row.indexed)
                      Padding(
                        padding: const EdgeInsets.symmetric(horizontal: MuSpace.x3, vertical: MuSpace.x2),
                        child: Text.rich(
                          _rich(context, cell, base.copyWith(fontSize: 14, height: 1.35, fontWeight: i == 0 ? FontWeight.w600 : null)),
                          textAlign: t.right.contains(k) ? TextAlign.right : TextAlign.left,
                        ),
                      ),
                  ],
                ),
            ],
          ),
        ),
      ));

  Widget _list(BuildContext context, MdList l, TextStyle base) {
    final rows = <Widget>[];
    for (var i = 0; i < l.items.length; i++) {
      final it = l.items[i];
      final marker = l.ordered ? '${l.start + i}.' : '•';
      rows.add(
        Padding(
          padding: EdgeInsets.only(bottom: i < l.items.length - 1 ? MuSpace.x1 : 0),
          child: Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              SizedBox(
                width: l.ordered ? 28 : 20,
                child: Text(marker, style: base.copyWith(color: MuColors.ink3), textAlign: TextAlign.start),
              ),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Text.rich(_rich(
                      context,
                      it.spans,
                      base,
                      caret: _caretHere && i == l.items.length - 1,
                      fadeTail: i == l.items.length - 1 ? _fadeHere : 0,
                    )),
                    for (final c in it.children)
                      Padding(padding: const EdgeInsets.only(top: MuSpace.x1), child: _block(context, c, base)),
                  ],
                ),
              ),
            ],
          ),
        ),
      );
    }
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, mainAxisSize: MainAxisSize.min, children: rows);
  }

  TextSpan _rich(BuildContext context, List<MdSpan> spans, TextStyle base, {bool caret = false, int fadeTail = 0}) {
    final kids = <InlineSpan>[];
    final total = fadeTail > 0 ? spans.fold(0, (a, s) => a + s.text.length) : 0;
    final fadeFrom = fadeTail > 0 ? (total - fadeTail).clamp(0, total) : total;
    final fadeMid = fadeTail > 0 ? (total - (fadeTail ~/ 2)).clamp(fadeFrom, total) : total;
    var pos = 0;

    void addWithFade(String text, TextStyle st, GestureRecognizer? rec, String? sem) {
      if (fadeTail <= 0 || pos + text.length <= fadeFrom) {
        kids.add(TextSpan(text: text, style: st, recognizer: rec, semanticsLabel: sem));
        pos += text.length;
        return;
      }
      final baseColor = st.color ?? base.color ?? MuColors.ink1;
      final bufA = StringBuffer();
      final bufB = StringBuffer();
      final bufC = StringBuffer();
      var at = pos;
      for (final g in text.characters) {
        if (at < fadeFrom) {
          bufA.write(g);
        } else if (at < fadeMid) {
          bufB.write(g);
        } else {
          bufC.write(g);
        }
        at += g.length;
      }
      pos = at;
      if (bufA.isNotEmpty) kids.add(TextSpan(text: bufA.toString(), style: st, recognizer: rec, semanticsLabel: sem));
      if (bufB.isNotEmpty) kids.add(TextSpan(text: bufB.toString(), style: st.copyWith(color: baseColor.withValues(alpha: 0.68)), recognizer: rec));
      if (bufC.isNotEmpty) kids.add(TextSpan(text: bufC.toString(), style: st.copyWith(color: baseColor.withValues(alpha: 0.35)), recognizer: rec));
    }

    for (final s in spans) {
      var st = const TextStyle();
      if (s.bold) st = st.copyWith(fontWeight: FontWeight.w700);
      if (s.italic) st = st.copyWith(fontStyle: FontStyle.italic);
      if (s.strike) st = st.copyWith(decoration: TextDecoration.lineThrough);
      if (s.code) {
        st = st.copyWith(
          fontFamily: MuText.mono.fontFamily,
          fontFamilyFallback: MuText.mono.fontFamilyFallback,
          fontSize: (base.fontSize ?? 15) * 0.88,
          backgroundColor: MuColors.bg3,
          color: MuColors.ink1,
        );
      }
      GestureRecognizer? rec;
      final url = s.url;
      if (url != null) {
        st = st.copyWith(color: MuColors.link, decoration: TextDecoration.underline);
        final r = TapGestureRecognizer()..onTap = () => showLink(context, url);
        _recs.add(r);
        rec = r;
      }
      addWithFade(s.text, st, rec, url != null ? '${s.text}, link' : null);
    }
    if (caret) {
      kids.add(WidgetSpan(
        alignment: PlaceholderAlignment.middle,
        child: Padding(padding: const EdgeInsets.only(left: 5), child: _caretWidget()),
      ));
    }
    return TextSpan(style: base, children: kids);
  }
}

/// Shows where a link really goes (its text can say anything), with Open and Copy.
Future<void> showLink(BuildContext context, String url) {
  final uri = Uri.tryParse(url);
  final web = uri != null && (uri.scheme == 'https' || uri.scheme == 'http') && uri.host.isNotEmpty;
  return showMuSheet<void>(
    context,
    (ctx) => MuSheet(
      title: web ? uri.host : 'Link',
      child: Column(
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(MuSpace.x5, MuSpace.x1, MuSpace.x5, MuSpace.x3),
            child: Text(url, style: MuText.bodySmall, maxLines: 6, overflow: TextOverflow.ellipsis),
          ),
          if (web)
            SheetAction(Icons.open_in_new_rounded, 'Open in browser', () async {
              Navigator.pop(ctx);
              var ok = false;
              try {
                ok = await launchUrl(uri, mode: LaunchMode.externalApplication);
              } catch (_) {}
              if (!ok && context.mounted) showMuSnack(context, 'No app on this phone can open the link.', error: true);
            }),
          SheetAction(Icons.copy_rounded, 'Copy link', () {
            Navigator.pop(ctx);
            copyWithToast(context, url, what: 'Link copied');
          }),
        ],
      ),
    ),
  );
}

/// As wide as the longest cell, at most 240 px: longer text wraps.
class _CellWidth extends IntrinsicColumnWidth {
  const _CellWidth();

  @override
  double minIntrinsicWidth(Iterable<RenderBox> cells, double containerWidth) =>
      super.minIntrinsicWidth(cells, containerWidth).clamp(0, 240);

  @override
  double maxIntrinsicWidth(Iterable<RenderBox> cells, double containerWidth) =>
      super.maxIntrinsicWidth(cells, containerWidth).clamp(0, 240);
}

class _CodeBlock extends StatelessWidget {
  const _CodeBlock({required this.code, required this.lang, required this.closed});
  final String code, lang;
  final bool closed;

  @override
  Widget build(BuildContext context) {
    final lines = '\n'.allMatches(code.trimRight()).length + 1;
    return Container(
      decoration: BoxDecoration(
        color: MuColors.bg1,
        borderRadius: MuRadius.rMd,
      ),
      foregroundDecoration: muEdge(radius: MuRadius.md),
      clipBehavior: Clip.antiAlias,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        mainAxisSize: MainAxisSize.min,
        children: [
          Container(
            padding: const EdgeInsets.only(left: MuSpace.x3),
            decoration: BoxDecoration(color: MuColors.bg2, border: Border(bottom: BorderSide(color: MuColors.line))),
            child: Row(
              children: [
                ConstrainedBox(constraints: const BoxConstraints(maxWidth: 140), child: MuChip(label: lang.isEmpty ? 'code' : lang, color: MuColors.ink1, fill: MuColors.bg3)),
                const SizedBox(width: MuSpace.x2),
                Text(lines == 1 ? '1 line' : '$lines lines', style: MuText.tabular),
                const Spacer(),
                Pressable(
                  semanticLabel: 'Copy code',
                  minSize: const Size(48, 48),
                  radius: MuRadius.sm,
                  onTap: () => copyWithToast(context, code, what: 'Code copied'),
                  child: Padding(
                    padding: const EdgeInsets.symmetric(horizontal: MuSpace.x3, vertical: MuSpace.x2),
                    child: Icon(Icons.copy_rounded, size: MuIcon.sm, color: MuColors.ink2),
                  ),
                ),
              ],
            ),
          ),
          SingleChildScrollView(
            scrollDirection: Axis.horizontal,
            padding: const EdgeInsets.all(MuSpace.x3),
            child: Text(code.isEmpty ? ' ' : code, softWrap: false, style: MuText.mono),
          ),
        ],
      ),
    );
  }
}
