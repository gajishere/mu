import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math' as math;

import 'package:file_picker/file_picker.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/physics.dart';
import 'package:flutter/services.dart';
import 'package:image_picker/image_picker.dart';

import '../../protocol/protocol.dart';
import '../../state/session_store.dart';
import '../core_scope.dart';
import '../errors.dart';
import '../format.dart';
import '../material.dart';
import '../motion.dart';
import '../screens/models_screen.dart';
import '../theme.dart';
import 'chat_extras.dart';
import 'common.dart';
import 'pressable.dart';
import 'provider_mark.dart';
import 'session_actions.dart';
import 'session_menu.dart';

/// Total size of raw attachment bytes: after base64 (x 4/3) and the JSON around it, the message must fit the
/// 32 MiB line limit of the link.
const int kMaxAttachmentBytes = 23 * 1024 * 1024;

const String kMaybeSentText = 'This may have been sent. Check the chat before sending again.';

class PendingAttachment {
  PendingAttachment({required this.name, required this.bytes, required this.isImage}) : mimeType = guessMimeType(name);
  final String name, mimeType;
  final Uint8List bytes;
  final bool isImage;

  Map<String, dynamic> toWire() => {
        'name': name,
        'mime_type': mimeType,
        'is_image': isImage,
        'base64_data': base64Encode(bytes),
      };
}

/// The action controls at the right end of the composer.
enum ComposerAction { sendDisabled, send, sending, stopDisabled, stop, runSend, runSendDisabled }

/// Message composer. Typing only rebuilds when empty/non-empty or slash-command state changes; the transcript
/// and the rest of the screen are untouched.
///
/// Stop and Send share one 36 px circle at the right end (48 dp hit target): when a run or review is active
/// and the box is empty (only spaces counts as empty, no attachments) it morphs to Stop; when idle with text
/// or an attachment it morphs to Send. While a run is active and the box has text or an attachment (and no
/// approval/question is waiting), Stop opens up into two labelled one-tap buttons: Queue and Send now.
/// A 600 ms guard after merging back into Stop or idle Send prevents an accidental tap on the wrong action.
class Composer extends StatefulWidget {
  const Composer({super.key, this.onSent, this.onOptimisticStart, this.onOptimisticAck, this.onOptimisticFail});

  /// Called after a message is sent (or optimistically posted) so the transcript follows.
  final VoidCallback? onSent;

  /// Called on idle Send to show an optimistic bubble immediately; returns a token used on ack/failure.
  final Object? Function(String sessionId, String text, int attachmentCount)? onOptimisticStart;

  /// Called when the desktop accepted the optimistic send (`queued`: true if it was queued instead of started).
  final void Function(Object token, {bool queued})? onOptimisticAck;

  /// Called if the desktop rejected or failed the optimistic send.
  final void Function(Object token)? onOptimisticFail;

  /// Test hook: how many times the composer body rebuilt.
  @visibleForTesting
  static int debugBuilds = 0;

  @override
  State<Composer> createState() => ComposerState();
}

class ComposerState extends State<Composer> {
  final TextEditingController text = TextEditingController();
  final FocusNode _focus = FocusNode();
  final GlobalKey _actionKey = GlobalKey();

  final List<PendingAttachment> attachments = [];
  bool _sending = false;
  bool _picking = false;

  bool _confirmStop = false;
  String? _error;

  /// The error says the prompt MAY have been delivered (`Reply.uncertain`), not that it failed.
  bool _errorUncertain = false;

  /// The session the text in [text] belongs to (captured when composing started; sent as the guard id).
  String _sid = '';
  SessionStore? _store;

  /// The request the keyboard was last closed for, so tapping the field afterwards opens it again.
  String _asked = '';

