import 'dart:math' as math;
import 'dart:ui' as ui;

import '../format.dart';
import '../material.dart';
import '../theme.dart';
import 'model_logos.dart';

/// What [ProviderMark] draws: `claude|openai|gemini|grok|opencode`, `mu` for mu Agent, `local:<maker>`
/// (for a local or multi-maker model whose maker logo is known), `local` for a local model of an unknown maker,
/// `letter:<X>` for an unknown provider, or ''. A file of the user's own can have any ID; then its [name] tells the maker.
String markOf(String provider, [String model = '', String name = '']) {
  final p = provider.trim().toLowerCase();
  final maker = makerOf(model) ?? makerOf(name);
  switch (p) {
    case 'mu':
      return 'mu';
    case 'local':
      return maker == null ? 'local' : 'local:$maker';
    case 'opencode':
      return maker == null ? 'opencode' : 'local:$maker';
  }
  final known = providerOf(provider, model);
  if (known.isNotEmpty) return known;
  if (maker != null) return 'local:$maker';
  final label = name.trim().isNotEmpty ? name.trim() : provider.trim();
  if (label.isNotEmpty) {
    final first = RegExp(r'[A-Za-z0-9]').firstMatch(label)?.group(0) ?? label[0];
    return 'letter:${first.toUpperCase()}';
  }
  return '';
}

/// The provider's own logo (for a local or OpenCode model its maker's), drawn from its vector outline so it is sharp
/// at any size. An unknown provider gets a neutral tile with the first letter of its name, never an empty space.
class ProviderMark extends StatelessWidget {
  const ProviderMark({super.key, required this.provider, this.model = '', this.name = '', this.size = 16});

  final String provider, model, name;
  final double size;

  @override
  Widget build(BuildContext context) {
    final mark = markOf(provider, model, name);
    if (mark.startsWith('letter:')) {
      final ch = mark.substring(7);
      return ExcludeSemantics(
        child: Container(
          width: size,
          height: size,
          alignment: Alignment.center,
          decoration: BoxDecoration(
            color: MuColors.bg2,
            borderRadius: BorderRadius.circular(size * 0.28),
            border: Border.all(color: MuColors.lineStrong, width: 1),
          ),
          child: Text(
            ch,
            textScaler: TextScaler.noScaling,
            style: TextStyle(
              fontSize: size * 0.62,
              fontWeight: FontWeight.w600,
              height: 1,
              color: MuColors.ink2,
            ),
          ),
        ),
      );
    }
    return ExcludeSemantics(
      child: SizedBox.square(
        dimension: size,
        child: CustomPaint(painter: _MarkPainter(mark, MuColors.isLight)),
      ),
    );
  }
}

class _MarkPainter extends CustomPainter {
  _MarkPainter(this.p, this.light);
  final String p;
  final bool light;

  static final Path _claudePath = svgPath(_claude), _openaiPath = svgPath(openaiOutline), _geminiPath = svgPath(_gemini), _grokPath = svgPath(_grok), _muPath = svgPath(muAgentOutline);
  static final Map<ModelLogo, List<Path>> _logoPaths = {};

