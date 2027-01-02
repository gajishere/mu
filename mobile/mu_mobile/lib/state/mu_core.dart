import 'dart:async';
import 'dart:io';

import 'package:flutter/widgets.dart';
import 'package:path_provider/path_provider.dart';

import '../ffi/mu_remote.dart';
import '../protocol/protocol.dart';
import '../transport/ffi_transport.dart';
import '../transport/scheduler.dart';
import '../transport/transport.dart';
import 'app_version.dart';
import 'connection_controller.dart';
import 'notification_service.dart';
import 'session_store.dart';
import 'ticket_store.dart';

/// Wires transport + connection controller + session store + notifications and the app
/// lifecycle. The UI creates one with [MuCore.create] and passes it down.
class MuCore with WidgetsBindingObserver {
  MuCore({
    required this.transport,
    required this.connection,
    required this.store,
    required this.notifications,
    required this.tickets,
    MuScheduler scheduler = const SystemScheduler(),
  }) : _scheduler = scheduler {
    store.snapshot.addListener(_onSnapshot);
    connection.addListener(_onConnection);
    notifications.stayConnected.addListener(_onStayChanged);
    _evSub = transport.events.listen(_onTransportEvent);
  }

  final MuTransport transport;
  final ConnectionController connection;
  final SessionStore store;
  final NotificationService notifications;
  final TicketStore tickets;
  final MuScheduler _scheduler;
  late final StreamSubscription<TransportEvent> _evSub;

  /// Light or dark as the user chose it; null follows the phone.
  final ValueNotifier<Brightness?> appearance = ValueNotifier<Brightness?>(null);
  static const prefAppearance = 'mu_appearance';

  /// Bytes transferred (UDP level) during the current calendar month.
  final ValueNotifier<int> dataUsedThisMonth = ValueNotifier<int>(0);
  static const prefDataUsage = 'mu_data_usage';
  String _usageMonth = '';
  int _storedMonthBytes = 0;
  int _lastSampledNativeBytes = 0;
  DateTime? _lastUsageSavedAt;
  bool _usageDirty = false;

  static String _monthKey(DateTime t) => '${t.year}-${t.month.toString().padLeft(2, '0')}';

  /// Formats a byte count for display (e.g. `'12.4 MB'`).
  static String formatDataUsage(int bytes) {
    if (bytes < 1024) return '$bytes B';
    if (bytes < 1024 * 1024) return '${(bytes / 1024).toStringAsFixed(1)} KB';
    if (bytes < 1024 * 1024 * 1024) return '${(bytes / (1024 * 1024)).toStringAsFixed(1)} MB';
    return '${(bytes / (1024 * 1024 * 1024)).toStringAsFixed(2)} GB';
  }

  int _readNativeBytes() {
    final t = transport;
    return t is TrafficStatsProvider ? (t as TrafficStatsProvider).bytesUsed() : 0;
  }

  /// Refreshes [dataUsedThisMonth] from the native transport and persists at most once a minute
  /// (or immediately when [forceSave] is true).
  void refreshDataUsage({bool forceSave = false}) {
    if (_disposed) return;
    final now = _scheduler.now();
    final month = _monthKey(now);
    final native = _readNativeBytes();
    final delta = native >= _lastSampledNativeBytes ? native - _lastSampledNativeBytes : native;
    _lastSampledNativeBytes = native;
    if (_usageMonth.isEmpty) {
      _usageMonth = month;
    } else if (_usageMonth != month) {
      _usageMonth = month;
      _storedMonthBytes = 0;
      _usageDirty = true;
    }
    if (delta > 0) {
      _storedMonthBytes += delta;
      _usageDirty = true;
    }
    dataUsedThisMonth.value = _storedMonthBytes;
    final due = forceSave ||
        _lastUsageSavedAt == null ||
        now.difference(_lastUsageSavedAt!) >= const Duration(minutes: 1);
    if (_usageDirty && due) {
      _usageDirty = false;
      _lastUsageSavedAt = now;
      unawaited(tickets.saveText(prefDataUsage, '$_usageMonth $_storedMonthBytes'));
    }
  }