  int get _bytes => attachments.fold(0, (a, b) => a + b.bytes.length);

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (_store != null) return;
    final store = _store = CoreScope.of(context).store;
    _sid = store.sessionId;
    text.text = store.draftFor(_sid);
    _writing.value = text.text.isNotEmpty;
    _hasText.value = text.text.trim().isNotEmpty;
    text.addListener(_saveDraft);
    store.activeId.addListener(_onSessionChanged);
    store.approval.addListener(_onAsked);
    store.question.addListener(_onAsked);
  }

  /// A request arriving right after a send finds the keyboard still open, covering its buttons. Close it, unless
  /// a message is being written.
  void _onAsked() {
    final id = _store?.approval.value?.id ?? _store?.question.value?.id ?? '';
    if (id == _asked) return;
    _asked = id;
    if (id.isNotEmpty && text.text.isEmpty) _focus.unfocus();
  }

  /// Whether there is text: the box opens and closes with it, and typing more rebuilds nothing.
  final ValueNotifier<bool> _writing = ValueNotifier(false);

  /// Whether there is non-whitespace text: toggles Stop / Send / Queue+Send now without per-keystroke rebuilds.
  final ValueNotifier<bool> _hasText = ValueNotifier(false);

  /// The text while it is a command being typed, else ''.
  final ValueNotifier<String> _slashes = ValueNotifier('');

  void _saveDraft() {
    _slashes.value = text.text.startsWith('/') ? text.text : '';
    _writing.value = text.text.isNotEmpty;
    _hasText.value = text.text.trim().isNotEmpty;
    _store?.setDraft(_sid, text.text);
  }

  /// Each session keeps its own draft: switching never carries text (or attachments) across.
  void _onSessionChanged() {
    final store = _store;
    if (store == null) return;
    final now = store.activeId.value;
    if (now == _sid) return;
    if (_sid.isEmpty) {
      // Before the first snapshot there was no session: the text typed so far belongs to the first one.
      _sid = now;
      _saveDraft();
      return;
    }
    text.removeListener(_saveDraft);
    text.text = store.draftFor(now);
    _writing.value = text.text.isNotEmpty;
    _hasText.value = text.text.trim().isNotEmpty;
    text.addListener(_saveDraft);
    _sid = now;
    setState(() {
      attachments.clear();
      _error = null;
      _confirmStop = false;
    });
  }

  @override
  void dispose() {
    _store?.activeId.removeListener(_onSessionChanged);
    _store?.approval.removeListener(_onAsked);
    _store?.question.removeListener(_onAsked);
    text.removeListener(_saveDraft);
    text.dispose();
    _focus.dispose();
    _writing.dispose();
    _hasText.dispose();
    _slashes.dispose();
    super.dispose();
  }

  // -- sending ---------------------------------------------------------------------

  /// `/compact`, `/plan` and `/review` do what they do on the desktop instead of reaching the agent as text.
  Future<bool> _slash(String command, SessionStore store, String sid) async {
    switch (command) {
      case '/compact':
        await compactSession(context, store, sid);
      case '/plan':
        final on = !store.header.value.planMode;
        if (await runAndReport(context, store.setPlanMode(on, sessionId: sid)) && mounted) {
          showMuSnack(context, on ? 'Plan mode is on.' : 'Plan mode is off.');
        }
      case '/check' when store.caps.value.check:
        await runAndReport(context, store.runAction('check', sessionId: sid));
      case '/review' when store.caps.value.runActions:
        await runAndReport(context, store.runAction('review', sessionId: sid));
      default:
        return false;
    }
    return true;
  }

  /// [now]: interrupt the running step instead of waiting for it.
  Future<void> send({bool now = false}) async {
    if (_sending) return;
    final sent = text.text.trim();
    if (sent.isEmpty && attachments.isEmpty) return;
    final store = CoreScope.of(context).store;
    final sid = _sid;
    if (attachments.isEmpty && await _slash(sent.toLowerCase(), store, sid)) {
      if (mounted && text.text.trim() == sent) text.clear();
      return;
    }
    if (!mounted) return;
    final batch = List<PendingAttachment>.of(attachments);
    final wasRunning = store.header.value.running;
    final optimistic = !wasRunning ? widget.onOptimisticStart?.call(sid, sent, batch.length) : null;
    HapticFeedback.lightImpact();
    setState(() {
      _sending = true;
      _error = null;
      if (optimistic != null) {
        text.clear();
        attachments.clear();
      }
    });
    if (optimistic != null) widget.onSent?.call();
    Reply r;
    try {
      r = await store.sendPrompt(
        sent,
        steer: now && wasRunning,
        attachments: [for (final a in batch) a.toWire()],
        sessionId: sid,
      );
    } catch (e) {
      r = Reply.failure(e.toString().split('\n').first);
    }
    if (r.ok) {
      if (optimistic == null && store.draftFor(sid).trim() == sent) store.clearDraft(sid);
      if (!mounted) return;
      if (optimistic != null) {
        widget.onOptimisticAck?.call(optimistic, queued: asBool(r.data['queued']));
      } else {
        if (_sid == sid && text.text.trim() == sent) text.clear();
        attachments.removeWhere(batch.contains);
      }
      setState(() => _sending = false);
      if (optimistic == null) widget.onSent?.call();
    } else {
      String? restored;
      if (optimistic != null && sent.isNotEmpty) {
        final existing = store.draftFor(sid);
        restored = existing.isEmpty ? sent : '$sent\n$existing';
        store.setDraft(sid, restored);
      }
      refreshIfStale(store, r);
      if (!mounted) return;
      if (optimistic != null) {
        widget.onOptimisticFail?.call(optimistic);
        if (_sid == sid && restored != null) {
          text.value = TextEditingValue(text: restored, selection: TextSelection.collapsed(offset: restored.length));
        }
        if (_sid == sid && batch.isNotEmpty) {
          attachments.insertAll(0, batch);
        }
      }
      setState(() {
        _sending = false;
        _errorUncertain = r.uncertain;
        _error = r.uncertain ? kMaybeSentText : humanError(r);
      });
    }
  }

  // -- attachments -------------------------------------------------------------------

  void _addBytes(String name, Uint8List bytes, {bool? image}) {
    if (bytes.isEmpty) return;
    if (_bytes + bytes.length > kMaxAttachmentBytes) {
      _errorUncertain = false;
      setState(() => _error =
          '"$name" (${fmtBytes(bytes.length)}) would take the attachments to ${fmtBytes(_bytes + bytes.length)}. '
          'The limit is ${fmtBytes(kMaxAttachmentBytes)} in total. Remove something first.');
      return;
    }
    final a = PendingAttachment(name: name, bytes: bytes, isImage: image ?? guessMimeType(name).startsWith('image/'));
    setState(() {
      attachments.add(a);
      _error = null;
    });
  }

  @visibleForTesting
  void addAttachmentForTest(String name, int bytes) => _addBytes(name, Uint8List(bytes));

  Future<void> _guard(Future<void> Function() job, String what) async {
    setState(() => _picking = true);
    try {
      await job();
    } catch (e) {
      _errorUncertain = false;
      if (mounted) setState(() => _error = 'Could not $what: ${e.toString().split('\n').first}');
    } finally {
      if (mounted) setState(() => _picking = false);
    }
  }

  Future<void> _camera() => _guard(() async {
        final p = await ImagePicker().pickImage(source: ImageSource.camera, imageQuality: 85, maxWidth: 2048);
        if (p != null) _addBytes(p.name, await p.readAsBytes(), image: true);
      }, 'take a photo');

  Future<void> _gallery() => _guard(() async {
        final imgs = await ImagePicker().pickMultiImage(imageQuality: 85, maxWidth: 2048);
        for (final i in imgs) {
          if (!mounted) return;
          _addBytes(i.name, await i.readAsBytes(), image: true);
        }
      }, 'pick images');

  Future<void> _files() => _guard(() async {
        final files = await FilePicker.pickFiles();
        for (final f in files) {
          if (!mounted) return;
          Uint8List? bytes;
          try {
            bytes = await f.readAsBytes();
          } catch (_) {
            final p = f.path;
            if (p != null && p.isNotEmpty) bytes = await File(p).readAsBytes();
          }
          if (bytes != null) _addBytes(f.name, bytes);
        }
      }, 'pick files');

  void _attachSheet() => showMuSheet<void>(
        context,
        (ctx) => MuSheet(
          title: 'Add to message',
          child: Column(
            children: [
              SheetAction(Icons.photo_camera_outlined, 'Take photo', () {
                Navigator.pop(ctx);
                _camera();
              }, detail: 'Capture a screenshot or photo'),
              SheetAction(Icons.photo_library_outlined, 'Photo library', () {
                Navigator.pop(ctx);
                _gallery();
              }, detail: 'Attach one or more images'),
              SheetAction(Icons.folder_open_rounded, 'Browse files', () {
                Navigator.pop(ctx);
                _files();
              }, detail: 'Logs, documents, code, anything'),
            ],
          ),
        ),
      );

  // -- build -------------------------------------------------------------------------

  @override
  Widget build(BuildContext context) {
    final core = CoreScope.of(context);
    return ListenableBuilder(
      listenable: Listenable.merge([_focus, _writing, _hasText, _slashes, core.store.suggestion, core.store.caps, core.connection, core.store.header, core.store.approval, core.store.question, core.store.nodes]),
      builder: (context, _) {
        Composer.debugBuilds++;
        final connected = core.connection.isConnected;
        final h = core.store.header.value;
        final running = h.running;
        final stopped = h.stoppedByUser && !running;
        final compact = core.store.approval.value != null || core.store.question.value != null;
        final hint = !connected
            ? 'Offline'
            : running
                ? 'Add a follow-up'
                : 'Message ${core.connection.host.isEmpty ? 'mu' : core.connection.host}';
        final disabledWhy = !connected ? 'You can write now and send it later.' : null;
        final used = _bytes;
        final reviewing = h.reviewing && !running && core.store.caps.value.runActions;
        final showConfirm = _confirmStop && (running || reviewing);
        // One line while there is nothing to write; the full box with the model once there is.
        final open = !compact && (_focus.hasFocus || text.text.isNotEmpty || attachments.isNotEmpty || h.mode == 'plan' || h.mode == 'research');
        final field = TextField(
          controller: text,
          focusNode: _focus,
          minLines: 1,
          maxLines: compact ? 1 : 6,
          keyboardType: TextInputType.multiline,
          textInputAction: TextInputAction.newline,
          textCapitalization: TextCapitalization.sentences,
          style: MuText.body,
          cursorColor: MuColors.ink1,
          decoration: InputDecoration(
            isCollapsed: true,
            border: InputBorder.none,
            hint: AnimatedSwitcher(
              duration: MuMotion.d(context, MuMotion.base),
              layoutBuilder: (now, before) => Stack(alignment: Alignment.centerLeft, children: [...before, if (now != null) now]),
              child: Text(hint, key: ValueKey(hint), style: MuText.body.copyWith(color: MuColors.ink3), maxLines: 1, overflow: TextOverflow.ellipsis),
            ),
            contentPadding: const EdgeInsets.symmetric(vertical: 13),
          ),
        );
        final stoppable = running || reviewing;
        final hasContent = _hasText.value || attachments.isNotEmpty;
        final ComposerAction action;
        if (_sending) {
          action = ComposerAction.sending;
        } else if (hasContent) {
          if (running && !compact) {
            action = connected ? ComposerAction.runSend : ComposerAction.runSendDisabled;
          } else {
            action = connected ? ComposerAction.send : ComposerAction.sendDisabled;
          }
        } else if (stoppable) {
          action = connected ? ComposerAction.stop : ComposerAction.stopDisabled;
        } else {
          action = ComposerAction.sendDisabled;
        }
        final dual = action == ComposerAction.runSend || action == ComposerAction.runSendDisabled;
        final actionLabel = switch (action) {
          ComposerAction.stop || ComposerAction.stopDisabled => reviewing ? 'Stop the review' : 'Stop the run',
          _ => 'Send message',
        };
        final actionBtn = KeyedSubtree(
          key: const ValueKey('composer-action'),
          child: _MorphActionButton(
            key: _actionKey,
            action: action,
            semanticLabel: actionLabel,
            onSend: send,
            onSendNow: () => send(now: true),
            onStop: () => setState(() => _confirmStop = true),
          ),
        );
        return Padding(
          // Above Android's gesture bar; zero while the keyboard is up.
          padding: EdgeInsets.fromLTRB(MuSpace.x3, MuSpace.x2, MuSpace.x3, MuSpace.x2 + MediaQuery.paddingOf(context).bottom),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              // What comes and goes above the box moves it, never jerks it.
              MuSize(
                duration: MuMotion.d(context, MuMotion.base),
                curve: kSettle,
                alignment: Alignment.bottomCenter,
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
              if (_error != null) _ErrorLine(_error!, uncertain: _errorUncertain, onClose: () => setState(() => _error = null)),
              if (disabledWhy != null)
                Padding(
                  padding: const EdgeInsets.fromLTRB(MuSpace.x2, 0, MuSpace.x2, MuSpace.x2),
                  child: Row(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Padding(
                        padding: const EdgeInsets.only(top: 1),
                        child: Icon(Icons.cloud_off_rounded, size: MuIcon.sm, color: MuColors.warn),
                      ),
                      const SizedBox(width: MuSpace.x2),
                      Expanded(child: Text(disabledWhy, style: MuText.caption.copyWith(color: MuColors.warn))),
                    ],
                  ),
                ),
              if (_slashes.value.isNotEmpty && _focus.hasFocus)
                if (slashMatches(_slashes.value, core.store.caps.value, chat: h.chat) case final m when m.isNotEmpty)
                  SlashList(
                    matches: m,
                    onPick: (c) => text.value = TextEditingValue(text: c, selection: TextSelection.collapsed(offset: c.length)),
                  ),
              if (core.store.suggestion.value case final s when s.isNotEmpty && !_writing.value && !compact && !running && !stopped)
                SuggestedReply(s, onUse: () {
                  text.value = TextEditingValue(text: s, selection: TextSelection.collapsed(offset: s.length));
                  _focus.requestFocus();
                }),
              if (stopped && !compact)
                Padding(
                  padding: const EdgeInsets.only(bottom: MuSpace.x2),
                  child: MuButton(
                    label: 'Run stopped. Continue',
                    icon: Icons.play_arrow_rounded,
                    kind: MuButtonKind.primary,
                    expand: true,
                    onPressed: connected ? () => _continue(core.store) : null,
                  ),
                ),
              if (attachments.isNotEmpty)
                Padding(
                  padding: const EdgeInsets.fromLTRB(MuSpace.x2, 0, MuSpace.x2, MuSpace.x2),
                  child: Wrap(
                    spacing: MuSpace.x2,
                    runSpacing: MuSpace.x1,
                    children: [
                      for (final a in attachments)
                        _AttachChip(
                          a,
                          onRemove: _sending ? null : () => setState(() => attachments.remove(a)),
                        ),
                    ],
                  ),
                ),
              if (attachments.isNotEmpty)
                Padding(
                  padding: const EdgeInsets.only(left: MuSpace.x2, bottom: MuSpace.x1),
                  child: Text('${attachments.length} attached · ${fmtBytes(used)} of ${fmtBytes(kMaxAttachmentBytes)}', style: MuText.caption),
                ),
              if (showConfirm)
                _StopConfirm(
                  onStop: () {
                    HapticFeedback.mediumImpact();
                    setState(() => _confirmStop = false);
                    _stop(core.store);
                  },
                  onCancel: () => setState(() => _confirmStop = false),
                ),
                  ],
                ),
              ),
              // Below, always in the same place: attach, model, action.
              Flexible(
                child: AnimatedContainer(
                  duration: MuMotion.d(context, MuMotion.base),
                  curve: kSettle,
                  decoration: muSurface(MuLevel.raised, radius: MuRadius.xl + 2, border: open ? MuColors.lineStrong : MuColors.line),
                  clipBehavior: Clip.antiAlias,
                  child: LayoutBuilder(
                    builder: (context, box) {
                      final dualW = dual ? _dualButtonsWidth(context) : 0.0;
                      // When attach + icon-only model chip + Queue + Send now exceed the bar width (e.g. large
                      // system text at 360 dp), give the action buttons their own row so nothing overflows or truncates.
                      final wrapBar = open && dual && box.maxWidth < (compact ? 0 : 48) + 48 + dualW;
                      // On narrow screens when Queue + Send now share the row, shrink the model chip to its icon.
                      final iconOnlyModel = dual && !wrapBar && (box.maxWidth < (compact ? 0 : 48) + 170 + dualW);
                      final modelSlot = Expanded(
                        child: IgnorePointer(
                          ignoring: !open,
                          child: ExcludeSemantics(
                            excluding: !open,
                            child: AnimatedOpacity(
                              opacity: open ? 1 : 0,
                              duration: MuMotion.d(context, open ? MuMotion.base : MuMotion.fast),
                              child: Align(
                                alignment: Alignment.centerLeft,
                                child: _modelChip(core.store, h.mode, iconOnly: iconOnlyModel),
                              ),
                            ),
                          ),
                        ),
                      );
                      final attachSlot = compact
                          ? null
                          : MuIconButton(
                              icon: Icons.add_rounded,
                              label: 'Attach a file or photo',
                              size: 24,
                              onPressed: _picking || _sending ? null : _attachSheet,
                            );
                      if (wrapBar) {
                        return Column(
                          mainAxisSize: MainAxisSize.min,
                          crossAxisAlignment: CrossAxisAlignment.stretch,
                          children: [
                            Flexible(
                              child: Padding(
                                padding: const EdgeInsets.symmetric(horizontal: MuSpace.x4),
                                child: field,
                              ),
                            ),
                            SizedBox(
                              height: 48,
                              child: Row(
                                children: [
                                  if (attachSlot != null) attachSlot,
                                  modelSlot,
                                ],
                              ),
                            ),
                            Align(alignment: Alignment.centerRight, child: actionBtn),
                          ],
                        );
                      }
                      return Stack(
                        children: [
                          AnimatedPadding(
                            duration: MuMotion.d(context, MuMotion.base),
                            curve: kSettle,
                            padding: open
                                ? const EdgeInsets.fromLTRB(MuSpace.x4, 0, MuSpace.x4, 46)
                                : EdgeInsets.only(left: compact ? MuSpace.x4 : 48, right: 48),
                            // Shrinks and scrolls when space is short, so Send stays above the keyboard.
                            child: MuSize(
                              duration: MuMotion.d(context, MuMotion.fast),
                              curve: MuMotion.out,
                              alignment: Alignment.bottomCenter,
                              child: field,
                            ),
                          ),
                          Positioned(
                            left: 0,
                            right: 0,
                            bottom: 0,
                            height: 48,
                            child: Row(
                              children: [
                                if (attachSlot != null) attachSlot,
                                modelSlot,
                                actionBtn,
                              ],
                            ),
                          ),
                        ],
                      );
                    },
                  ),
                ),
              ),
            ],
          ),
        );
      },
    );
  }

  /// Exact width needed by the Queue + Send now pills at the active font and text scale.
  double _dualButtonsWidth(BuildContext context) {
    final scaler = MediaQuery.textScalerOf(context);
    final dir = Directionality.of(context);
    final style = MuText.label.copyWith(fontWeight: FontWeight.w600);
    double pillWidth(String label) {
      final tp = TextPainter(
        text: TextSpan(text: label, style: style),
        textDirection: dir,
        textScaler: scaler,
        maxLines: 1,
      )..layout();
      return math.max(48.0, tp.width + MuSpace.x3 * 2 + 2);
    }
    return pillWidth('Queue') + 6 + pillWidth('Send now') + 6;
  }

  /// What the next message runs on; opens the models. Shrinks to its icon on narrow screens while Queue + Send now are open.
  Widget _modelChip(SessionStore store, String mode, {bool iconOnly = false}) {
    final extra = switch (mode) { 'plan' => 'Plan', 'research' => 'Research', _ => '' };
    final n = store.nodes.value.firstOrNull;
    if (n == null || n.model.isEmpty) return const SizedBox.shrink();
    return Pressable(
      radius: iconOnly ? 24 : MuRadius.sm,
      semanticLabel: 'Models. Lead: ${n.model}${n.effort.isEmpty ? '' : ', effort ${n.effort}'}${extra.isEmpty ? '' : ', ${extra.toLowerCase()} mode'}',
      onTap: () => ModelsScreen.open(context),
      child: iconOnly
          ? Container(
              width: 36,
              height: 36,
              alignment: Alignment.center,
              decoration: BoxDecoration(color: MuColors.bg2, shape: BoxShape.circle),
              child: ProviderMark(provider: n.provider, model: n.model, size: MuIcon.sm),
            )
          : Container(
              padding: const EdgeInsets.symmetric(horizontal: MuSpace.x3, vertical: 6),
              decoration: BoxDecoration(color: MuColors.bg2, borderRadius: BorderRadius.circular(99)),
              child: Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  ProviderMark(provider: n.provider, model: n.model, size: MuIcon.sm),
                  const SizedBox(width: 6),
                  Flexible(
                    child: Text.rich(
                      TextSpan(children: [
                        TextSpan(text: n.model, style: MuText.label),
                        if (n.effort.isNotEmpty) TextSpan(text: '  ${n.effort}', style: MuText.caption),
                        if (extra.isNotEmpty) TextSpan(text: '  $extra', style: MuText.label),
                      ]),
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                    ),
                  ),
                ],
              ),
            ),
    );
  }

  Future<void> _stop(SessionStore store) async {
    final r = await store.stop(sessionId: _sid);
    if (!r.ok) refreshIfStale(store, r);
    if (mounted && !r.ok) showMuSnack(context, humanError(r), error: true);
  }

  Future<void> _continue(SessionStore store) async {
    final r = await store.continueRun(sessionId: _sid);
    if (!r.ok) refreshIfStale(store, r);
    if (mounted && !r.ok) showMuSnack(context, humanError(r), error: true);
  }
}

