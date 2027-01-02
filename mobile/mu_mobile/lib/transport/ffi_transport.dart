import 'dart:async';
import 'dart:convert';
import 'dart:isolate';
import 'dart:typed_data';

import '../ffi/mu_remote.dart';
import '../protocol/protocol.dart';
import 'scheduler.dart';
import 'transport.dart';

/// The native surface `FfiTransport` needs (seam for tests; see [MuRemoteBinding]).
abstract class MuBinding {
  /// Connection attempt id of the latest [connect] (0 before the first).
  int get conn;

  /// Null when the attempt started, else an error message.
  String? connect(ConnectParams p);

  /// Sends one encoded command line. Null on success, else an error code
  /// (`too_large|not_connected|invalid_json|busy|closed`).
  String? send(String payload);

  /// One undecoded event line, or null when the queue is empty.
  String? pollRaw();

  /// Cancels and purges; no events follow.
  void disconnect();
}

/// Optional [MuBinding] capability: classified details of the last synchronous connect failure.
abstract interface class MuConnectDiagnostics {
  ConnectFailure? get lastConnectFailure;
}

/// Optional [MuBinding] capability: events as raw UTF-8 bytes, so a big snapshot is never
/// UTF-8-decoded on the UI isolate.
abstract interface class MuBytesBinding {
  Uint8List? pollBytes();
}

/// Optional [MuBinding] capability: cumulative UDP-level bytes sent + received in this process.
abstract interface class MuTrafficBinding {
  int bytesUsed();
}

/// [MuBinding] over the real `dart:ffi` client (its own poll loop is not used).
class MuRemoteBinding implements MuBinding, MuConnectDiagnostics, MuBytesBinding, MuTrafficBinding {
  MuRemoteBinding(this.client);
  final MuRemoteClient client;

  @override
  int get conn => client.conn;

  @override
  String? connect(ConnectParams p) => client.connect(
        ticket: p.ticket,
        deviceName: p.deviceName,
        keyDir: p.keyDir,
        appVersion: p.appVersion,
        caps: p.caps,
      );

  @override
  ConnectFailure? get lastConnectFailure => client.lastConnectFailure;

  @override
  String? send(String payload) => client.sendRaw(payload);

  @override
  String? pollRaw() => client.pollRaw();

  @override
  Uint8List? pollBytes() => client.pollBytes();

  @override
  int bytesUsed() => client.bytesUsed();

  @override
  void disconnect() => client.disconnect();
}

typedef BigJsonDecoder = Future<Object?> Function(String raw);

/// Decodes UTF-8 JSON bytes off the calling isolate.
typedef BigBytesDecoder = Future<Object?> Function(Uint8List raw);

/// Transport over the Rust FFI: own poll loop, replies correlated by id, large lines decoded
/// off the UI isolate (order preserved), events of older connections ignored.
class FfiTransport implements MuTransport, ConnectDiagnostics, TrafficStatsProvider {
  FfiTransport(
    this._binding, {
    MuScheduler scheduler = const SystemScheduler(),
    this.pollInterval = const Duration(milliseconds: 50),
    this.idlePollInterval = const Duration(milliseconds: 150),
    this.idleAfter = const Duration(seconds: 2),
    this.isolateThreshold = 64 * 1024,
    this.maxEventsPerTick = 32,
    BigJsonDecoder? bigDecoder,
    BigBytesDecoder? bigBytesDecoder,
  })  : _scheduler = scheduler,
        _lastActivity = scheduler.now(),
        _bigDecoder = bigDecoder ?? _isolateDecode,
        _bigBytesDecoder = bigBytesDecoder ?? _isolateDecodeBytes;

  final MuBinding _binding;
  final MuScheduler _scheduler;
  final Duration pollInterval;
  final Duration idlePollInterval;
  final Duration idleAfter;
  final int isolateThreshold;
  final int maxEventsPerTick;
  final BigJsonDecoder _bigDecoder;
  final BigBytesDecoder _bigBytesDecoder;

  ConnectFailure? _lastFailure;

  @override
  ConnectFailure? get lastConnectFailure => _lastFailure;

  @override
  int bytesUsed() {
    final b = _binding;
    return b is MuTrafficBinding ? (b as MuTrafficBinding).bytesUsed() : 0;
  }