  Future<void> _loadDataUsage() async {
    final raw = (await tickets.loadText(prefDataUsage)).trim();
    if (_disposed) return;
    final now = _scheduler.now();
    final month = _monthKey(now);
    _usageMonth = month;
    final parts = raw.split(' ');
    if (parts.length == 2 && parts[0] == month) {
      _storedMonthBytes = int.tryParse(parts[1]) ?? 0;
    } else {
      _storedMonthBytes = 0;
    }
    refreshDataUsage();
  }

  Future<void> setAppearance(Brightness? b) async {
    appearance.value = b;
    await tickets.saveText(prefAppearance, b?.name ?? '');
  }

  /// Set when the native library could not be loaded (the UI should show it instead of pairing).
  String? initError;

  bool _foreground = true;
  bool _hidden = false;
  bool _desktopHasWatch = false;
  bool _disposed = false;
  bool _started = false;
  ConnState _lastState = ConnState.unpaired;

  /// Session of a tapped notification, held until the first connected snapshot can honour it.
  String? _pendingSession;
  bool _gotSnapshot = false;

  /// A notification tap (or the launch notification): selects [sessionId] now when connected,
  /// else as soon as the first snapshot of the connection arrived. Applied once.
  void openSession(String sessionId) {
    if (_disposed || sessionId.isEmpty) return;
    _pendingSession = _tapped = sessionId;
    openRequests.value++;
    _flushPendingSession();
  }

  String? _tapped;

  /// The session of the last notification tap that no screen handled yet (one call per tap gets it).
  String? takeTapped() {
    final t = _tapped;
    _tapped = null;
    return t;
  }

  /// Counts [openSession] calls: the home screen listens and opens the session on every tap.
  final ValueNotifier<int> openRequests = ValueNotifier<int>(0);

  /// The session still waiting for a connection (null when none).
  String? get pendingSession => _pendingSession;

  void _flushPendingSession() {
    final sid = _pendingSession;
    if (sid == null || _disposed || !_gotSnapshot || !connection.isConnected) return;
    _pendingSession = null;
    if (store.activeId.value != sid) unawaited(store.openSession(sid));
  }

  /// Production wiring (FFI transport, SharedPreferences tickets, plugin notifications).
  /// Never throws: a missing native library yields [initError] and an inert transport.
  static Future<MuCore> create({
    MuTransport? transport,
    TicketStore? tickets,
    NotificationService? notifications,
    MuScheduler scheduler = const SystemScheduler(),
    Future<String> Function()? keyDir,
    String appVersion = kAppVersion,
  }) async {
    String? initError;
    var tr = transport;
    if (tr == null) {
      try {
        tr = FfiTransport(MuRemoteBinding(MuRemoteClient.load()), scheduler: scheduler);
      } on MuAbiMismatch catch (e) {
        initError = e.message;
        tr = _InertTransport(initError);
      } catch (e) {
        initError = 'Native Iroh transport failed to initialize ($e).';
        tr = _InertTransport(initError);
      }
    }
    final store = SessionStore(transport: tr, scheduler: scheduler);
    final tk = tickets ?? PrefsTicketStore();
    final conn = ConnectionController(
      transport: tr,
      tickets: tk,
      keyDir: keyDir ?? () async => (await getApplicationDocumentsDirectory()).path,
      scheduler: scheduler,
      deviceName: Platform.isAndroid ? 'Android Phone' : 'mu Mobile',
      appVersion: appVersion,
      probe: () => store.send(MuCommand.state(), timeout: const Duration(seconds: 5)),
    );
    final notif = notifications ?? NotificationService(tickets: tk, scheduler: scheduler);
    final core = MuCore(
      transport: tr,
      connection: conn,
      store: store,
      notifications: notif,
      tickets: tk,
      scheduler: scheduler,
    )..initError = initError;
    return core;
  }