/// Inline "Stop now? · Stop · Cancel" strip.
class _StopConfirm extends StatelessWidget {
  const _StopConfirm({required this.onStop, required this.onCancel});
  final VoidCallback onStop, onCancel;

  @override
  Widget build(BuildContext context) {
    return Semantics(
      liveRegion: true,
      container: true,
      child: Container(
        margin: const EdgeInsets.only(bottom: MuSpace.x2),
        padding: const EdgeInsets.fromLTRB(MuSpace.x4, MuSpace.x1, MuSpace.x2, MuSpace.x1),
        decoration: BoxDecoration(
          color: MuColors.bg2,
          borderRadius: MuRadius.rMd,
          border: Border.all(color: MuColors.dangerLine),
        ),
        child: Wrap(
          alignment: WrapAlignment.spaceBetween,
          crossAxisAlignment: WrapCrossAlignment.center,
          runSpacing: MuSpace.x1,
          children: [
            Padding(
              padding: const EdgeInsets.only(right: MuSpace.x3),
              child: Text('Stop now?', style: MuText.headline),
            ),
            Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                MuButton(label: 'Stop', icon: Icons.stop_rounded, kind: MuButtonKind.danger, onPressed: onStop),
                const SizedBox(width: MuSpace.x2),
                MuButton(label: 'Cancel', kind: MuButtonKind.ghost, onPressed: onCancel),
              ],
            ),
          ],
        ),
      ),
    );
  }
}

