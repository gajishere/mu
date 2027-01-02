import 'dart:async';
import 'dart:ui' show AppLifecycleState;

import 'package:flutter_test/flutter_test.dart';
import 'package:mu_mobile/protocol/protocol.dart';
import 'package:mu_mobile/state/connection_controller.dart';
import 'package:mu_mobile/state/mu_core.dart';
import 'package:mu_mobile/state/notification_backend.dart';
import 'package:mu_mobile/transport/transport.dart';
import 'package:mu_mobile/state/notification_service.dart';
import 'package:mu_mobile/state/session_store.dart';
import 'package:mu_mobile/state/ticket_store.dart';
import 'package:mu_mobile/transport/fake_transport.dart';
import 'package:mu_mobile/transport/scheduler.dart';

import 'support/ext_backend.dart';
import 'support/samples.dart';

class _LogBackend extends ExtBackend {
  _LogBackend(this.log);
  final List<String> log;
  @override
  Future<void> init(void Function(String sessionId) onTap) async {
    log.add('notifications.init');
    await gate?.future;
  }

  /// Holds [init] until completed.
  Completer<void>? gate;
}

class _LogTickets extends MemoryTicketStore {
  _LogTickets(this.log, {super.ticket});
  final List<String> log;
  @override
  Future<String?> loadTicket() async {
    log.add('tickets.load');
    return super.loadTicket();
  }
}

class _TrafficFakeTransport extends FakeTransport implements TrafficStatsProvider {
  int bytes = 0;
  @override
  int bytesUsed() => bytes;
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  late _TrafficFakeTransport tr;
  late FakeScheduler sched;
  late _LogBackend be;
  late List<String> log;
  late MuCore core;

  Future<void> settle() => Future<void>.delayed(Duration.zero);

  MuCore build({String? launch, String? ticket = 'T', bool stay = false}) {
    log = [];
    tr = _TrafficFakeTransport();
    sched = FakeScheduler();
    be = _LogBackend(log)..launch = launch;
    final tickets = _LogTickets(log, ticket: ticket)..stayConnected = stay;
    final store = SessionStore(transport: tr, scheduler: sched);
    return MuCore(
      transport: tr,
      store: store,
      tickets: tickets,
      scheduler: sched,
      connection: ConnectionController(
        transport: tr,
        tickets: tickets,
        keyDir: () async => '/k',
        scheduler: sched,
        probe: () => store.send(MuCommand.state(), timeout: const Duration(seconds: 5)),
      ),
      notifications: NotificationService(tickets: tickets, backend: be, scheduler: sched),
    );
  }

  tearDown(() => core.dispose());

  test('start: notifications and the connection are both started, once', () async {
    core = build();
    await core.start();
    expect(log, ['notifications.init', 'tickets.load']);
    expect(tr.connectCalls.length, 1);
    // starting again is a no-op
    await core.start();
    expect(tr.connectCalls.length, 1);
  });

  test('slow notification plugins do not hold back the connection, and no missed alert is lost', () async {
    core = build();
    be
      ..gate = Completer()
      ..current = NotifPermission.granted;
    await core.tickets.saveText(NotificationService.prefHandled, 'e1 3');
    await core.start();
    expect(tr.connectCalls.length, 1);
    core.didChangeAppLifecycleState(AppLifecycleState.paused);
    final snap = proto2Snapshot(attentionSeq: 4);
    (snap['caps'] as List).add('missed');
    final att = snap['attention'] as Map;
    att['recent'] = [Map.of(att)];
    att['epoch'] = 'e1';
    tr.handshake(snapshot: snap);
    await settle();
    expect(core.store.current.activeSessionId, isNotEmpty);
    expect(be.shown, isEmpty); // what was already shown is only known after init
    be.gate!.complete();
    await settle();
    await settle();
    expect(be.shown.length, 1);
  });