  final StreamController<TransportEvent> _events = StreamController<TransportEvent>.broadcast();
  final Map<String, Completer<Reply>> _pending = {};
  Timer? _pollTimer;
  Duration? _currentPollInterval;
  DateTime _lastActivity;
  bool _ticking = false;
  bool _disposed = false;
  int _seq = 1;

  /// Bumped on connect/disconnect: work started under an older generation is discarded.
  int _gen = 0;

  /// Previously decoded `active_session.entries` Maps for `_same` reconstruction on this connection.
  String _lastEntriesSessionId = '';
  List<Map<String, dynamic>> _lastEntries = const [];

  void _resetEntryCache() {
    _lastEntriesSessionId = '';
    _lastEntries = const [];
  }

  static Future<Object?> _isolateDecode(String raw) => Isolate.run(() => jsonDecode(raw));

  /// UTF-8 decode + JSON decode both happen in the worker isolate; the bytes move without a copy.
  static Future<Object?> _isolateDecodeBytes(Uint8List raw) {
    final t = TransferableTypedData.fromList([raw]);
    return Isolate.run(() => jsonDecode(utf8.decode(t.materialize().asUint8List())));
  }

  @override
  Stream<TransportEvent> get events => _events.stream;

  @override
  Future<String?> connect(ConnectParams params) async {
    _gen++;
    _resetEntryCache();
    _failPending('disconnected');
    _lastFailure = null;
    final err = _binding.connect(params);
    if (err != null) {
      final b = _binding;
      _lastFailure = (b is MuConnectDiagnostics ? (b as MuConnectDiagnostics).lastConnectFailure : null) ??
          ConnectFailure(kind: 'network', error: err);
    }
    _lastActivity = _scheduler.now();
    _setPollInterval(_hidden ? hiddenPollInterval : pollInterval);
    return err;
  }

  void _setPollInterval(Duration d) {
    if (_pollTimer != null && _currentPollInterval == d) return;
    _pollTimer?.cancel();
    _currentPollInterval = d;
    _pollTimer = _scheduler.periodic(d, _pollTick);
  }

  /// With the app off screen once a second is enough for alerts, and saves battery with "Stay connected" on. The
  /// native queue keeps only the newest snapshot meanwhile.
  static const hiddenPollInterval = Duration(seconds: 1);
  bool _hidden = false;

  set hidden(bool v) {
    if (_hidden == v) return;
    _hidden = v;
    if (_pollTimer == null) return;
    if (v) {
      _setPollInterval(hiddenPollInterval);
    } else {
      _lastActivity = _scheduler.now();
      _setPollInterval(pollInterval);
      _pollTick();
    }
  }

  /// Synchronous timer callback: allocates nothing when the native queue is empty.
  void _pollTick() {
    if (_ticking || _disposed) return;
    final first = _pollOne();
    if (first == null) {
      if (!_hidden &&
          _currentPollInterval != idlePollInterval &&
          _scheduler.now().difference(_lastActivity) >= idleAfter) {
        _setPollInterval(idlePollInterval);
      }
      return;
    }
    _lastActivity = _scheduler.now();
    if (!_hidden && _currentPollInterval != pollInterval) {
      _setPollInterval(pollInterval);
    }
    final pending = _drainFrom(first);
    if (pending != null) unawaited(pending);
  }

  Object? _pollOne() {
    final b = _binding;
    return b is MuBytesBinding ? (b as MuBytesBinding).pollBytes() : b.pollRaw();
  }

  bool _isBig(Object raw) => raw is Uint8List ? raw.length > isolateThreshold : (raw as String).length > isolateThreshold;

  Object? _decodeSync(Object raw) =>
      raw is Uint8List ? jsonDecode(utf8.decode(raw)) : jsonDecode(raw as String);

  Future<Object?> _decodeAsync(Object raw) =>
      raw is Uint8List ? _bigBytesDecoder(raw) : _bigDecoder(raw as String);