class _ErrorLine extends StatelessWidget {
  const _ErrorLine(this.message, {required this.uncertain, required this.onClose});
  final String message;
  final bool uncertain;
  final VoidCallback onClose;

  @override
  Widget build(BuildContext context) {
    return Semantics(
      liveRegion: true,
      child: Container(
        margin: const EdgeInsets.only(bottom: MuSpace.x2),
        padding: const EdgeInsets.only(left: MuSpace.x3),
        decoration: BoxDecoration(
          color: MuColors.dangerSoft,
          borderRadius: MuRadius.rSm,
          border: Border.all(color: MuColors.dangerLine),
        ),
        child: Row(
          children: [
            Icon(Icons.error_outline_rounded, size: MuIcon.sm, color: MuColors.danger),
            const SizedBox(width: MuSpace.x2),
            Expanded(
              child: Padding(
                padding: const EdgeInsets.symmetric(vertical: MuSpace.x2),
                child: Text(
                    uncertain ? '$message Your draft is kept.' : 'Not sent. $message Your draft is kept.',
                    style: MuText.caption.copyWith(color: MuColors.danger)),
              ),
            ),
            MuIconButton(icon: Icons.close_rounded, label: 'Dismiss error', onPressed: onClose, size: 18),
          ],
        ),
      ),
    );
  }
}