  test('cold-start notification tap opens the session once, after the first connected snapshot', () async {
    core = build(launch: 's2');
    await core.start();
    await settle(); // the notification setup finishes on its own
    expect(core.pendingSession, 's2');
    expect(tr.sentOf('select_session'), isEmpty); // not connected yet: would be refused

    tr.emit(const WelcomeEvent(host: 'Desk'));
    await settle();
    expect(tr.sentOf('select_session'), isEmpty); // connected, but no snapshot yet
    tr.emitSnapshot(proto2Snapshot());
    await settle();
    expect(tr.sentOf('select_session').length, 1);
    expect(tr.sentOf('select_session').single.params['session_id'], 's2');
    expect(core.pendingSession, isNull);

    tr.emitSnapshot(proto2Snapshot(attentionSeq: 2));
    await settle();
    expect(tr.sentOf('select_session').length, 1); // applied once
  });

  test('a tap while connected selects immediately; a tap on the active session sends nothing', () async {
    core = build();
    await core.start();
    tr.handshake(snapshot: proto2Snapshot());
    await settle();
    core.openSession('s1'); // already active
    expect(tr.sentOf('select_session'), isEmpty);
    core.openSession('s7');
    expect(tr.sentOf('select_session').single.params['session_id'], 's7');
  });

  test('forget drops a pending tap', () async {
    core = build(launch: 's2');
    await core.start();
    await settle(); // the notification setup finishes on its own
    expect(core.pendingSession, 's2');
    await core.forget();
    expect(core.pendingSession, isNull);
    tr.handshake(snapshot: proto2Snapshot());
    await settle();
    expect(tr.sentOf('select_session'), isEmpty);
  });

  test('connecting never asks for the notification permission', () async {
    core = build();
    await core.start();
    expect(be.requests, 0);
    tr.handshake(snapshot: proto2Snapshot());
    await settle();
    expect(be.requests, 0);
    core.didChangeAppLifecycleState(AppLifecycleState.paused);
    core.didChangeAppLifecycleState(AppLifecycleState.resumed);
    expect(be.requests, 0);
  });

  test('fatal link failure stops the stay-connected service', () async {
    core = build(stay: true);
    be.current = NotifPermission.granted;
    await core.start();
    await settle(); // the notification setup finishes on its own
    expect(core.notifications.stayConnected.value, isTrue);
    expect(core.connection.keepAlive, isTrue);
    tr.emitStatus('error', kind: 'auth', retryable: false, error: 'revoked');
    await settle();
    await settle();
    expect(core.connection.state, ConnState.needsRepair);
    expect(be.serviceRunning, isFalse);
    expect(core.notifications.stayConnected.value, isFalse);
    expect(core.connection.keepAlive, isFalse);
  });

  test('dispose cancels timers and subscriptions; nothing touches disposed notifiers afterwards', () async {
    core = build(stay: true);
    be.current = NotifPermission.granted;
    await core.start();
    tr.emitStatus('error', kind: 'network', error: 'down'); // schedules a retry
    await settle();
    expect(sched.pending, greaterThan(0));

    tr.holdReplies = true;
    final inflight = core.store.refresh(); // reply lands after dispose
    await settle();

    core.dispose();
    expect(sched.pending, 0);

    tr.releaseHeld();
    await inflight;

    // late callbacks of every kind: none may throw
    core.didChangeAppLifecycleState(AppLifecycleState.paused);
    core.openSession('x');
    expect(core.pendingSession, isNull);
    tr.emitSnapshot(proto2Snapshot());
    tr.emitStatus('error', kind: 'network');
    await settle();
    core.dispose(); // idempotent
    expect(tr.disconnectCalls, 0); // dispose does not talk to the desktop
  });

