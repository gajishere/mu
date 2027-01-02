import 'dart:async';
import 'dart:math' as math;

import '../material.dart';
import '../motion.dart';
import '../theme.dart';
import 'provider_mark.dart';

/// Rebuilds [builder] once a second (only this subtree). Stops while the tab is hidden.
class LiveClock extends StatefulWidget {
  const LiveClock({super.key, required this.builder, this.active = true, this.interval = const Duration(seconds: 1)});

  final WidgetBuilder builder;
  final bool active;
  final Duration interval;

  @override
  State<LiveClock> createState() => _LiveClockState();
}

class _LiveClockState extends State<LiveClock> {
  Timer? _t;

  @override
  void initState() {
    super.initState();
    _sync();
  }

  @override
  void didUpdateWidget(LiveClock old) {
    super.didUpdateWidget(old);
    _sync();
  }

  void _sync() {
    if (widget.active && _t == null) {
      _t = Timer.periodic(widget.interval, (_) {
        if (mounted && TickerMode.valuesOf(context).enabled) setState(() {});
      });
    } else if (!widget.active) {
      _t?.cancel();
      _t = null;
    }
  }

  @override
  void dispose() {
    _t?.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => widget.builder(context);
}

/// Shared low-rate beat. Only runs while something listens, so an idle screen schedules zero frames.
class _Beat extends ChangeNotifier {
  _Beat(this.step);
  static final _Beat slow = _Beat(const Duration(milliseconds: 100)); // 10 Hz for pulse dots
  static final _Beat soft = _Beat(const Duration(milliseconds: 34)); // ~29 Hz (<= 30 redraws/s) for shimmer & mark

  final Duration step;
  Timer? _t;
  int _n = 0;

  double get seconds => _n * step.inMilliseconds / 1000.0;

  @override
  void addListener(VoidCallback listener) {
    super.addListener(listener);
    _t ??= Timer.periodic(step, (_) {
      _n++;
      notifyListeners();
    });
  }

  @override
  void removeListener(VoidCallback listener) {
    super.removeListener(listener);
    if (hasListeners) return;
    _t?.cancel();
    _t = null;
    _n = 0;
  }

  /// Up from [low] to 1 and back, [half] each way.
  double opacity(double low, Duration half) {
    final t = (_n * step.inMilliseconds / half.inMilliseconds) % 2;
    return low + (1 - low) * (t < 1 ? t : 2 - t);
  }
}

bool _canAnimate(BuildContext context) =>
    MediaQuery.maybeDisableAnimationsOf(context) != true && TickerMode.valuesOf(context).enabled;

/// Fades [child] on the shared 10 Hz beat; static in a hidden tab and when the system asks to reduce motion.
class _Pulse extends StatelessWidget {
  const _Pulse({required this.low, required this.half, required this.child});
  final double low;
  final Duration half;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    if (!_canAnimate(context)) return child;
    return RepaintBoundary(
      child: ListenableBuilder(
        listenable: _Beat.slow,
        builder: (_, child) => Opacity(opacity: _Beat.slow.opacity(low, half), child: child),
        child: child,
      ),
    );
  }
}

/// A dot that gently pulses (opacity only), inside its own RepaintBoundary.
class PulseDot extends StatelessWidget {
  const PulseDot({super.key, required this.color, this.size = 8});
  final Color color;
  final double size;

  @override
  Widget build(BuildContext context) => _Pulse(
        low: 0.35,
        half: const Duration(milliseconds: 1100),
        child: Container(width: size, height: size, decoration: BoxDecoration(color: color, shape: BoxShape.circle)),
      );
}

/// "Thinking…" with a soft light sweep over the letters. At most ~30 redraws/s inside a RepaintBoundary;
/// static with reduced motion and stopped in hidden tabs.
class ThinkingShimmer extends StatelessWidget {
  const ThinkingShimmer(this.text, {super.key, this.style});
  final String text;
  final TextStyle? style;