class _AttachChip extends StatelessWidget {
  const _AttachChip(this.a, {required this.onRemove});
  final PendingAttachment a;
  final VoidCallback? onRemove;

  @override
  Widget build(BuildContext context) {
    return Container(
      constraints: const BoxConstraints(maxWidth: 260),
      padding: const EdgeInsets.only(left: MuSpace.x3),
      decoration: BoxDecoration(
        color: MuColors.bg2,
        borderRadius: MuRadius.rSm,
        border: Border.all(color: MuColors.lineStrong),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          Icon(a.isImage ? Icons.image_outlined : Icons.insert_drive_file_outlined, size: MuIcon.sm, color: MuColors.ink2),
          const SizedBox(width: 6),
          Flexible(
            child: Text('${a.name}  ${fmtBytes(a.bytes.length)}', style: MuText.caption.copyWith(color: MuColors.ink1), maxLines: 1, overflow: TextOverflow.ellipsis),
          ),
          MuIconButton(icon: Icons.close_rounded, label: 'Remove ${a.name}', onPressed: onRemove, size: 16),
        ],
      ),
    );
  }
}

enum _Glyph { send, stop, sending }

/// Right-end composer controls: one 36 px circle inside a 48 dp target that morphs between Send, Sending and Stop,
/// and opens up into two labelled 48 dp-target pills (Queue + Send now) when a run is active and content is present.
/// Keeps one State so it never remounts, supports mid-flight interruption, and enforces a 600 ms guard whenever
/// controls merge back into Stop or into idle Send so a tap just after the morph cannot hit the wrong action.
class _MorphActionButton extends StatefulWidget {
  const _MorphActionButton({
    super.key,
    required this.action,
    required this.semanticLabel,
    required this.onSend,
    required this.onSendNow,
    required this.onStop,
  });