  @override
  void paint(Canvas canvas, Size s) {
    final logo = p.startsWith('local:') ? modelLogos[p.substring(6)] : null;
    if (logo != null) return _paintLogo(canvas, s, logo);
    canvas.scale(s.width / 24, s.height / 24); // every outline below is on a 24 x 24 grid
    switch (p) {
      case 'claude':
        canvas.drawPath(_claudePath, Paint()..color = MuColors.claude);
      case 'openai':
        canvas.drawPath(_openaiPath, Paint()..color = MuColors.openai);
      case 'gemini':
        canvas.drawPath(_geminiPath, Paint()..color = const Color(0xFF3186FF));
        // Plain two-colour gradients: Impeller ignores a last stop below 1.
        for (final (from, to, color) in const [
          (Offset(7, 15.5), Offset(11, 12), Color(0xFF08B962)),
          (Offset(8, 5.5), Offset(11.5, 11), Color(0xFFF94543)),
          (Offset(3.5, 13.5), Offset(9.94, 12.81), Color(0xFFFABC12)),
        ]) {
          canvas.drawPath(_geminiPath, Paint()..shader = ui.Gradient.linear(from, to, [color, color.withValues(alpha: 0)]));
        }
      case 'grok':
        canvas.drawPath(_grokPath, Paint()..color = MuColors.ink2);
      case 'opencode': // upright rectangle frame (desktop assets/providers/opencode.svg, 16x16 -> 24x24)
        final frame = Paint()
          ..color = light ? const Color(0xFF475569) : const Color(0xFF94A3B8)
          ..style = PaintingStyle.stroke
          ..strokeWidth = 2.4;
        canvas.drawRRect(RRect.fromLTRBR(5.25, 2.7, 18.75, 21.3, const Radius.circular(1.8)), frame);
      case 'mu':
        for (var i = 0; i < 3; i++) {
          canvas.drawPath(_muPath, Paint()..color = MuColors.signal);
          canvas
            ..translate(12, 12)
            ..rotate(2 * math.pi / 3)
            ..translate(-12, -12);
        }
      case 'local': // a chip
        final line = Paint()
          ..color = MuColors.ink3
          ..style = PaintingStyle.stroke
          ..strokeWidth = 1.8
          ..strokeCap = StrokeCap.round;
        canvas.drawRRect(RRect.fromLTRBR(6, 6, 18, 18, const Radius.circular(2.5)), line);
        canvas.drawRect(const Rect.fromLTRB(10, 10, 14, 14), line);
        for (final at in const [9.5, 14.5]) {
          canvas
            ..drawLine(Offset(at, 2.5), Offset(at, 6), line)
            ..drawLine(Offset(at, 18), Offset(at, 21.5), line)
            ..drawLine(Offset(2.5, at), Offset(6, at), line)
            ..drawLine(Offset(18, at), Offset(21.5, at), line);
        }
      default:
        canvas.drawCircle(const Offset(12, 12), 4, Paint()..color = MuColors.ink3);
    }
  }

  void _paintLogo(Canvas canvas, Size s, ModelLogo logo) {
    canvas
      ..scale(s.width / logo.side, s.height / logo.side)
      ..translate(-logo.origin, -logo.origin);
    final tint = logo.tint == null ? null : (light ? logo.tint!.$1 : logo.tint!.$2);
    final paths = _logoPaths[logo] ??= [
      for (final part in logo.parts) svgPath(part.d)..fillType = logo.evenOdd ? PathFillType.evenOdd : PathFillType.nonZero,
    ];
    for (final (i, part) in logo.parts.indexed) {
      canvas.drawPath(paths[i], Paint()..color = Color(part.color ?? tint!));
    }
  }

  @override
  bool shouldRepaint(_MarkPainter old) => old.p != p || old.light != light;
}

/// Parses the SVG path commands the logos use: M L H V C S Q A Z, absolute and relative.
Path svgPath(String d) {
  final path = Path();
  final tokens = RegExp(r'[a-zA-Z]|-?(?:\d+\.?\d*|\.\d+)').allMatches(d).map((m) => m[0]!).toList();
  var i = 0, x = 0.0, y = 0.0, sx = 0.0, sy = 0.0, cmd = '';
  double n() => double.parse(tokens[i++]);
  // The second control point of the last cubic, which S mirrors.
  Offset? control;
  while (i < tokens.length) {
    if (RegExp('[a-zA-Z]').hasMatch(tokens[i])) cmd = tokens[i++];
    final rel = cmd == cmd.toLowerCase();
    final ox = rel ? x : 0.0, oy = rel ? y : 0.0;
    final mirrored = control == null ? Offset(x, y) : Offset(2 * x - control.dx, 2 * y - control.dy);
    control = null;
    switch (cmd.toLowerCase()) {
      case 'm':
        path.moveTo(x = sx = ox + n(), y = sy = oy + n());
        cmd = rel ? 'l' : 'L'; // further pairs are lines
      case 'l':
        path.lineTo(x = ox + n(), y = oy + n());
      case 'h':
        path.lineTo(x = ox + n(), y);
      case 'v':
        path.lineTo(x, y = oy + n());
      case 'c':
        final x1 = ox + n(), y1 = oy + n();
        control = Offset(ox + n(), oy + n());
        path.cubicTo(x1, y1, control.dx, control.dy, x = ox + n(), y = oy + n());
      case 's':
        control = Offset(ox + n(), oy + n());
        path.cubicTo(mirrored.dx, mirrored.dy, control.dx, control.dy, x = ox + n(), y = oy + n());
      case 'q':
        path.quadraticBezierTo(ox + n(), oy + n(), x = ox + n(), y = oy + n());
      case 'a':
        final r = Radius.elliptical(n(), n());
        final rot = n(), large = n() != 0, sweep = n() != 0;
        path.arcToPoint(Offset(x = ox + n(), y = oy + n()), radius: r, rotation: rot, largeArc: large, clockwise: sweep);
      case 'z':
        path.close();
        x = sx;
        y = sy;
      default:
        throw FormatException('Unsupported path command $cmd');
    }
  }
  return path;
}

