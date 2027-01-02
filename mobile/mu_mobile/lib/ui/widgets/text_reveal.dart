import 'dart:math' as math;

import 'package:flutter/widgets.dart' show StringCharacters;

/// Advances visible text smoothly for a streaming reply so updates (which arrive ~3x/s) flow in
/// frame by frame instead of popping in whole.
///
/// - Empties any backlog in ~400 ms (faster for a large backlog, never more than ~800 ms behind).
/// - Always cuts on grapheme cluster boundaries (never inside a surrogate pair or emoji ZWJ sequence).
/// - Tracks a short trailing fade window ([fadeTail]) so the newest words soften in.
/// - Shows everything at once when initialized, flushed, or when earlier text was replaced instead of extended.
class StreamRevealer {
  StreamRevealer(String initial)
      : _target = initial,
        _visible = initial.length,
        _fadeStart = initial.length;

  /// Target time to empty the current backlog.
  static const double _catchUpSec = 0.38;

  /// Minimum reveal speed so tiny backlogs finish promptly.
  static const double _minCharsPerSec = 48.0;

  /// How long the trailing fade takes to reach full opacity.
  static const double _fadeSec = 0.16;

  /// Maximum trailing fade width (in UTF-16 code units) while actively streaming.
  static const int _maxFadeSpan = 24;

  String _target;
  int _visible;
  int _fadeStart;
  double _rate = 0;
  double _carry = 0;
  double _fadeCarry = 0;

  String get target => _target;
  int get visibleLength => _visible;

  /// True only while there is unrevealed text or trailing text still fading in.
  bool get hasBacklog => _visible < _target.length || _fadeStart < _visible;

  /// The prefix currently shown on screen.
  String get visibleText => _visible >= _target.length ? _target : _target.substring(0, _visible);

  /// Number of trailing UTF-16 code units in [visibleText] currently fading in.
  int get fadeTail => (_visible - _fadeStart).clamp(0, _visible);

  /// Updates the target string. When [animate] is false or earlier text was replaced instead of extended,
  /// snaps immediately to show everything at once.
  void update(String next, {required bool animate}) {
    if (next == _target) {
      if (!animate) flush();
      return;
    }
    final extended = _target.isEmpty || (next.length >= _target.length && next.startsWith(_target));
    _target = next;
    if (!animate || !extended || next.length < _visible) {
      flush();
      return;
    }
    final backlog = _target.length - _visible;
    _rate = math.max(_rate, math.max(backlog / _catchUpSec, _minCharsPerSec));
  }

  /// Shows all text immediately and clears any fade backlog.
  void flush() {
    _visible = _target.length;
    _fadeStart = _visible;
    _rate = 0;
    _carry = 0;
    _fadeCarry = 0;
  }

  /// Advances the reveal by [dt]. Returns true if [visibleText] or [fadeTail] changed.
  bool tick(Duration dt) {
    if (!hasBacklog) return false;
    final sec = dt.inMicroseconds / 1e6;
    if (sec <= 0) return false;

    final prevVisible = _visible;
    final prevFade = _fadeStart;

    final backlog = _target.length - _visible;
    if (backlog > 0) {
      final speed = math.max(_rate, math.max(backlog / _catchUpSec, _minCharsPerSec));
      _carry += speed * sec;
      final step = _carry.floor();
      if (step > 0) {
        _carry -= step;
        if (step >= backlog) {
          _visible = _target.length;
          _carry = 0;
        } else {
          _visible = advanceGraphemes(_target, _visible, step);
        }
      }
      // Keep the fade window bounded behind the leading edge while streaming.
      final floor = math.max(0, _visible - _maxFadeSpan);
      if (_fadeStart < floor) {
        _fadeStart = snapGraphemeAtOrAfter(_target, floor, _visible);
      }
    }

    // Advance the settled edge of the fade window toward _visible.
    final fadeBacklog = _visible - _fadeStart;
    if (fadeBacklog > 0) {
      final fadeSpeed = math.max(fadeBacklog / _fadeSec, 60.0);
      _fadeCarry += fadeSpeed * sec;
      final fStep = _fadeCarry.floor();
      if (fStep > 0) {
        _fadeCarry -= fStep;
        if (fStep >= fadeBacklog) {
          _fadeStart = _visible;
          _fadeCarry = 0;
        } else {
          _fadeStart = advanceGraphemes(_target, _fadeStart, fStep).clamp(0, _visible);
        }
      }
    }

    if (!hasBacklog) {
      _rate = 0;
      _carry = 0;
      _fadeCarry = 0;
    }
    return _visible != prevVisible || _fadeStart != prevFade;
  }

  /// Advances from [start] (which must be a grapheme boundary) by at least [minCodeUnits],
  /// landing on a whole grapheme cluster boundary (never splitting a surrogate pair or ZWJ emoji).
  static int advanceGraphemes(String text, int start, int minCodeUnits) {
    if (start >= text.length) return text.length;
    if (minCodeUnits <= 0) return start;
    var consumed = 0;
    for (final g in text.substring(start).characters) {
      consumed += g.length;
      if (consumed >= minCodeUnits) break;
    }
    return math.min(text.length, start + consumed);
  }

  /// Finds the nearest grapheme boundary in [text] at or after [index], clamped to [limit].
  static int snapGraphemeAtOrAfter(String text, int index, int limit) {
    if (index <= 0) return 0;
    if (index >= limit) return limit;
    // Walk back a small window to a safe ASCII/BMP non-combining start if possible, else 0.
    var anchor = math.max(0, index - 32);
    while (anchor > 0 && _isTrailSurrogate(text.codeUnitAt(anchor))) {
      anchor--;
    }
    var pos = anchor;
    for (final g in text.substring(anchor, limit).characters) {
      if (pos >= index) return pos;
      pos += g.length;
    }
    return limit;
  }

  static bool _isTrailSurrogate(int unit) => unit >= 0xDC00 && unit <= 0xDFFF;
}
