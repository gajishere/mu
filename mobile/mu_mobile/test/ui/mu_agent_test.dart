import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:mu_mobile/protocol/protocol.dart';
import 'package:mu_mobile/ui/material.dart';
import 'package:mu_mobile/ui/screens/models_screen.dart';
import 'package:mu_mobile/ui/widgets/model_logos.dart';
import 'package:mu_mobile/ui/widgets/provider_mark.dart';

import 'support/harness.dart';

const _line = 'Answers easy things itself and finds the right AI for the rest.';

Reply _catalog() => Reply(ok: true, data: (fixture('replies')['models'] as Map).cast<String, dynamic>());

/// The running fixture, at rest, with mu Agent as its lead when [mu].
Map<String, dynamic> _snapshot({bool mu = false}) {
  final m = cloneMap(fixture('snapshot_running'));
  m['running'] = false;
  if (mu) {
    final lead = (m['active_session']['nodes'] as List).first as Map;
    lead['lead_model'] = lead['model'];
    lead['model'] = 'mu Agent';
    lead['provider'] = 'mu';
  }
  return m;
}

Future<void> _openStage(WidgetTester t, Rig rig, String label, {bool mu = false}) async {
  rig.fake.responder = (a, p) => switch (a) {
        'models' => _catalog(),
        'set_stage_model' => const Reply(ok: true, data: {'ok': true}),
        _ => null,
      };
  await pumpApp(t, rig);
  await rig.connect(t, _snapshot(mu: mu));
  unawaited(ModelsScreen.open(t.element(find.byType(TabBar))));
  await settle(t);
  final row = find.bySemanticsLabel(RegExp(label));
  await t.scrollUntilVisible(row, 200, scrollable: find.byType(Scrollable).last);
  await t.ensureVisible(row);
  await settle(t);
  await t.tap(row);
  await settle(t);
}