  /// Drains up to [maxEventsPerTick] starting from [first]. Stays completely synchronous when all
  /// events are below [isolateThreshold]; returns a Future only if an off-isolate decode is needed.
  Future<void>? _drainFrom(Object first) {
    _ticking = true;
    final gen = _gen;
    Object? cur = first;
    for (var i = 0; i < maxEventsPerTick; i++) {
      if (gen != _gen || cur == null) break;
      if (_isBig(cur)) {
        return _drainAsyncContinuation(cur, i, gen);
      }
      try {
        final decoded = _decodeSync(cur);
        if (gen == _gen && decoded is Map) _handle(asMap(decoded));
      } catch (_) {
        if (gen == _gen && _rawLooksLikeSnapshot(cur)) {
          _loseConnection(code: 'decode_failed', error: 'Failed to decode snapshot');
        }
      }
      if (i + 1 >= maxEventsPerTick || gen != _gen) break;
      cur = _pollOne();
    }
    _ticking = false;
    return null;
  }

  Future<void> _drainAsyncContinuation(Object bigFirst, int startIdx, int gen) async {
    try {
      Object? cur = bigFirst;
      for (var i = startIdx; i < maxEventsPerTick; i++) {
        if (gen != _gen || cur == null) break;
        final big = _isBig(cur);
        Object? decoded;
        var failed = false;
        try {
          decoded = big ? await _decodeAsync(cur) : _decodeSync(cur);
        } catch (_) {
          failed = true;
        }
        if (gen != _gen) break;
        if (failed) {
          if (big || _rawLooksLikeSnapshot(cur)) {
            _loseConnection(code: 'decode_failed', error: 'Failed to decode snapshot');
          }
        } else if (decoded is Map) {
          _handle(asMap(decoded));
        } else if (big) {
          _loseConnection(code: 'decode_failed', error: 'Failed to decode snapshot');
        }
        if (i + 1 >= maxEventsPerTick || gen != _gen) break;
        cur = _pollOne();
      }
    } finally {
      _ticking = false;
    }
  }

  bool _rawLooksLikeSnapshot(Object raw) {
    final s = raw is Uint8List ? utf8.decode(raw, allowMalformed: true) : raw as String;
    return s.contains('"snapshot"');
  }

  /// Drops the current connection and reports a retryable network disconnect so the controller
  /// reconnects and resets both sides' snapshot diff state.
  void _loseConnection({required String code, required String error}) {
    _gen++;
    _resetEntryCache();
    _pollTimer?.cancel();
    _pollTimer = null;
    _currentPollInterval = null;
    _binding.disconnect();
    _failPending('disconnected');
    _emit(StatusEvent(
      state: 'disconnected',
      kind: 'network',
      code: code,
      error: error,
      retryable: true,
      reason: 'network',
    ));
  }

  /// One poll pass (public so tests can drive it deterministically).
  Future<void> pump() {
    if (_ticking || _disposed) return Future<void>.value();
    final first = _pollOne();
    if (first == null) return Future<void>.value();
    _lastActivity = _scheduler.now();
    if (!_hidden && _pollTimer != null && _currentPollInterval != pollInterval) {
      _setPollInterval(pollInterval);
    }
    return _drainFrom(first) ?? Future<void>.value();
  }

  void _handle(Map<String, dynamic> ev) {
    final c = ev['conn'];
    if (c is int && c != _binding.conn) return; // stale connection
    switch (asStr(ev['type'])) {
      case 'reply':
        final id = asStr(ev['id']);
        final comp = _pending.remove(id);
        if (comp != null && !comp.isCompleted) comp.complete(Reply.fromData(ev['data']));
      case 'status':
        final ev2 = StatusEvent(
          state: asStr(ev['state']),
          host: asStr(ev['host']),
          kind: asStr(ev['kind']),
          code: asStr(ev['code']),
          error: asStr(ev['error']),
          retryable: asBool(ev['retryable'], true),
          reason: asStr(ev['reason']),
        );
        if (ev2.isTerminal) {
          _resetEntryCache();
          _failPending('disconnected');
        }
        _emit(ev2);
      case 'welcome':
        _resetEntryCache();
        _emit(WelcomeEvent(host: asStr(ev['host']), caps: Caps.parse(ev)));
      case 'snapshot':
        final d = ev['data'];
        if (d is Map) {
          final data = asMap(d);
          if (!_reconstructEntries(data)) {
            _loseConnection(code: 'snapshot_desync', error: 'Snapshot cache out of sync');
            return;
          }
          _emit(SnapshotEvent(data));
        }
      case 'error':
        _emit(ErrorEvent(
          kind: asStr(ev['kind']),
          code: asStr(ev['code']),
          error: asStr(ev['error']),
          retryable: asBool(ev['retryable'], true),
        ));
      default:
        _emit(OtherEvent(ev));
    }
  }