  @override
  Widget build(BuildContext context) {
    final st = style ?? MuText.bodySmall.copyWith(color: MuColors.ink3);
    final child = Text(text, style: st);
    if (!_canAnimate(context)) return child;
    return RepaintBoundary(
      child: ListenableBuilder(
        listenable: _Beat.soft,
        child: Text(text, style: st.copyWith(color: const Color(0xFFFFFFFF))),
        builder: (_, child) {
          final phase = (_Beat.soft.seconds / 1.6) % 1.0;
          final c = -0.5 + phase * 2.0; // sweeps left to right across [-0.5, 1.5]
          final base = st.color ?? MuColors.ink3;
          final hi = MuColors.ink1;
          return ShaderMask(
            blendMode: BlendMode.srcIn,
            shaderCallback: (bounds) => LinearGradient(
              begin: Alignment.centerLeft,
              end: Alignment.centerRight,
              colors: [base, hi, base],
              stops: [(c - 0.3).clamp(0.0, 1.0), c.clamp(0.0, 1.0), (c + 0.3).clamp(0.0, 1.0)],
            ).createShader(bounds),
            child: child,
          );
        },
      ),
    );
  }
}

/// The model's own mark gently breathing and turning at the end of a streaming reply.
/// Settles and fades out when [active] turns false. At most ~30 redraws/s, inside a RepaintBoundary,
/// static with reduced motion, stopped in hidden tabs.
class StreamCaret extends StatefulWidget {
  const StreamCaret({
    super.key,
    this.provider = '',
    this.model = '',
    this.active = true,
    this.size = 15,
    this.onSettled,
  });

  final String provider, model;
  final bool active;
  final double size;
  final VoidCallback? onSettled;

  @override
  State<StreamCaret> createState() => _StreamCaretState();
}

class _StreamCaretState extends State<StreamCaret> with SingleTickerProviderStateMixin {
  late final AnimationController _settle = AnimationController(
    vsync: this,
    duration: const Duration(milliseconds: 240),
    value: 1,
  )..addStatusListener((s) {
      if (s.isDismissed && !widget.active) widget.onSettled?.call();
    });
  bool _started = false;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (_started) return;
    _started = true;
    if (!widget.active) {
      if (MediaQuery.maybeDisableAnimationsOf(context) == true) {
        _settle.value = 0;
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (mounted && !widget.active) widget.onSettled?.call();
        });
      } else {
        _settle.reverse(from: 1);
      }
    }
  }

  @override
  void didUpdateWidget(StreamCaret old) {
    super.didUpdateWidget(old);
    if (old.active == widget.active) return;
    if (widget.active) {
      _settle.stop();
      _settle.value = 1;
    } else if (MediaQuery.maybeDisableAnimationsOf(context) == true) {
      _settle.value = 0;
      widget.onSettled?.call();
    } else {
      _settle.reverse(from: _settle.value);
    }
  }

  @override
  void dispose() {
    _settle.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final mark = ProviderMark(provider: widget.provider, model: widget.model, size: widget.size);
    final animate = _canAnimate(context);
    final Widget body;
    if (widget.active && animate) {
      body = ListenableBuilder(
        listenable: _Beat.soft,
        child: mark,
        builder: (_, child) {
          final t = _Beat.soft.seconds;
          final breath = 0.5 + 0.5 * math.sin(t * 2 * math.pi / 1.8);
          final scale = 0.92 + 0.14 * breath;
          final opacity = 0.72 + 0.28 * breath;
          final angle = t * 2 * math.pi / 4.2;
          return Opacity(
            opacity: opacity,
            child: Transform.rotate(
              angle: angle,
              child: Transform.scale(scale: scale, child: child),
            ),
          );
        },
      );
    } else if (!widget.active) {
      body = AnimatedBuilder(
        animation: _settle,
        child: mark,
        builder: (_, child) {
          final v = kSettle.transform(_settle.value);
          return Opacity(
            opacity: v,
            child: Transform.scale(scale: 0.84 + 0.16 * v, child: child),
          );
        },
      );
    } else {
      body = mark;
    }
    return RepaintBoundary(
      child: Align(
        alignment: Alignment.centerLeft,
        widthFactor: 1,
        heightFactor: 1,
        child: Semantics(
          label: widget.active ? 'Reply is streaming' : null,
          child: body,
        ),
      ),
    );
  }
}