  test('quiet mode sends watch off on hide, watch on on resume, and watch off on reconnect while hidden', () async {
    core = build(stay: true);
    await core.start();
    // Desktop without watch cap: never sends watch.
    tr.emit(const WelcomeEvent(host: 'Old', caps: Caps(proto: 2, names: {'ctx'})));
    await settle();
    core.didChangeAppLifecycleState(AppLifecycleState.paused);
    core.didChangeAppLifecycleState(AppLifecycleState.resumed);
    expect(tr.sentOf('watch'), isEmpty);

    // Desktop with watch cap: sends watch off on pause, watch on on resume.
    tr.emit(const WelcomeEvent(host: 'New', caps: Caps(proto: 2, names: {'ctx', 'watch'})));
    await settle();
    core.didChangeAppLifecycleState(AppLifecycleState.paused);
    expect(tr.sentOf('watch').map((c) => c.params['on']).toList(), [false]);

    // Reconnect while still hidden: sends watch off again.
    tr.emit(const WelcomeEvent(host: 'New', caps: Caps(proto: 2, names: {'ctx', 'watch'})));
    await settle();
    expect(tr.sentOf('watch').map((c) => c.params['on']).toList(), [false, false]);

    // Resume: sends watch on.
    core.didChangeAppLifecycleState(AppLifecycleState.resumed);
    expect(tr.sentOf('watch').map((c) => c.params['on']).toList(), [false, false, true]);
  });

  test('monthly data usage accumulates, throttles saves to 1 min, saves on hide, and resets each month', () async {
    core = build();
    final now = sched.now();
    final mKey = '${now.year}-${now.month.toString().padLeft(2, '0')}';
    await core.tickets.saveText(MuCore.prefDataUsage, '$mKey 1000');
    await core.start();
    expect(core.dataUsedThisMonth.value, 1000);

    tr.bytes = 500;
    core.refreshDataUsage();
    expect(core.dataUsedThisMonth.value, 1500);
    expect(await core.tickets.loadText(MuCore.prefDataUsage), '$mKey 1500');

    // Within 1 minute: updates memory, does not rewrite storage yet.
    tr.bytes = 2500;
    sched.advance(const Duration(seconds: 20));
    core.refreshDataUsage();
    expect(core.dataUsedThisMonth.value, 3500);
    expect(await core.tickets.loadText(MuCore.prefDataUsage), '$mKey 1500');

    // Hide forces an immediate save.
    core.didChangeAppLifecycleState(AppLifecycleState.paused);
    expect(await core.tickets.loadText(MuCore.prefDataUsage), '$mKey 3500');

    // Advance into next calendar month: counter resets.
    sched.advance(const Duration(days: 35));
    tr.bytes = 2700;
    core.refreshDataUsage(forceSave: true);
    expect(core.dataUsedThisMonth.value, 200);
    expect(MuCore.formatDataUsage(13002342), '12.4 MB');
  });

  test('snapshots refresh and periodically persist data usage in background without Settings open', () async {
    core = build(stay: true);
    final now = sched.now();
    final mKey = '${now.year}-${now.month.toString().padLeft(2, '0')}';
    await core.tickets.saveText(MuCore.prefDataUsage, '$mKey 100');
    await core.start();
    tr.handshake(snapshot: proto2Snapshot());
    await settle();

    // Hide the app (Stay connected keeps snapshots arriving in background).
    core.didChangeAppLifecycleState(AppLifecycleState.paused);
    tr.bytes = 400;
    tr.emitSnapshot(proto2Snapshot(attentionSeq: 2));
    await settle();
    expect(core.dataUsedThisMonth.value, 500);
    expect(await core.tickets.loadText(MuCore.prefDataUsage), '$mKey 500');

    // Snapshot 20s later updates memory but does not rewrite storage yet.
    sched.advance(const Duration(seconds: 20));
    tr.bytes = 900;
    tr.emitSnapshot(proto2Snapshot(attentionSeq: 3));
    await settle();
    expect(core.dataUsedThisMonth.value, 1000);
    expect(await core.tickets.loadText(MuCore.prefDataUsage), '$mKey 500');

    // Snapshot >1 min after last save persists automatically.
    sched.advance(const Duration(seconds: 45));
    tr.bytes = 1200;
    tr.emitSnapshot(proto2Snapshot(attentionSeq: 4));
    await settle();
    expect(core.dataUsedThisMonth.value, 1300);
    expect(await core.tickets.loadText(MuCore.prefDataUsage), '$mKey 1300');
  });
}