  /// Replaces `{"_same": index}` entries in `data.active_session.entries` with the previously
  /// decoded Map instance from [_lastEntries]. Returns false if an index is missing.
  bool _reconstructEntries(Map<String, dynamic> data) {
    final activeRaw = data['active_session'];
    if (activeRaw is! Map) {
      _resetEntryCache();
      return true;
    }
    final active = asMap(activeRaw);
    if (!identical(active, activeRaw)) data['active_session'] = active;
    final sid = asStr(active['id'], asStr(data['active_session_id']));
    if (sid != _lastEntriesSessionId) {
      _lastEntriesSessionId = sid;
      _lastEntries = const [];
    }
    final rawEntries = active['entries'];
    if (rawEntries is! List) return true;
    final rebuilt = <dynamic>[];
    final nextCache = <Map<String, dynamic>>[];
    for (final item in rawEntries) {
      if (item is Map && item.length == 1 && item.containsKey('_same')) {
        final idx = item['_same'];
        if (idx is int && idx >= 0 && idx < _lastEntries.length) {
          final prevMap = _lastEntries[idx];
          rebuilt.add(prevMap);
          nextCache.add(prevMap);
        } else {
          return false;
        }
      } else if (item is Map) {
        final m = asMap(item);
        rebuilt.add(m);
        nextCache.add(m);
      } else {
        rebuilt.add(item);
      }
    }
    active['entries'] = rebuilt;
    _lastEntries = nextCache;
    return true;
  }

  void _emit(TransportEvent e) {
    if (!_events.isClosed) _events.add(e);
  }

  @override
  Future<Reply> request(String action, Map<String, dynamic> params,
      {Duration timeout = const Duration(seconds: 20)}) async {
    _lastActivity = _scheduler.now();
    if (!_hidden && _pollTimer != null && _currentPollInterval != pollInterval) {
      _setPollInterval(pollInterval);
    }
    final id = 't-${_seq++}';
    final comp = Completer<Reply>();
    _pending[id] = comp;
    final gen = _gen;
    final timer = _scheduler.timer(timeout, () {
      if (_pending.remove(id) != null && !comp.isCompleted) comp.complete(Reply.failure('timeout'));
    });
    String payload;
    try {
      final message = {'id': id, 'action': action, 'params': params};
      payload = _looksBig(params) ? await _encodeInIsolate(message) : jsonEncode(message);
    } catch (_) {
      _pending.remove(id);
      timer.cancel();
      return Reply.failure('invalid_json');
    }
    if (gen != _gen || _disposed) {
      // Disconnected while encoding: _failPending already completed it.
      if (_pending.remove(id) != null && !comp.isCompleted) comp.complete(Reply.failure('disconnected'));
    } else {
      final err = _binding.send(payload);
      if (err != null && _pending.remove(id) != null && !comp.isCompleted) {
        comp.complete(Reply.failure(err));
      }
    }
    try {
      return await comp.future;
    } finally {
      timer.cancel();
    }
  }

  /// Static on purpose: a closure inside [request] would also carry its completer and timer to the isolate,
  /// which Dart refuses to send.
  static Future<String> _encodeInIsolate(Map<String, dynamic> message) => Isolate.run(() => jsonEncode(message));

  static bool _looksBig(Map<String, dynamic> params) {
    final att = params['attachments'];
    if (att is List && att.isNotEmpty) return true;
    final b = params['base64_data'];
    return b is String && b.length > 32 * 1024;
  }

  void _failPending(String error) {
    if (_pending.isEmpty) return;
    final all = List<Completer<Reply>>.of(_pending.values);
    _pending.clear();
    for (final c in all) {
      if (!c.isCompleted) c.complete(Reply.failure(error));
    }
  }

  @override
  Future<void> disconnect() async {
    _gen++;
    _resetEntryCache();
    _pollTimer?.cancel();
    _pollTimer = null;
    _currentPollInterval = null;
    _binding.disconnect();
    _failPending('disconnected');
  }

  @override
  void dispose() {
    _disposed = true;
    _gen++;
    _resetEntryCache();
    _pollTimer?.cancel();
    _pollTimer = null;
    _currentPollInterval = null;
    _binding.disconnect();
    _failPending('disconnected');
    _events.close();
  }
}
