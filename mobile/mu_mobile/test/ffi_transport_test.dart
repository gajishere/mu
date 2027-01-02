import 'dart:async';
import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:mu_mobile/protocol/protocol.dart';
import 'package:mu_mobile/transport/ffi_transport.dart';
import 'package:mu_mobile/transport/scheduler.dart';
import 'package:mu_mobile/transport/transport.dart';

class FakeBinding implements MuBinding {
  @override
  int conn = 0;
  final List<String> incoming = [];
  final List<Map<String, dynamic>> sentCmds = [];
  String? sendError;
  String? connectError;
  int disconnects = 0;

  @override
  String? connect(ConnectParams p) {
    conn++;
    return connectError;
  }

  @override
  String? send(String payload) {
    if (sendError != null) return sendError;
    sentCmds.add(jsonDecode(payload) as Map<String, dynamic>);
    return null;
  }

  @override
  String? pollRaw() => incoming.isEmpty ? null : incoming.removeAt(0);

  @override
  void disconnect() => disconnects++;

  void push(Map<String, dynamic> ev, {int? connId}) {
    incoming.add(jsonEncode({...ev, 'conn': connId ?? conn}));
  }
}

const _params = ConnectParams(ticket: 't', deviceName: 'd', keyDir: '/k');

void main() {
  late FakeBinding b;
  late FakeScheduler sched;
  late FfiTransport t;
  late List<TransportEvent> events;

  setUp(() async {
    b = FakeBinding();
    sched = FakeScheduler();
    t = FfiTransport(b, scheduler: sched);
    events = [];
    t.events.listen(events.add);
    await t.connect(_params);
  });

  tearDown(() => t.dispose());

  Future<void> flush() async {
    await t.pump();
    await Future<void>.delayed(Duration.zero);
  }

  test('a prompt with an attachment is sent', () async {
    final f = t.request('send_prompt', {
      'text': 'look',
      'attachments': [
        {'name': 'a.png', 'mime_type': 'image/png', 'is_image': true, 'base64_data': 'AAAA'},
      ],
    });
    for (var i = 0; i < 200 && b.sentCmds.isEmpty; i++) {
      await Future<void>.delayed(const Duration(milliseconds: 10));
    }
    expect(b.sentCmds, hasLength(1));
    expect(((b.sentCmds.single['params'] as Map)['attachments'] as List).single['base64_data'], 'AAAA');
    b.push({'type': 'reply', 'id': b.sentCmds.single['id'], 'data': {'ok': true}});
    await flush();
    expect((await f).ok, isTrue);
  });

  test('reply is correlated by id and resolves the request', () async {
    final f1 = t.request('stop', {'a': 1});
    final f2 = t.request('state', {});
    await Future<void>.delayed(Duration.zero);
    expect(b.sentCmds.length, 2);
    final id1 = b.sentCmds[0]['id'];
    final id2 = b.sentCmds[1]['id'];
    expect(id1, isNot(id2));
    // Answer out of order.
    b.push({'type': 'reply', 'id': id2, 'data': {'ok': true, 'who': 2}});
    b.push({'type': 'reply', 'id': id1, 'data': {'ok': false, 'error': 'nope'}});
    await flush();
    final r2 = await f2;
    final r1 = await f1;
    expect(r2.ok, isTrue);
    expect(r2.data['who'], 2);
    expect(r1.ok, isFalse);
    expect(r1.error, 'nope');
  });

  test('timeout resolves with error timeout (fake time)', () async {
    final f = t.request('stop', {}, timeout: const Duration(seconds: 5));
    await Future<void>.delayed(Duration.zero);
    sched.advance(const Duration(seconds: 4));
    var done = false;
    unawaited(f.then((_) => done = true));
    await Future<void>.delayed(Duration.zero);
    expect(done, isFalse);
    sched.advance(const Duration(seconds: 2));
    final r = await f;
    expect(r.isTimeout, isTrue);
    // A late reply is ignored without error.
    b.push({'type': 'reply', 'id': b.sentCmds.first['id'], 'data': {'ok': true}});
    await flush();
  });

  test('send errors resolve immediately', () async {
    b.sendError = 'not_connected';
    final r = await t.request('stop', {});
    expect(r.error, 'not_connected');
    expect(r.isDisconnected, isTrue);
  });

  test('disconnect fails pending requests', () async {
    final f = t.request('stop', {});
    await Future<void>.delayed(Duration.zero);
    await t.disconnect();
    final r = await f;
    expect(r.error, 'disconnected');
    expect(b.disconnects, 1);
  });

  test('terminal status fails pending and is forwarded', () async {
    final f = t.request('stop', {});
    await Future<void>.delayed(Duration.zero);
    b.push({'type': 'status', 'state': 'disconnected', 'kind': 'network', 'retryable': true});
    await flush();
    expect((await f).error, 'disconnected');
    final st = events.whereType<StatusEvent>().single;
    expect(st.isTerminal, isTrue);
    expect(st.kind, 'network');
  });

  test('events of an older conn are ignored', () async {
    b.push({'type': 'welcome', 'host': 'old'}, connId: 0);
    b.push({'type': 'snapshot', 'data': {'x': 1}}, connId: 99);
    b.push({'type': 'welcome', 'host': 'new', 'proto': 2, 'caps': ['ctx']});
    await flush();
    final w = events.whereType<WelcomeEvent>().toList();
    expect(w.length, 1);
    expect(w.single.host, 'new');
    expect(w.single.caps.ctx, isTrue);
    expect(events.whereType<SnapshotEvent>(), isEmpty);
  });

  test('stale connection reply does not resolve a request of the new connection', () async {
    final f = t.request('stop', {});
    await Future<void>.delayed(Duration.zero);
    final id = b.sentCmds.first['id'];
    b.push({'type': 'reply', 'id': id, 'data': {'ok': true}}, connId: 0);
    await flush();
    var done = false;
    unawaited(f.then((_) => done = true));
    await Future<void>.delayed(Duration.zero);
    expect(done, isFalse);
    b.push({'type': 'reply', 'id': id, 'data': {'ok': true}});
    await flush();
    expect((await f).ok, isTrue);
  });

  test('reconnect fails requests of the previous connection', () async {
    final f = t.request('stop', {});
    await Future<void>.delayed(Duration.zero);
    await t.connect(_params);
    expect((await f).error, 'disconnected');
    expect(b.conn, 2);
  });

  test('snapshot, error and other lines are decoded in order', () async {
    b.push({'type': 'snapshot', 'data': {'active_session_id': 's1'}});
    b.push({'type': 'error', 'error': 'bad', 'kind': 'auth', 'retryable': false});
    b.push({'type': 'weird'});
    b.incoming.add('not json');
    b.push({'type': 'snapshot', 'data': {'active_session_id': 's2'}});
    await flush();
    expect(events.map((e) => e.runtimeType.toString()),
        ['SnapshotEvent', 'ErrorEvent', 'OtherEvent', 'SnapshotEvent']);
    expect((events.last as SnapshotEvent).data['active_session_id'], 's2');
    expect((events[1] as ErrorEvent).isAuth, isTrue);
  });

  test('large lines decode off-isolate and keep event order', () async {
    final big = 'x' * 200;
    final tr = FfiTransport(b, scheduler: sched, isolateThreshold: 100);
    final ev = <TransportEvent>[];
    tr.events.listen(ev.add);
    await tr.connect(_params);
    b.push({'type': 'welcome', 'host': 'h'});
    b.push({'type': 'snapshot', 'data': {'pad': big, 'n': 1}});
    b.push({'type': 'snapshot', 'data': {'n': 2}});
    await tr.pump();
    await Future<void>.delayed(Duration.zero);
    expect(ev.length, 3);
    expect(ev[0], isA<WelcomeEvent>());
    expect((ev[1] as SnapshotEvent).data['n'], 1);
    expect((ev[2] as SnapshotEvent).data['n'], 2);
    tr.dispose();
  });

  test('a disconnect while a large line is decoding drops it', () async {
    final gate = Completer<Object?>();
    final tr = FfiTransport(b, scheduler: sched, isolateThreshold: 10, bigDecoder: (_) => gate.future);
    final ev = <TransportEvent>[];
    tr.events.listen(ev.add);
    await tr.connect(_params);
    b.push({'type': 'snapshot', 'data': {'pad': 'y' * 50}});
    final pumping = tr.pump();
    await tr.disconnect();
    gate.complete({'type': 'snapshot', 'data': {'n': 1}, 'conn': b.conn});
    await pumping;
    await Future<void>.delayed(Duration.zero);
    expect(ev, isEmpty);
    tr.dispose();
  });

  test('off screen it polls once a second, and catches up at once when shown again', () async {
    t.hidden = true;
    b.push({'type': 'welcome', 'host': 'h'});
    sched.advance(const Duration(milliseconds: 900));
    await Future<void>.delayed(Duration.zero);
    expect(events, isEmpty);
    sched.advance(const Duration(milliseconds: 200));
    await Future<void>.delayed(Duration.zero);
    expect(events.length, 1);
    b.push({'type': 'welcome', 'host': 'h'});
    t.hidden = false;
    await Future<void>.delayed(Duration.zero);
    expect(events.length, 2);
  });

  test('poll timer drives pump', () async {
    b.push({'type': 'welcome', 'host': 'h'});
    sched.advance(const Duration(milliseconds: 60));
    await Future<void>.delayed(Duration.zero);
    expect(events.whereType<WelcomeEvent>().length, 1);
  });

  test('_same entries rebuild identical Map and MuEntry instances; bad index disconnects once and recovers on reconnect', () async {
    final e0 = {'kind': 'prompt', 'id': 'p1', 'text': 'hello'};
    final e1 = {'kind': 'turn', 'id': 't1', 'body': 'first'};
    b.push({
      'type': 'snapshot',
      'data': {
        'active_session_id': 's1',
        'active_session': {'id': 's1', 'entries': [e0, e1]},
      },
    });
    await flush();
    final snap1 = events.whereType<SnapshotEvent>().last.data;
    final list1 = (snap1['active_session'] as Map)['entries'] as List;
    final parsed1 = MuEntry.parse(list1[0] as Map<String, dynamic>);

    // Second snapshot uses _same for index 0 and updates index 1.
    b.push({
      'type': 'snapshot',
      'data': {
        'active_session_id': 's1',
        'active_session': {
          'id': 's1',
          'entries': [
            {'_same': 0},
            {'kind': 'turn', 'id': 't1', 'body': 'second'},
          ],
        },
      },
    });
    await flush();
    final snap2 = events.whereType<SnapshotEvent>().last.data;
    final list2 = (snap2['active_session'] as Map)['entries'] as List;
    expect(identical(list1[0], list2[0]), isTrue, reason: 'unchanged entry reuses exact Map instance');
    expect(identical(parsed1, MuEntry.parse(list2[0] as Map<String, dynamic>)), isTrue,
        reason: 'MuEntry.parse reuses cached instance via Expando');
    expect((list2[1] as Map)['body'], 'second');

    // Out-of-range _same index (even with another bad snapshot queued behind it):
    // drops the snapshot, disconnects the binding, and reports exactly one retryable network disconnect.
    final countBefore = events.whereType<SnapshotEvent>().length;
    final badSnap = {
      'type': 'snapshot',
      'data': {
        'active_session_id': 's1',
        'active_session': {
          'id': 's1',
          'entries': [
            {'_same': 99},
          ],
        },
      },
    };
    b.push(badSnap);
    b.push(badSnap);
    await flush();
    expect(events.whereType<SnapshotEvent>().length, countBefore);
    expect(b.disconnects, 1);
    final statuses = events.whereType<StatusEvent>().toList();
    expect(statuses, hasLength(1));
    expect(statuses.single.state, 'disconnected');
    expect(statuses.single.kind, 'network');
    expect(statuses.single.retryable, isTrue);

    // After reconnecting, a full snapshot is delivered and shown.
    b.incoming.clear();
    await t.connect(_params);
    b.push({
      'type': 'snapshot',
      'data': {
        'active_session_id': 's1',
        'active_session': {
          'id': 's1',
          'entries': [
            {'kind': 'prompt', 'id': 'p2', 'text': 'recovered'},
          ],
        },
      },
    });
    await flush();
    expect(events.whereType<SnapshotEvent>().length, countBefore + 1);
    final recovered = (events.whereType<SnapshotEvent>().last.data['active_session'] as Map)['entries'] as List;
    expect((recovered.single as Map)['text'], 'recovered');
  });

  test('undecodable large or snapshot frame disconnects once and recovers on reconnect', () async {
    final tr = FfiTransport(b, scheduler: sched, isolateThreshold: 64);
    final ev = <TransportEvent>[];
    tr.events.listen(ev.add);
    await tr.connect(_params);

    // Large corrupt frame (off-isolate decode throws) followed by another corrupt frame.
    b.incoming.add('{"type":"snapshot","data":{"pad":"${'x' * 120}"'); // truncated JSON
    b.incoming.add('{"type":"snapshot","data":{"pad":"${'y' * 120}"');
    await tr.pump();
    await Future<void>.delayed(Duration.zero);

    expect(b.disconnects, 1);
    final statuses = ev.whereType<StatusEvent>().toList();
    expect(statuses, hasLength(1));
    expect(statuses.single.state, 'disconnected');
    expect(statuses.single.kind, 'network');
    expect(statuses.single.retryable, isTrue);

    // Reconnect and receive a full snapshot cleanly.
    b.incoming.clear();
    await tr.connect(_params);
    b.push({
      'type': 'snapshot',
      'data': {
        'active_session_id': 's1',
        'active_session': {
          'id': 's1',
          'entries': [
            {'kind': 'prompt', 'id': 'p3', 'text': 'after-big-corrupt'},
          ],
        },
      },
    });
    await tr.pump();
    await Future<void>.delayed(Duration.zero);
    final snaps = ev.whereType<SnapshotEvent>().toList();
    expect(snaps, hasLength(1));
    final entries = (snaps.single.data['active_session'] as Map)['entries'] as List;
    expect((entries.single as Map)['text'], 'after-big-corrupt');

    // Small undecodable snapshot frame also triggers a single retryable disconnect.
    b.incoming.add('{"type":"snapshot","data":broken}');
    await tr.pump();
    await Future<void>.delayed(Duration.zero);
    expect(b.disconnects, 2);
    expect(ev.whereType<StatusEvent>(), hasLength(2));
    expect(ev.whereType<StatusEvent>().last.retryable, isTrue);
    tr.dispose();
  });

  test('polling slows to 150ms after 2s idle and returns to 50ms on event or request', () async {
    // Advance exactly 2.0s with no events -> at t=2000ms timer fires and switches to 150ms (next tick at 2150ms).
    sched.advance(const Duration(milliseconds: 2000));
    b.push({'type': 'welcome', 'host': 'h'});
    // After 60ms (t=2060ms), 150ms timer has not fired yet.
    sched.advance(const Duration(milliseconds: 60));
    await Future<void>.delayed(Duration.zero);
    expect(events.whereType<WelcomeEvent>(), isEmpty);
    // After another 100ms (t=2160ms), 150ms timer fires and switches back to 50ms.
    sched.advance(const Duration(milliseconds: 100));
    await Future<void>.delayed(Duration.zero);
    expect(events.whereType<WelcomeEvent>().length, 1);

    // Next event is picked up within 50ms.
    b.push({'type': 'welcome', 'host': 'h2'});
    sched.advance(const Duration(milliseconds: 55));
    await Future<void>.delayed(Duration.zero);
    expect(events.whereType<WelcomeEvent>().length, 2);

    // Idle again -> 150ms; then a request() switches back to 50ms immediately.
    sched.advance(const Duration(milliseconds: 2000));
    final req = t.request('state', {});
    await Future<void>.delayed(Duration.zero);
    b.push({'type': 'reply', 'id': b.sentCmds.last['id'], 'data': {'ok': true}});
    sched.advance(const Duration(milliseconds: 55));
    await Future<void>.delayed(Duration.zero);
    expect((await req).ok, isTrue);
  });
}