const String _claude =
    'm4.7144 15.9555 4.7174-2.6471.079-.2307-.079-.1275h-.2307l-.7893-.0486-2.6956-.0729-2.3375-.0971-2.2646-.121'
    '4-.5707-.1215-.5343-.7042.0546-.3522.4797-.3218.686.0608 1.5179.1032 2.2767.1578 1.6514.0972 2.4468.255h.388'
    '6l.0546-.1579-.1336-.0971-.1032-.0972L6.973 9.8356l-2.55-1.6879-1.3356-.9714-.7225-.4918-.3643-.4614-.1578-1'
    '.0078.6557-.7225.8803.0607.2246.0607.8925.686 1.9064 1.4754 2.4893 1.8336.3643.3035.1457-.1032.0182-.0728-.1'
    '64-.2733-1.3539-2.4467-1.445-2.4893-.6435-1.032-.17-.6194c-.0607-.255-.1032-.4674-.1032-.7285L6.287.1335 6.6'
    '997 0l.9957.1336.419.3642.6192 1.4147 1.0018 2.2282 1.5543 3.0296.4553.8985.2429.8318.091.255h.1579v-.1457l.'
    '1275-1.706.2368-2.0947.2307-2.6957.0789-.7589.3764-.9107.7468-.4918.5828.2793.4797.686-.0668.4433-.2853 1.85'
    '17-.5586 2.9021-.3643 1.9429h.2125l.2429-.2429.9835-1.3053 1.6514-2.0643.7286-.8196.85-.9046.5464-.4311h1.03'
    '21l.759 1.1293-.34 1.1657-1.0625 1.3478-.8804 1.1414-1.2628 1.7-.7893 1.36.0729.1093.1882-.0183 2.8535-.607 '
    '1.5421-.2794 1.8396-.3157.8318.3886.091.3946-.3278.8075-1.967.4857-2.3072.4614-3.4364.8136-.0425.0304.0486.0'
    '607 1.5482.1457.6618.0364h1.621l3.0175.2247.7892.522.4736.6376-.079.4857-1.2142.6193-1.6393-.3886-3.825-.910'
    '7-1.3113-.3279h-.1822v.1093l1.0929 1.0686 2.0035 1.8092 2.5075 2.3314.1275.5768-.3218.4554-.34-.0486-2.2039-'
    '1.6575-.85-.7468-1.9246-1.621h-.1275v.17l.4432.6496 2.3436 3.5214.1214 1.0807-.17.3521-.6071.2125-.6679-.121'
    '4-1.3721-1.9246L14.38 17.959l-1.1414-1.9428-.1397.079-.674 7.2552-.3156.3703-.7286.2793-.6071-.4614-.3218-.7'
    '468.3218-1.4753.3886-1.9246.3157-1.53.2853-1.9004.17-.6314-.0121-.0425-.1397.0182-1.4328 1.9672-2.1796 2.944'
    '6-1.7243 1.8456-.4128.164-.7164-.3704.0667-.6618.4008-.5889 2.386-3.0357 1.4389-1.882.929-1.0868-.0062-.1579'
    'h-.0546l-6.3385 4.1164-1.1293.1457-.4857-.4554.0608-.7467.2307-.2429 1.9064-1.3114Z';

const String _grok =
    'M3 8.2 12.2 21.5H16.3L7.1 8.2ZM7.1 15.6 3 21.5H7.1L9.1 18.5ZM16.9 2.5 9.9 12.7 11.9 15.7 21 2.5ZM17.6 9.4V21.5H21V4.5Z';

const String _gemini =
    'M20.616 10.835a14.147 14.147 0 0 1-4.45-3.001 14.111 14.111 0 0 1-3.678-6.452.503.503 0 0 0-.975 0 14.134 14'
    '.134 0 0 1-3.679 6.452 14.155 14.155 0 0 1-4.45 3.001c-.65.28-1.318.505-2.002.678a.502.502 0 0 0 0 .975c.684'
    '.172 1.35.397 2.002.677a14.147 14.147 0 0 1 4.45 3.001 14.112 14.112 0 0 1 3.679 6.453.502.502 0 0 0 .975 0c'
    '.172-.685.397-1.351.677-2.003a14.145 14.145 0 0 1 3.001-4.45 14.113 14.113 0 0 1 6.453-3.678.503.503 0 0 0 0'
    '-.975 13.245 13.245 0 0 1-2.003-.678z';