  final ComposerAction action;
  final String semanticLabel;
  final VoidCallback onSend;
  final VoidCallback onSendNow;
  final VoidCallback onStop;

  @override
  State<_MorphActionButton> createState() => _MorphActionButtonState();
}

class _MorphActionButtonState extends State<_MorphActionButton> with TickerProviderStateMixin {
  static const Duration _guardDuration = Duration(milliseconds: 600);

  late final AnimationController _c = AnimationController.unbounded(vsync: this, value: 1)
    ..addStatusListener((s) {
      if (s.isCompleted && _leaving != null && mounted) setState(() => _leaving = null);
    });

  late final AnimationController _split = AnimationController.unbounded(
    vsync: this,
    value: _isDual(widget.action) ? 1 : 0,
  )..addStatusListener((s) {
      if (s.isCompleted && mounted) setState(() {});
    });

  late Color _fromColor = _bgOf(widget.action);
  _Glyph? _leaving;
  bool _leavingEnabled = false;
  bool _guarded = false;
  Timer? _guardTimer;

  static bool _isDual(ComposerAction a) => a == ComposerAction.runSend || a == ComposerAction.runSendDisabled;
  static bool _isStop(ComposerAction a) => a == ComposerAction.stop || a == ComposerAction.stopDisabled;
  static bool _isEnabled(ComposerAction a) => a == ComposerAction.send || a == ComposerAction.stop || a == ComposerAction.runSend;