void main() {
  testWidgets('the model in use is in view when the sheet opens, however far down it is', (t) async {
    final last = (_catalog().data['models'] as List).cast<Map<String, dynamic>>().lastWhere((m) => m['provider'] == 'claude');
    final snap = _snapshot();
    ((snap['active_session']['nodes'] as List).first as Map<String, dynamic>).addAll({'model': last['name'], 'provider': 'claude'});
    final rig = Rig()..fake.responder = (a, p) => a == 'models' ? _catalog() : null;
    await pumpApp(t, rig, size: const Size(360, 560));
    await rig.connect(t, snap);
    unawaited(ModelsScreen.open(t.element(find.byType(TabBar))));
    await settle(t);
    await t.tap(find.bySemanticsLabel(RegExp('^Lead: ')));
    await settle(t);
    await t.pump(const Duration(milliseconds: 400));
    await settle(t);
    expect(find.byIcon(Icons.check_rounded).hitTestable(), findsOneWidget);
    await rig.shutdown(t);
  });

  test('a node parses with and without the new fields', () {
    final old = StageNode.parse({'role': 'Lead', 'model': 'Claude Opus 5.6'});
    expect((old.provider, old.leadModel), ('', ''));
    final mu = StageNode.parse({'model': 'mu Agent', 'provider': 'mu', 'lead_model': 'Claude Opus 5.6'});
    expect((mu.model, mu.provider, mu.leadModel), ('mu Agent', 'mu', 'Claude Opus 5.6'));
    expect(mu, isNot(old));
  });

  test('a local model gets its maker by name, by the desktop\'s rules', () {
    const cases = {
      'qwen3.5:4b': 'qwen',
      'Qwen3.5 0.8B': 'qwen',
      'local/mu/qwen3.5-9b': 'qwen',
      'unsloth/Qwen3-Coder-30B-GGUF:Q4_K_M': 'qwen',
      'Qwen_Qwen3-8B-Q4_K_M': 'qwen',
      'qwq': 'qwen',
      'Ajax 9B': 'ajax',
      'ajax-9b': 'ajax',
      'hf.co/x/Llama-3.2-3B-GGUF': 'meta',
      'llama3.2:3b': 'meta',
      'Meta-Llama-3.1-8B-Instruct': 'meta',
      'codellama:7b': 'meta',
      'gemma3n:e4b': 'google',
      'google/gemma-3-12b': 'google',
      'mistral-small': 'mistralai',
      'mistralai/devstral-small-2507': 'mistralai',
      'mixtral:8x7b': 'mistralai',
      'deepseek-r1-distill-qwen': 'deepseek',
      'deepseek-r1:8b': 'deepseek',
      'openai/gpt-oss-20b': 'openai',
      'gpt-oss:120b-cloud': 'openai',
      'phi4-mini': 'microsoft',
      'Phi-3.5-mini-instruct': 'microsoft',
      'nemotron-mini': 'nvidia',
      'Llama-3.1-Nemotron-70B-Instruct': 'nvidia',
      'nemotron-3.5-bolt-e2b': 'nvidia',
      'Nemotron-3.5-Bolt-E2B-Q4_K_M.gguf': 'nvidia',
      'kimi-k2:1t-cloud': 'kimi',
      'glm-4.7-flash': 'zai',
      'minimax-m2': 'minimax',
      'smollm2:135m': 'huggingface',
      'file-llama-3-mine': 'meta',
    };
    for (final MapEntry(key: id, value: maker) in cases.entries) {
      expect(makerOf(id), maker, reason: id);
      expect(markOf('local', id), 'local:$maker', reason: id);
    }
    for (final id in ['', 'file-my-model', 'my-qwen', 'tinyllama', 'llamafile', 'llava:7b', 'phind-codellama', 'philosopher', 'dolphin-mixtral', 'hermes-3-llama-3.1', 'gpt4all', 'gpt-j', 'local', 'metamath', 'vicuna']) {
      expect(makerOf(id), isNull, reason: id);
    }
    expect(markOf('local', 'my-own'), 'local');
    expect(markOf('local', 'file-my-model', 'Qwen3.5 9B'), 'local:qwen');
    expect(markOf('local', 'qwen3', 'Llama 3'), 'local:qwen');
    expect(markOf('local', 'file-my-model', 'My model'), 'local');
    expect(markOf('mu'), 'mu');
    expect(markOf('', 'Claude Opus 5.6'), 'claude');
    for (final maker in cases.values) {
      expect(modelLogos, contains(maker));
    }
  });

  test('every logo path parses and stays inside its viewBox', () {
    for (final MapEntry(key: name, value: logo) in modelLogos.entries) {
      for (final part in logo.parts) {
        final bounds = svgPath(part.d).getBounds();
        expect(bounds.isEmpty, isFalse, reason: name);
        // The bounds take in the control points of arcs, which reach past the shape.
        final box = Rect.fromLTWH(logo.origin, logo.origin, logo.side, logo.side).inflate(logo.side / 4);
        expect(box.expandToInclude(bounds), box, reason: '$name $bounds');
        expect(part.color ?? logo.tint?.$1, isNotNull, reason: name);
      }
    }
    expect(svgPath(muAgentOutline).getBounds().isEmpty, isFalse);
  });

  testWidgets('mu Agent stands on top for the lead and can be picked', (t) async {
    final rig = Rig();
    await _openStage(t, rig, '^Lead: ');
    expect(find.text(_line), findsOneWidget);
    await t.tap(find.bySemanticsLabel('mu Agent'));
    await settle(t);
    await t.tap(find.text('Save'));
    await settle(t);
    final sent = rig.fake.sentOf('set_stage_model').single.params;
    expect((sent['stage'], sent['model_id']), (0, 'mu-agent'));
    expectNoException(t);
    await rig.shutdown(t);
  });

  testWidgets('mu Agent is not offered to a worker', (t) async {
    final rig = Rig();
    await _openStage(t, rig, '^Worker: ');
    expect(find.text('Model and effort'), findsOneWidget);
    expect(find.text(_line), findsNothing);
    expect(find.bySemanticsLabel('mu Agent'), findsNothing);
    expectNoException(t);
    await rig.shutdown(t);
  });

  testWidgets('with mu Agent on, the models row says what does bigger work', (t) async {
    final rig = Rig();
    await _openStage(t, rig, '^Lead: mu Agent', mu: true);
    expect(find.textContaining('Bigger work: '), findsOneWidget);
    expect(find.bySemanticsLabel('mu Agent, selected'), findsOneWidget);
    expectNoException(t);
    await rig.shutdown(t);
  });
}