  /// Loads settings, restores the stored ticket and connects. Call once after [create].
  Future<void> start() async {
    if (_started || _disposed) return;
    _started = true;
    WidgetsBinding.instance.addObserver(this);
    appearance.value = Brightness.values.asNameMap()[await tickets.loadText(prefAppearance)];
    await _loadDataUsage();
    // The launch-notification tap is held in [openSession] until the connection delivers its
    // first snapshot (selecting before that would be refused as `not_connected`).
    unawaited(notifications.init(onOpenSession: openSession).whenComplete(() {
      _notificationsReady = true;
      if (_gotSnapshot) _onSnapshot();
    }));
    if (_disposed || initError != null) return;
    await connection.init();
  }

  /// Alerts wait until it is known which ones were already shown and what the user turned off.
  bool _notificationsReady = false;

  /// Forgets the desktop: disconnects, clears the ticket and all cached state.
  Future<void> forget() async {
    _pendingSession = null;
    _gotSnapshot = false;
    if (notifications.stayConnected.value) await notifications.setStayConnected(false);
    await connection.forget();
    store.reset();
    notifications.resetPolicy();
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (_disposed) return;
    final fg = state == AppLifecycleState.resumed;
    _foreground = fg;
    connection.setForeground(fg);
    final nextHidden = state == AppLifecycleState.hidden || state == AppLifecycleState.paused
        ? true
        : (fg ? false : _hidden);
    final hiddenChanged = nextHidden != _hidden;
    _hidden = nextHidden;
    final t = transport;
    if (t is FfiTransport) t.hidden = _hidden;
    if (hiddenChanged) {
      if (_desktopHasWatch && connection.isConnected) {
        unawaited(transport.request('watch', {'on': !_hidden}));
      }
      if (_hidden) refreshDataUsage(forceSave: true);
    }
    if (fg) unawaited(notifications.onForeground());
  }

  void _onTransportEvent(TransportEvent e) {
    if (_disposed) return;
    if (e is WelcomeEvent) {
      _desktopHasWatch = e.caps.watch;
      if (_desktopHasWatch && _hidden) {
        unawaited(transport.request('watch', const {'on': false}));
      }
    }
  }

  void _onSnapshot() {
    if (_disposed) return;
    _gotSnapshot = true;
    refreshDataUsage();
    if (_notificationsReady) notifications.onSnapshot(store.current, foreground: _foreground);
    _flushPendingSession();
  }

  void _onConnection() {
    if (_disposed) return;
    final s = connection.state;
    if (s != _lastState) {
      _lastState = s;
      notifications.updateConnection(connected: s == ConnState.connected, host: connection.host);
      notifications.onConnectionPhase(s, foreground: _foreground);
      _flushPendingSession();
    }
  }

  void _onStayChanged() {
    if (_disposed) return;
    connection.setKeepAlive(notifications.stayConnected.value);
    notifications.updateConnection(connected: connection.isConnected, host: connection.host);
  }

  void dispose() {
    if (_disposed) return;
    refreshDataUsage(forceSave: true);
    _disposed = true;
    _pendingSession = null;
    WidgetsBinding.instance.removeObserver(this);
    unawaited(_evSub.cancel());
    store.snapshot.removeListener(_onSnapshot);
    connection.removeListener(_onConnection);
    notifications.stayConnected.removeListener(_onStayChanged);
    dataUsedThisMonth.dispose();
    connection.dispose();
    store.dispose();
    notifications.dispose();
    transport.dispose();
  }
}

/// Used when the native library is missing: every request fails, connect reports the cause.
class _InertTransport implements MuTransport {
  _InertTransport(this.reason);
  final String reason;

  @override
  Stream<TransportEvent> get events => const Stream<TransportEvent>.empty();
  @override
  Future<String?> connect(ConnectParams params) async => reason;
  @override
  Future<Reply> request(String action, Map<String, dynamic> params,
          {Duration timeout = const Duration(seconds: 20)}) async =>
      Reply.failure('not_connected');
  @override
  Future<void> disconnect() async {}
  @override
  void dispose() {}
}