  static _Glyph _glyphOf(ComposerAction a) => switch (a) {
        ComposerAction.sending => _Glyph.sending,
        ComposerAction.stop || ComposerAction.stopDisabled => _Glyph.stop,
        ComposerAction.send || ComposerAction.sendDisabled || ComposerAction.runSend || ComposerAction.runSendDisabled => _Glyph.send,
      };

  static Color _bgOf(ComposerAction a) => switch (a) {
        ComposerAction.send || ComposerAction.runSend => MuColors.primary,
        ComposerAction.stop => MuColors.danger,
        ComposerAction.sending || ComposerAction.sendDisabled || ComposerAction.stopDisabled || ComposerAction.runSendDisabled => MuColors.bg3,
      };

  void _armGuard() {
    _guarded = true;
    _guardTimer?.cancel();
    _guardTimer = Timer(_guardDuration, () {
      _guarded = false;
      _guardTimer = null;
    });
  }

  void _clearGuard() {
    _guardTimer?.cancel();
    _guardTimer = null;
    _guarded = false;
  }

  @override
  void didUpdateWidget(_MorphActionButton old) {
    super.didUpdateWidget(old);
    if (old.action == widget.action) return;

    final wasDual = _isDual(old.action);
    final nowDual = _isDual(widget.action);
    final intoStop = !_isStop(old.action) && _isStop(widget.action);
    final dualToIdleSend = wasDual && widget.action == ComposerAction.send;

    // 600 ms guard: whenever controls turn into Stop, or dual Queue/Send now merges into idle Send,
    // ignore a tap right after the change so the user cannot hit the wrong action.
    if (intoStop || dualToIdleSend) {
      _armGuard();
    } else {
      _clearGuard();
    }

    final reduce = MediaQuery.maybeDisableAnimationsOf(context) == true;

    if (wasDual != nowDual) {
      final target = nowDual ? 1.0 : 0.0;
      if (reduce) {
        _split.stop();
        _split.value = target;
      } else {
        _split.animateWith(SpringSimulation(kSoftSpring, _split.value.clamp(0.0, 1.0), target, 0, snapToEnd: true));
      }
    }

    if (!nowDual) {
      final oldBg = Color.lerp(_fromColor, _bgOf(old.action), _c.value.clamp(0.0, 1.0)) ?? _bgOf(old.action);
      _fromColor = oldBg;
      final oldGlyph = _glyphOf(old.action);
      final newGlyph = _glyphOf(widget.action);
      if (!wasDual && oldGlyph != newGlyph) {
        _leaving = oldGlyph;
        _leavingEnabled = _isEnabled(old.action);
      } else {
        _leaving = null;
      }
      if (reduce) {
        _c.stop();
        _c.value = 1;
        _leaving = null;
      } else if (!wasDual) {
        _c.animateWith(SpringSimulation(kSnapSpring, 0, 1, 0, snapToEnd: true));
      } else {
        _c.stop();
        _c.value = 1;
      }
    }
  }

  @override
  void dispose() {
    _guardTimer?.cancel();
    _c.dispose();
    _split.dispose();
    super.dispose();
  }

  void _onTapSingle() {
    if (_guarded) return;
    switch (widget.action) {
      case ComposerAction.send:
        widget.onSend();
      case ComposerAction.stop:
        widget.onStop();
      case ComposerAction.sending || ComposerAction.sendDisabled || ComposerAction.stopDisabled || ComposerAction.runSend || ComposerAction.runSendDisabled:
        break;
    }
  }

  Widget _iconFor(_Glyph g, bool enabled) => switch (g) {
        _Glyph.sending => Padding(
            padding: const EdgeInsets.all(9),
            child: CircularProgressIndicator(strokeWidth: 2, color: MuColors.ink1),
          ),
        _Glyph.stop => Icon(Icons.stop_rounded, size: MuIcon.lg, color: enabled ? MuColors.onDanger : MuColors.ink3),
        _Glyph.send => Icon(Icons.arrow_upward_rounded, size: MuIcon.md, color: enabled ? MuColors.onPrimary : MuColors.ink3),
      };

  Widget _buildSingle() {
    final enabled = widget.action == ComposerAction.send || widget.action == ComposerAction.stop;
    final currGlyph = _glyphOf(widget.action);
    final targetBg = _bgOf(widget.action);
    return Pressable(
      onTap: enabled ? _onTapSingle : null,
      semanticLabel: widget.semanticLabel,
      radius: 24,
      dimDisabled: false,
      child: SizedBox(
        width: 48,
        height: 48,
        child: Center(
          child: AnimatedBuilder(
            animation: _c,
            builder: (context, _) {
              final t = _c.value;
              final clamped = t.clamp(0.0, 1.0);
              final bg = _c.isAnimating ? (Color.lerp(_fromColor, targetBg, clamped) ?? targetBg) : targetBg;
              final leaving = _leaving;
              final showLeaving = leaving != null && _c.isAnimating && clamped < 1.0;
              return Container(
                width: 36,
                height: 36,
                decoration: BoxDecoration(shape: BoxShape.circle, color: bg),
                child: Stack(
                  alignment: Alignment.center,
                  children: [
                    if (showLeaving)
                      Opacity(
                        opacity: (1.0 - clamped * 1.4).clamp(0.0, 1.0),
                        child: Transform.scale(
                          scale: (1.0 - 0.45 * clamped).clamp(0.4, 1.0),
                          child: _iconFor(leaving, _leavingEnabled),
                        ),
                      ),
                    if (showLeaving)
                      Opacity(
                        opacity: (clamped * 1.3).clamp(0.0, 1.0),
                        child: Transform.scale(
                          scale: 0.55 + 0.45 * t,
                          child: _iconFor(currGlyph, enabled),
                        ),
                      )
                    else
                      _iconFor(currGlyph, enabled),
                  ],
                ),
              );
            },
          ),
        ),
      ),
    );
  }

  Widget _pill({
    required String label,
    required String semanticLabel,
    required bool primary,
    required bool enabled,
    required VoidCallback? onTap,
  }) {
    final bg = !enabled ? MuColors.bg3 : (primary ? MuColors.primary : MuColors.bg2);
    final fg = !enabled ? MuColors.ink3 : (primary ? MuColors.onPrimary : MuColors.ink1);
    final border = !enabled ? MuColors.lineStrong : (primary ? MuColors.primary : MuColors.lineStrong);
    return Pressable(
      radius: 99,
      minSize: const Size(48, 48),
      dimDisabled: false,
      semanticLabel: semanticLabel,
      onTap: enabled ? onTap : null,
      child: Container(
        constraints: const BoxConstraints(minHeight: 36),
        padding: const EdgeInsets.symmetric(horizontal: MuSpace.x3, vertical: 6),
        decoration: BoxDecoration(
          color: bg,
          borderRadius: BorderRadius.circular(99),
          border: Border.all(color: border),
        ),
        alignment: Alignment.center,
        child: Text(
          label,
          maxLines: 1,
          softWrap: false,
          style: MuText.label.copyWith(color: fg, fontWeight: FontWeight.w600),
        ),
      ),
    );
  }

  Widget _buildDual() {
    final enabled = widget.action == ComposerAction.runSend;
    return Padding(
      padding: const EdgeInsets.only(right: 6),
      child: Wrap(
        alignment: WrapAlignment.end,
        crossAxisAlignment: WrapCrossAlignment.center,
        spacing: 6,
        runSpacing: 4,
        children: [
          _pill(
            label: 'Queue',
            semanticLabel: 'Queue, send after current run',
            primary: false,
            enabled: enabled,
            onTap: widget.onSend,
          ),
          _pill(
            label: 'Send now',
            semanticLabel: 'Send now, interrupt current run',
            primary: true,
            enabled: enabled,
            onTap: widget.onSendNow,
          ),
        ],
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final nowDual = _isDual(widget.action);
    return AnimatedBuilder(
      animation: _split,
      builder: (context, _) {
        final v = _split.value.clamp(0.0, 1.0);
        if (v <= 0.001 && !_split.isAnimating) return _buildSingle();
        if (v >= 0.999 && !_split.isAnimating) return _buildDual();
        return Stack(
          alignment: Alignment.centerRight,
          children: [
            IgnorePointer(
              ignoring: nowDual,
              child: ExcludeSemantics(
                excluding: nowDual,
                child: Opacity(
                  opacity: (1.0 - v * 1.4).clamp(0.0, 1.0),
                  child: _buildSingle(),
                ),
              ),
            ),
            IgnorePointer(
              ignoring: !nowDual,
              child: ExcludeSemantics(
                excluding: !nowDual,
                child: ClipRect(
                  child: Align(
                    alignment: Alignment.centerRight,
                    widthFactor: v,
                    heightFactor: 1,
                    child: Opacity(
                      opacity: v,
                      child: _buildDual(),
                    ),
                  ),
                ),
              ),
            ),
          ],
        );
      },
    );
  }
}
