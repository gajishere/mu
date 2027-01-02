//! Pure-Rust C-ABI FFI client for mu Mobile (Android / iOS Flutter `dart:ffi`).
//!
//! Connects directly to mu Desktop's Iroh 1.6 QUIC server (`ALPN = /mu/remote/1`)
//! using a persistent device Ed25519 keypair + QR pairing ticket (`mu-pair://...`).
//!
//! See "FFI surface" in `mobile/PROTOCOL.md` for the event contract.
//!
//! String ownership: every `*mut c_char` returned by a `mu_remote_*` function is allocated by
//! Rust (`CString::into_raw`) and must be released with `mu_remote_free_string` exactly once
//! (unknown/double frees are no-ops). Input `*const c_char` are borrowed for the duration of
//! the call (the caller frees them); they must be NULL or NUL-terminated, length-capped, UTF-8.
//! See the "Pointer contract" comment above `cstr_arg_max`.

mod errors;
mod queue;

use anyhow::{Context, Result, anyhow};
use iroh::endpoint::{ApplicationClose, Connection, ConnectionError, RecvStream, SendStream};
use iroh::{Endpoint, EndpointAddr, SecretKey, endpoint::presets};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::ffi::{CString, c_char};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::sync::{mpsc, oneshot, watch};

use errors::{INTERNAL, NETWORK, PROTOCOL, STALE, TIMEOUT};
use queue::{EventClass, EventQueue, QUEUE_CAP_BYTES, splice_conn};

pub const MU_REMOTE_ALPN: &[u8] = b"/mu/remote/1";
pub const PROTO_VERSION: u32 = 2;
pub const ABI_VERSION: u32 = 3;

/// Overall budget for dial + handshake + the desktop's first line (welcome/error).
const HANDSHAKE_BUDGET: Duration = Duration::from_secs(20);
const FIRST_DIAL: Duration = Duration::from_secs(10);
const ONLINE_WAIT: Duration = Duration::from_secs(5);
/// The desktop pushes at least every 5 s; silence for this long means the link is dead.
const STALE_AFTER: Duration = Duration::from_secs(20);
/// In quiet mode the desktop sends a sign of life every 15 s.
const STALE_AFTER_QUIET: Duration = Duration::from_secs(50);
/// Max zstd window accepted from the desktop (2^23 = 8 MiB).
const ZSTD_MAX_WINDOW_LOG: u32 = 23;
/// Base reply deadline for a request; large commands (attachment uploads) get more time.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const REQUEST_TIMEOUT_MAX: Duration = Duration::from_secs(180);

/// 15 s + 1 s per 100 KB (100 * 1024 bytes) of command line, capped at 180 s.
pub fn request_timeout(line_len: usize) -> Duration {
    let extra = Duration::from_secs((line_len / (100 * 1024)) as u64);
    (REQUEST_TIMEOUT + extra).min(REQUEST_TIMEOUT_MAX)
}
const MAX_OUT_LINE: usize = 32 * 1024 * 1024;
const MAX_IN_LINE: usize = 16 * 1024 * 1024;
const MAX_OUT_QUEUED: usize = 96 * 1024 * 1024;
const MAX_PENDING: usize = 256;
const MAX_TICKET_LEN: usize = 16 * 1024;

// ============================================================================
// Pairing ticket
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairingTicket {
    pub v: u8,
    pub addr: EndpointAddr,
    pub token: String,
    pub host: String,
}

fn base64_decode(input: &str) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    for b in input.bytes() {
        if b.is_ascii_whitespace() || b == b'=' {
            continue;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return Err(anyhow!("Unexpected base64 byte: {b}")),
        };
        buf = (buf << 6) | (val as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    Ok(out)
}

impl PairingTicket {
    pub fn decode(raw: &str) -> Result<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(anyhow!("Empty pairing ticket"));
        }
        if trimmed.len() > MAX_TICKET_LEN {
            return Err(anyhow!("Pairing ticket is too large"));
        }
        let stripped = trimmed.strip_prefix("mu-pair://").unwrap_or(trimmed);
        let bytes = base64_decode(stripped).context("Invalid base64 in mu-pair ticket")?;
        let ticket: Self = serde_json::from_slice(&bytes).context("Invalid ticket JSON")?;
        Ok(ticket)
    }
}

// ============================================================================
// Device identity key
// ============================================================================

#[derive(Debug)]
pub struct KeyError {
    pub code: &'static str,
    pub msg: String,
}

/// Loads the persistent device key. Never regenerates when the file exists but cannot be used,
/// and fails (instead of silently continuing with a throwaway identity) when it cannot persist.
pub fn load_or_create_client_key(key_dir: &str) -> std::result::Result<SecretKey, KeyError> {
    let trimmed = key_dir.trim();
    if trimmed.is_empty() {
        return Err(KeyError {
            code: "key_dir_missing",
            msg: "No storage folder for the device identity key".into(),
        });
    }
    let path = PathBuf::from(trimmed).join("mu_mobile_key.bin");
    match std::fs::read(&path) {
        Ok(bytes) => {
            if bytes.len() == 32 {
                let mut arr = [0u8; 32];
                arr.copy_from_slice(&bytes);
                Ok(SecretKey::from_bytes(&arr))
            } else {
                Err(KeyError {
                    code: "key_corrupt",
                    msg: format!(
                        "Device identity key file is damaged ({} bytes): {}",
                        bytes.len(),
                        path.display()
                    ),
                })
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let sk = SecretKey::generate();
            if let Some(p) = path.parent() {
                std::fs::create_dir_all(p).map_err(|e| KeyError {
                    code: "key_write_failed",
                    msg: format!("Cannot create the identity key folder: {e}"),
                })?;
            }
            let tmp = path.with_extension("tmp");
            let write = std::fs::write(&tmp, sk.to_bytes()).and_then(|_| std::fs::rename(&tmp, &path));
            if let Err(e) = write {
                let _ = std::fs::remove_file(&tmp);
                return Err(KeyError {
                    code: "key_write_failed",
                    msg: format!("Cannot save the device identity key (pairing would be lost): {e}"),
                });
            }
            Ok(sk)
        }
        Err(e) => Err(KeyError {
            code: "key_unreadable",
            msg: format!("Cannot read the device identity key: {e}"),
        }),
    }
}

// ============================================================================
// Hello, pending requests, failures
// ============================================================================

pub fn build_hello(token: &str, device_name: &str, app_version: &str, caps: &[String]) -> String {
    let mut all_caps: Vec<String> = caps.to_vec();
    if !all_caps.iter().any(|c| c == "zstd") {
        all_caps.push("zstd".to_string());
    }
    format!(
        "{}\n",
        json!({
            "type": "hello",
            "token": token,
            "device_name": device_name,
            "client": {"proto": PROTO_VERSION, "app_version": app_version, "caps": all_caps},
        })
    )
}

fn id_key(id: &Value) -> String {
    match id {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

pub fn reply_error(id: &Value, err: &str) -> Value {
    json!({"type": "reply", "id": id, "data": {"ok": false, "error": err}})
}

#[derive(Default)]
pub struct Pending {
    map: HashMap<String, (Value, Instant)>,
}

impl Pending {
    pub fn insert(&mut self, id: Value, deadline: Instant) -> bool {
        if self.map.len() >= MAX_PENDING {
            return false;
        }
        self.map.insert(id_key(&id), (id, deadline));
        true
    }
    /// True if the id was pending (and is now settled).
    pub fn take(&mut self, id: &Value) -> bool {
        self.map.remove(&id_key(id)).is_some()
    }
    pub fn expire(&mut self, now: Instant) -> Vec<Value> {
        let dead: Vec<String> = self
            .map
            .iter()
            .filter(|(_, (_, d))| *d <= now)
            .map(|(k, _)| k.clone())
            .collect();
        dead.into_iter().filter_map(|k| self.map.remove(&k)).map(|(id, _)| id).collect()
    }
    pub fn drain(&mut self) -> Vec<Value> {
        self.map.drain().map(|(_, (id, _))| id).collect()
    }
    pub fn len(&self) -> usize {
        self.map.len()
    }
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

/// Emits `reply{ok:false,error}` for every pending request (connection dropped).
fn fail_pending(queue: &mut EventQueue, conn: u64, pending: &mut Pending, err: &str) {
    for id in pending.drain() {
        queue.push_value(conn, reply_error(&id, err));
    }
}

/// Emits `error:"timeout"` replies for requests older than the deadline.
fn expire_pending(queue: &mut EventQueue, conn: u64, pending: &mut Pending, now: Instant) {
    for id in pending.expire(now) {
        queue.push_value(conn, reply_error(&id, "timeout"));
    }
}

#[derive(Debug, Clone)]
pub struct Fail {
    pub kind: &'static str,
    pub code: &'static str,
    pub msg: String,
}

impl Fail {
    fn new(kind: &'static str, code: &'static str, msg: impl Into<String>) -> Self {
        Self { kind, code, msg: msg.into() }
    }
}

fn status_event(state: &str, f: &Fail, reason: Option<&str>) -> Value {
    let mut v = json!({
        "type": "status",
        "state": state,
        "kind": f.kind,
        "code": f.code,
        "error": f.msg,
        "retryable": errors::retryable(f.kind),
    });
    if let Some(r) = reason {
        v["reason"] = json!(r);
    }
    v
}

// ============================================================================
// Global client state
// ============================================================================

struct Active {
    conn: u64,
    out_tx: mpsc::UnboundedSender<String>,
    out_bytes: Arc<AtomicUsize>,
    cancel: watch::Sender<bool>,
    quiet: watch::Sender<bool>,
    pending: Arc<Mutex<Pending>>,
}

#[derive(Default)]
struct TrafficStats {
    closed_bytes: u64,
    live: Option<Connection>,
}

impl TrafficStats {
    fn conn_bytes(conn: &Connection) -> u64 {
        let s = conn.stats();
        s.udp_rx.bytes.saturating_add(s.udp_tx.bytes)
    }

    fn set_live(&mut self, conn: Connection) {
        if let Some(prev) = self.live.replace(conn) {
            self.closed_bytes = self.closed_bytes.saturating_add(Self::conn_bytes(&prev));
        }
    }

    fn finish_live(&mut self, conn: &Connection) {
        if self.live.as_ref().is_some_and(|c| c.stable_id() == conn.stable_id()) {
            if let Some(c) = self.live.take() {
                self.closed_bytes = self.closed_bytes.saturating_add(Self::conn_bytes(&c));
            }
        }
    }

    fn total_bytes(&self) -> u64 {
        let live = self.live.as_ref().map(Self::conn_bytes).unwrap_or(0);
        self.closed_bytes.saturating_add(live)
    }
}

struct Client {
    rt: tokio::runtime::Runtime,
    queue: Arc<Mutex<EventQueue>>,
    active: Mutex<Option<Active>>,
    endpoint: tokio::sync::Mutex<Option<([u8; 32], Endpoint)>>,
    traffic: Mutex<TrafficStats>,
}

static CLIENT: OnceLock<Client> = OnceLock::new();
static CONN_SEQ: AtomicU64 = AtomicU64::new(0);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn client() -> &'static Client {
    CLIENT.get_or_init(|| {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("tokio runtime");
        Client {
            rt,
            queue: Arc::new(Mutex::new(EventQueue::new(QUEUE_CAP_BYTES))),
            active: Mutex::new(None),
            endpoint: tokio::sync::Mutex::new(None),
            traffic: Mutex::new(TrafficStats::default()),
        }
    })
}

fn emit(conn: u64, ev: Value) {
    lock(&client().queue).push_value(conn, ev);
}

/// Returns (and caches) an Endpoint bound to `sk`; rebuilds only if the key changed or it closed.
async fn endpoint_for(sk: &SecretKey) -> Result<(Endpoint, bool)> {
    let mut g = client().endpoint.lock().await;
    let kb = sk.to_bytes();
    if let Some((k, ep)) = g.as_ref() {
        if *k == kb && !ep.is_closed() {
            return Ok((ep.clone(), false));
        }
    }
    if let Some((_, old)) = g.take() {
        old.close().await;
    }
    let ep = Endpoint::builder(presets::N0).secret_key(sk.clone()).bind().await?;
    *g = Some((kb, ep.clone()));
    Ok((ep, true))
}

// ============================================================================
// Connection task
// ============================================================================

struct Params {
    conn_id: u64,
    ticket: PairingTicket,
    hello: String,
    sk: SecretKey,
    out_rx: mpsc::UnboundedReceiver<String>,
    out_bytes: Arc<AtomicUsize>,
    quiet_rx: watch::Receiver<bool>,
    pending: Arc<Mutex<Pending>>,
}

struct CloseOnDrop(Connection);
impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        lock(&client().traffic).finish_live(&self.0);
        self.0.close(0u32.into(), b"bye");
    }
}

struct ZstdLineDecoder {
    dec: zstd::stream::raw::Decoder<'static>,
    out: Vec<u8>,
    pos: usize,
    len: usize,
    /// True when the last `dec.run` filled `out` completely, so zstd may still hold
    /// decoded output internally even if all input bytes were consumed.
    may_have_more: bool,
}

impl ZstdLineDecoder {
    fn new() -> std::io::Result<Self> {
        let mut dec = zstd::stream::raw::Decoder::new()?;
        dec.set_parameter(zstd::zstd_safe::DParameter::WindowLogMax(ZSTD_MAX_WINDOW_LOG))?;
        Ok(Self {
            dec,
            out: vec![0u8; 64 * 1024],
            pos: 0,
            len: 0,
            may_have_more: false,
        })
    }
}

/// Newline-delimited reader with a hard per-line size limit (cancel-safe) and optional zstd stream.
pub struct LineReader<R> {
    r: BufReader<R>,
    buf: Vec<u8>,
    max: usize,
    /// When bytes last arrived, also in the middle of a long line.
    last_rx: tokio::time::Instant,
    zstd: Option<ZstdLineDecoder>,
}

#[derive(Debug)]
pub enum LineErr {
    TooLong,
    Decode(std::io::Error),
    Io(std::io::Error),
}

impl<R: AsyncRead + Unpin> LineReader<R> {
    pub fn new(r: R, max: usize) -> Self {
        Self {
            r: BufReader::new(r),
            buf: Vec::new(),
            max,
            last_rx: tokio::time::Instant::now(),
            zstd: None,
        }
    }

    /// Switches the reader to decompressing a continuous zstd stream from this point on.
    /// Any bytes already buffered behind the previous line are fed into the decoder.
    pub fn enable_zstd(&mut self) -> std::io::Result<()> {
        self.zstd = Some(ZstdLineDecoder::new()?);
        Ok(())
    }

    pub async fn next_line(&mut self) -> std::result::Result<Option<String>, LineErr> {
        if self.zstd.is_none() {
            return self.next_line_plain().await;
        }
        self.next_line_zstd().await
    }

    async fn next_line_plain(&mut self) -> std::result::Result<Option<String>, LineErr> {
        loop {
            let chunk = self.r.fill_buf().await.map_err(LineErr::Io)?;
            if chunk.is_empty() {
                return Ok(None);
            }
            self.last_rx = tokio::time::Instant::now();
            match chunk.iter().position(|b| *b == b'\n') {
                Some(i) => {
                    if self.buf.len() + i > self.max {
                        self.buf = Vec::new();
                        return Err(LineErr::TooLong);
                    }
                    self.buf.extend_from_slice(&chunk[..i]);
                    self.r.consume(i + 1);
                    let line = std::mem::take(&mut self.buf);
                    return Ok(Some(String::from_utf8_lossy(&line).into_owned()));
                }
                None => {
                    let n = chunk.len();
                    if self.buf.len() + n > self.max {
                        self.buf = Vec::new();
                        return Err(LineErr::TooLong);
                    }
                    self.buf.extend_from_slice(chunk);
                    self.r.consume(n);
                }
            }
        }
    }

    async fn next_line_zstd(&mut self) -> std::result::Result<Option<String>, LineErr> {
        use zstd::stream::raw::{InBuffer, Operation, OutBuffer};
        loop {
            {
                let dec = self.zstd.as_mut().expect("zstd enabled");
                if dec.pos < dec.len {
                    let avail = &dec.out[dec.pos..dec.len];
                    match avail.iter().position(|b| *b == b'\n') {
                        Some(i) => {
                            if self.buf.len() + i > self.max {
                                self.buf = Vec::new();
                                dec.pos += i + 1;
                                return Err(LineErr::TooLong);
                            }
                            self.buf.extend_from_slice(&avail[..i]);
                            dec.pos += i + 1;
                            let line = std::mem::take(&mut self.buf);
                            return Ok(Some(String::from_utf8_lossy(&line).into_owned()));
                        }
                        None => {
                            let n = avail.len();
                            if self.buf.len() + n > self.max {
                                self.buf = Vec::new();
                                dec.pos = 0;
                                dec.len = 0;
                                dec.may_have_more = false;
                                return Err(LineErr::TooLong);
                            }
                            self.buf.extend_from_slice(avail);
                            dec.pos = 0;
                            dec.len = 0;
                        }
                    }
                }
                if dec.may_have_more {
                    let mut in_buf = InBuffer::around(&[]);
                    let mut out_buf = OutBuffer::around(&mut dec.out[..]);
                    let res = dec.dec.run(&mut in_buf, &mut out_buf);
                    let produced = out_buf.pos();
                    res.map_err(LineErr::Decode)?;
                    dec.pos = 0;
                    dec.len = produced;
                    dec.may_have_more = produced == dec.out.len();
                    if produced > 0 {
                        continue;
                    }
                }
            }

            let chunk = self.r.fill_buf().await.map_err(LineErr::Io)?;
            if chunk.is_empty() {
                return Ok(None);
            }
            self.last_rx = tokio::time::Instant::now();

            let dec = self.zstd.as_mut().expect("zstd enabled");
            let mut in_buf = InBuffer::around(chunk);
            let mut out_buf = OutBuffer::around(&mut dec.out[..]);
            let res = dec.dec.run(&mut in_buf, &mut out_buf);
            let consumed = in_buf.pos();
            let produced = out_buf.pos();
            self.r.consume(consumed);
            res.map_err(LineErr::Decode)?;
            dec.pos = 0;
            dec.len = produced;
            dec.may_have_more = produced == dec.out.len();
            if consumed == 0 && produced == 0 {
                return Err(LineErr::Decode(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "zstd decoder made no progress",
                )));
            }
        }
    }
}

#[derive(Deserialize)]
struct Head {
    #[serde(rename = "type")]
    ty: Option<String>,
    id: Option<Value>,
    enc: Option<String>,
    action: Option<String>,
}

async fn wait_cancel(rx: &mut watch::Receiver<bool>) {
    loop {
        if *rx.borrow() {
            return;
        }
        if rx.changed().await.is_err() {
            return;
        }
    }
}

async fn handshake(
    sk: &SecretKey,
    ticket: &PairingTicket,
    hello: &str,
) -> std::result::Result<(CloseOnDrop, SendStream, RecvStream), Fail> {
    let (ep, fresh) = endpoint_for(sk)
        .await
        .map_err(|e| Fail::new(INTERNAL, "endpoint_init", format!("Iroh init failed: {e}")))?;
    if fresh {
        // Cold start: give relay/STUN discovery a moment so the first dial succeeds.
        let _ = tokio::time::timeout(ONLINE_WAIT, ep.online()).await;
    }
    let first = tokio::time::timeout(FIRST_DIAL, ep.connect(ticket.addr.clone(), MU_REMOTE_ALPN)).await;
    let conn = match first {
        Ok(Ok(c)) => c,
        other => {
            let hint = match other {
                Ok(Err(e)) => e.to_string(),
                _ => "timed out".to_string(),
            };
            // Cached LAN IPs may be stale: dial by EndpointId via discovery + relay.
            ep.connect(EndpointAddr::new(ticket.addr.id), MU_REMOTE_ALPN)
                .await
                .map_err(|e| {
                    Fail::new(NETWORK, "connect_failed", format!("Connection failed: {e} (first attempt: {hint})"))
                })?
        }
    };
    let guard = CloseOnDrop(conn.clone());
    let (mut send, recv) = conn
        .open_bi()
        .await
        .map_err(|e| Fail::new(NETWORK, "open_stream", format!("Failed to open Iroh stream: {e}")))?;
    send.write_all(hello.as_bytes())
        .await
        .map_err(|e| Fail::new(NETWORK, "send_hello", format!("Failed to send handshake: {e}")))?;
    Ok((guard, send, recv))
}

fn close_reason_fail(conn: &Connection) -> Option<Fail> {
    match conn.close_reason()? {
        ConnectionError::ApplicationClosed(ApplicationClose { reason, .. }) => {
            let text = String::from_utf8_lossy(&reason[..]).into_owned();
            let (kind, code) = errors::classify_desktop_error(&text);
            if kind == errors::AUTH || code == "bad_handshake" {
                Some(Fail::new(kind, code, format!("mu Desktop closed the connection ({text})")))
            } else {
                None
            }
        }
        _ => None,
    }
}

async fn run_connection(p: Params, mut cancel: watch::Receiver<bool>) {
    let conn_id = p.conn_id;
    let pending = p.pending.clone();
    let deadline = tokio::time::Instant::now() + HANDSHAKE_BUDGET;

    // ---- dial + hello (cancelled silently on supersede) ----
    let hs = tokio::select! {
        _ = wait_cancel(&mut cancel) => return,
        r = tokio::time::timeout_at(deadline, handshake(&p.sk, &p.ticket, &p.hello)) => r,
    };
    let (guard, mut send, recv) = match hs {
        Ok(Ok(x)) => x,
        Ok(Err(f)) => {
            emit(conn_id, status_event("error", &f, None));
            return;
        }
        Err(_) => {
            let f = Fail::new(TIMEOUT, "dial_timeout", "Timed out connecting to mu Desktop");
            emit(conn_id, status_event("error", &f, None));
            return;
        }
    };
    lock(&client().traffic).set_live(guard.0.clone());

    // ---- writer ----
    let mut out_rx = p.out_rx;
    let out_bytes = p.out_bytes.clone();
    let (wdone_tx, mut wdone_rx) = oneshot::channel::<String>();
    let writer = tokio::spawn(async move {
        while let Some(line) = out_rx.recv().await {
            let n = line.len();
            let r = send.write_all(line.as_bytes()).await;
            out_bytes.fetch_sub(n, Ordering::Relaxed);
            if let Err(e) = r {
                let _ = wdone_tx.send(format!("Write failed: {e}"));
                return;
            }
        }
    });

    // ---- read loop ----
    let mut lines = LineReader::new(recv, MAX_IN_LINE);
    let mut quiet_rx = p.quiet_rx;
    let mut welcomed = false;
    let mut got_any = false;
    let mut fatal: Option<Fail> = None;
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let end: Option<(Fail, &'static str)> = loop {
        let stale_after = if *quiet_rx.borrow() { STALE_AFTER_QUIET } else { STALE_AFTER };
        let wd = if got_any { lines.last_rx + stale_after } else { deadline };
        tokio::select! {
            _ = wait_cancel(&mut cancel) => { writer.abort(); return; }
            _ = quiet_rx.changed() => {}
            _ = tokio::time::sleep_until(wd) => {
                if got_any {
                    let secs = stale_after.as_secs();
                    break Some((Fail::new(STALE, "stale", format!("No data from mu Desktop for {secs} seconds")), "stale"));
                }
                break Some((Fail::new(TIMEOUT, "handshake_timeout", "mu Desktop did not answer the handshake"), "timeout"));
            }
            Ok(msg) = &mut wdone_rx => {
                
                break Some((Fail::new(NETWORK, "write_failed", msg), "network"));
            }
            _ = tick.tick() => {
                let mut q = lock(&client().queue);
                let mut pg = lock(&pending);
                expire_pending(&mut q, conn_id, &mut pg, Instant::now());
            }
            next = lines.next_line() => {
                match next {
                    Ok(Some(line)) => {
                        got_any = true;
                        let t = line.trim();
                        if t.is_empty() { continue; }
                        let Ok(head) = serde_json::from_str::<Head>(t) else { continue };
                        let ty = head.ty.clone().unwrap_or_default();
                        let class = EventClass::of_type(&ty);
                        match ty.as_str() {
                            "welcome" => {
                                welcomed = true;
                                if head.enc.as_deref() == Some("zstd") {
                                    if let Err(e) = lines.enable_zstd() {
                                        break Some((Fail::new(NETWORK, "decode_failed", format!("Failed to start zstd decoder: {e}")), "network"));
                                    }
                                }
                            }
                            "error" => {
                                let v: Value = serde_json::from_str(t).unwrap_or(Value::Null);
                                let msg = v.get("error").and_then(Value::as_str).unwrap_or("Remote error").to_string();
                                let (kind, code) = errors::classify_desktop_error(&msg);
                                let mut out = v;
                                if let Some(o) = out.as_object_mut() {
                                    o.insert("kind".into(), json!(kind));
                                    o.insert("code".into(), json!(code));
                                    o.insert("retryable".into(), json!(errors::retryable(kind)));
                                }
                                emit(conn_id, out);
                                fatal = Some(Fail::new(kind, code, msg));
                                continue;
                            }
                            "reply" => {
                                if let Some(id) = &head.id {
                                    if !lock(&pending).take(id) {
                                        continue; // late reply to an already timed-out/unknown request
                                    }
                                }
                            }
                            _ => {}
                        }
                        if let Some(text) = splice_conn(t, conn_id) {
                            lock(&client().queue).push_raw(conn_id, class, text, head.id.clone());
                        }
                    }
                    Ok(None) => break Some((Fail::new(NETWORK, "closed", "Connection closed by mu Desktop"), "remote_closed")),
                    Err(LineErr::TooLong) => break Some((Fail::new(PROTOCOL, "line_too_long", "mu Desktop sent an oversized message"), "protocol")),
                    Err(LineErr::Decode(e)) => break Some((Fail::new(NETWORK, "decode_failed", format!("Stream decode failed: {e}")), "network")),
                    Err(LineErr::Io(e)) => break Some((Fail::new(NETWORK, "read_failed", format!("Connection lost: {e}")), "network")),
                }
            }
        }
    };
    writer.abort();

    let (mut f, reason) = end.unwrap_or_else(|| (Fail::new(NETWORK, "closed", "Disconnected"), "remote_closed"));
    if let Some(cf) = fatal.or_else(|| close_reason_fail(&guard.0)) {
        if f.kind == NETWORK {
            f = cf;
        }
    }
    {
        let mut q = lock(&client().queue);
        let mut pg = lock(&pending);
        fail_pending(&mut q, conn_id, &mut pg, "disconnected");
        let state = if welcomed { "disconnected" } else { "error" };
        q.push_value(conn_id, status_event(state, &f, Some(reason)));
    }
    drop(guard);
}

// ============================================================================
// Public Rust API (also used by the C exports and tests)
// ============================================================================

#[derive(Debug, Clone)]
pub struct ConnectError {
    pub conn: u64,
    pub kind: &'static str,
    pub code: &'static str,
    pub msg: String,
}

/// Starts a connection attempt and returns its `conn` id. Any previous connection is cancelled
/// and its late events are dropped.
pub fn connect_rust(
    ticket_raw: &str,
    device_name: &str,
    key_dir: &str,
    app_version: &str,
    caps: &[String],
) -> std::result::Result<u64, ConnectError> {
    let r = client();
    let mut active = lock(&r.active);
    let conn_id = CONN_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    if let Some(prev) = active.take() {
        let _ = prev.cancel.send(true);
    }
    lock(&r.queue).begin(conn_id);

    let fail = |kind: &'static str, code: &'static str, msg: String| {
        let f = Fail::new(kind, code, msg.clone());
        emit(conn_id, status_event("error", &f, None));
        ConnectError { conn: conn_id, kind, code, msg }
    };

    let ticket = PairingTicket::decode(ticket_raw)
        .map_err(|e| fail(PROTOCOL, "bad_ticket", format!("{e:#}")))?;
    let sk = load_or_create_client_key(key_dir).map_err(|e| fail(INTERNAL, e.code, e.msg))?;
    let dev_name = if device_name.trim().is_empty() {
        "mu Mobile".to_string()
    } else {
        device_name.trim().chars().take(64).collect()
    };
    let version: String = app_version.trim().chars().take(32).collect();
    let hello = build_hello(&ticket.token, &dev_name, &version, caps);

    let (out_tx, out_rx) = mpsc::unbounded_channel::<String>();
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let (quiet_tx, quiet_rx) = watch::channel(false);
    let out_bytes = Arc::new(AtomicUsize::new(0));
    let pending = Arc::new(Mutex::new(Pending::default()));
    *active = Some(Active {
        conn: conn_id,
        out_tx,
        out_bytes: out_bytes.clone(),
        cancel: cancel_tx,
        quiet: quiet_tx,
        pending: pending.clone(),
    });
    emit(conn_id, json!({"type": "status", "state": "connecting", "host": ticket.host}));

    let params = Params { conn_id, ticket, hello, sk, out_rx, out_bytes, quiet_rx, pending };
    let handle = r.rt.spawn(run_connection(params, cancel_rx));
    // Supervisor: a panic in the task must not leave the phone waiting forever.
    r.rt.spawn(async move {
        if let Err(e) = handle.await {
            if e.is_panic() {
                let f = Fail::new(INTERNAL, "panic", "Internal error in the connection task");
                emit(conn_id, status_event("error", &f, Some("panic")));
            }
        }
    });
    Ok(conn_id)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendError(pub &'static str);

/// Queues a command line. Errors are machine-readable codes:
/// `too_large`, `not_connected`, `invalid_json`, `busy`, `closed`.
pub fn send_command_rust(json_payload: &str) -> std::result::Result<(), SendError> {
    let trimmed = json_payload.trim();
    if trimmed.len() + 1 > MAX_OUT_LINE {
        return Err(SendError("too_large"));
    }
    let r = client();
    let active = lock(&r.active);
    let Some(a) = active.as_ref() else {
        return Err(SendError("not_connected"));
    };
    // `Head` only names `type` and `id`, so serde skips every other field (including a ~30 MB
    // `params`) without building a DOM: this is a validating scan, not a full parse.
    let head: Head = serde_json::from_str(trimmed).map_err(|_| SendError("invalid_json"))?;
    if a.out_bytes.load(Ordering::Relaxed) + trimmed.len() > MAX_OUT_QUEUED {
        return Err(SendError("busy"));
    }
    let id = head.id.filter(|v| !v.is_null());
    if let Some(id) = &id {
        if !lock(&a.pending).insert(id.clone(), Instant::now() + request_timeout(trimmed.len())) {
            return Err(SendError("busy"));
        }
    }
    let mut line = String::with_capacity(trimmed.len() + 1);
    line.push_str(trimmed);
    line.push('\n');
    let n = line.len();
    a.out_bytes.fetch_add(n, Ordering::Relaxed);
    if a.out_tx.send(line).is_err() {
        a.out_bytes.fetch_sub(n, Ordering::Relaxed);
        if let Some(id) = &id {
            lock(&a.pending).take(id);
        }
        return Err(SendError("closed"));
    }
    if head.action.as_deref() == Some("watch") {
        if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
            let on = v.get("params").and_then(|p| p.get("on")).and_then(Value::as_bool).unwrap_or(true);
            let _ = a.quiet.send(!on);
        }
    }
    Ok(())
}

pub fn bytes_used_rust() -> u64 {
    lock(&client().traffic).total_bytes()
}

pub fn poll_event_rust() -> Option<String> {
    lock(&client().queue).pop()
}

/// Cancels the active connection, drops any late events and closes the (battery-costly) endpoint.
/// Pending requests are NOT replied to (no events are delivered after this call): the caller
/// must fail its own pending requests.
pub fn disconnect_rust() {
    let r = client();
    let seq = {
        let mut active = lock(&r.active);
        if let Some(prev) = active.take() {
            let _ = prev.cancel.send(true);
        }
        let seq = CONN_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
        lock(&r.queue).begin(seq);
        seq
    };
    r.rt.spawn(async move {
        let mut g = client().endpoint.lock().await;
        // A newer connect() bumped the generation: keep the endpoint for it.
        if lock(&client().queue).current() == seq {
            if let Some((_, ep)) = g.take() {
                ep.close().await;
            }
        }
    });
}

pub fn current_conn() -> u64 {
    lock(&client().queue).current()
}

#[allow(dead_code)]
fn active_conn() -> Option<u64> {
    lock(&client().active).as_ref().map(|a| a.conn)
}

// ============================================================================
// C-ABI exports for Flutter `dart:ffi` (Android `libmu_remote_ffi.so` & iOS)
// ============================================================================

// Pointer contract (a C ABI cannot validate arbitrary pointers; this is what is checked):
//  * Input `*const c_char` must be NULL or point to a NUL-terminated buffer that stays valid for
//    the duration of the call. NULL is treated as an empty string. The scan for the terminator
//    stops at a per-argument length cap and fails with `arg_too_long` instead of reading on.
//    Invalid UTF-8 fails with `invalid_utf8`. A dangling/garbage non-NULL pointer is undefined
//    behaviour on the caller's side and cannot be detected here.
//  * Output strings are owned by Rust and must be released exactly once with
//    `mu_remote_free_string`. Every pointer handed out is recorded in a registry; freeing a
//    pointer that is unknown or already freed is a harmless no-op.

const ARG_MAX_TICKET: usize = 2 * MAX_TICKET_LEN;
const ARG_MAX_SHORT: usize = 4 * 1024;
const ARG_MAX_CAPS: usize = 64 * 1024;
const ARG_MAX_COMMAND: usize = MAX_OUT_LINE + 1;

/// NULL pointer -> empty string; over-long -> `arg_too_long`; invalid UTF-8 -> `invalid_utf8`.
fn cstr_arg_max(ptr: *const c_char, max: usize) -> std::result::Result<String, &'static str> {
    if ptr.is_null() {
        return Ok(String::new());
    }
    let mut len = 0usize;
    // SAFETY: the caller promised a NUL-terminated buffer; the scan never goes past `max + 1`
    // bytes, so a missing terminator in a larger buffer is reported instead of read through.
    unsafe {
        while *ptr.add(len) != 0 {
            len += 1;
            if len > max {
                return Err("arg_too_long");
            }
        }
        let bytes = std::slice::from_raw_parts(ptr as *const u8, len);
        std::str::from_utf8(bytes).map(str::to_owned).map_err(|_| "invalid_utf8")
    }
}

#[cfg(test)]
fn cstr_arg(ptr: *const c_char) -> std::result::Result<String, &'static str> {
    cstr_arg_max(ptr, ARG_MAX_SHORT)
}

/// Addresses of strings handed to the caller and not yet freed.
fn handed_out() -> &'static Mutex<std::collections::HashSet<usize>> {
    static SET: OnceLock<Mutex<std::collections::HashSet<usize>>> = OnceLock::new();
    SET.get_or_init(Default::default)
}

fn to_c_string(s: String) -> *mut c_char {
    match CString::new(s.replace('\0', "")) {
        Ok(c) => {
            let p = c.into_raw();
            lock(handed_out()).insert(p as usize);
            p
        }
        Err(_) => std::ptr::null_mut(),
    }
}

fn ffi_guard<F: FnOnce() -> *mut c_char>(f: F) -> *mut c_char {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(p) => p,
        Err(_) => to_c_string(json!({"ok": false, "error": "panic", "kind": INTERNAL}).to_string()),
    }
}

fn connect_result_json(r: std::result::Result<u64, ConnectError>) -> String {
    match r {
        Ok(conn) => json!({"ok": true, "conn": conn}).to_string(),
        Err(e) => json!({"ok": false, "conn": e.conn, "kind": e.kind, "code": e.code, "error": e.msg}).to_string(),
    }
}

fn send_result_json(r: std::result::Result<(), SendError>) -> *mut c_char {
    match r {
        Ok(()) => std::ptr::null_mut(),
        Err(e) => to_c_string(json!({"ok": false, "error": e.0}).to_string()),
    }
}

fn parse_caps(s: &str) -> Vec<String> {
    serde_json::from_str::<Vec<String>>(s).unwrap_or_default().into_iter().take(64).collect()
}

/// ABI version of this library (currently 3).
#[unsafe(no_mangle)]
pub extern "C" fn mu_remote_abi_version() -> u32 {
    ABI_VERSION
}

/// Cumulative UDP-level bytes sent and received across all connections in this process.
#[unsafe(no_mangle)]
pub extern "C" fn mu_remote_bytes_used() -> u64 {
    catch_unwind(bytes_used_rust).unwrap_or(0)
}

/// Connects (v2). Always returns a JSON string (free it): `{"ok":true,"conn":N}` or
/// `{"ok":false,"conn":N,"kind":..,"code":..,"error":..}`. `caps_json` is a JSON array of strings.
#[unsafe(no_mangle)]
pub extern "C" fn mu_remote_connect_v2(
    ticket: *const c_char,
    device_name: *const c_char,
    key_dir: *const c_char,
    app_version: *const c_char,
    caps_json: *const c_char,
) -> *mut c_char {
    ffi_guard(|| {
        let args = (|| {
            Ok::<_, &'static str>((
                cstr_arg_max(ticket, ARG_MAX_TICKET)?,
                cstr_arg_max(device_name, ARG_MAX_SHORT)?,
                cstr_arg_max(key_dir, ARG_MAX_SHORT)?,
                cstr_arg_max(app_version, ARG_MAX_SHORT)?,
                cstr_arg_max(caps_json, ARG_MAX_CAPS)?,
            ))
        })();
        match args {
            Ok((t, d, k, v, c)) => to_c_string(connect_result_json(connect_rust(&t, &d, &k, &v, &parse_caps(&c)))),
            Err(code) => to_c_string(
                json!({"ok": false, "conn": 0, "kind": INTERNAL, "code": code, "error": "Invalid string argument"})
                    .to_string(),
            ),
        }
    })
}

/// Legacy connect (kept for old callers). Returns NULL on success or an error message.
#[unsafe(no_mangle)]
pub extern "C" fn mu_remote_connect(
    ticket: *const c_char,
    device_name: *const c_char,
    key_dir: *const c_char,
) -> *mut c_char {
    ffi_guard(|| {
        let (Ok(t), Ok(d), Ok(k)) = (
            cstr_arg_max(ticket, ARG_MAX_TICKET),
            cstr_arg_max(device_name, ARG_MAX_SHORT),
            cstr_arg_max(key_dir, ARG_MAX_SHORT),
        ) else {
            return to_c_string("Invalid string argument".into());
        };
        match connect_rust(&t, &d, &k, "unknown", &[]) {
            Ok(_) => std::ptr::null_mut(),
            Err(e) => to_c_string(e.msg),
        }
    })
}

/// Sends a JSON command (`{"id":"1","action":"send_prompt","params":{...}}`).
/// Returns NULL on success or a JSON `{"ok":false,"error":code}` string (free it).
#[unsafe(no_mangle)]
pub extern "C" fn mu_remote_send(json_cmd: *const c_char) -> *mut c_char {
    ffi_guard(|| match cstr_arg_max(json_cmd, ARG_MAX_COMMAND) {
        Ok(raw) => send_result_json(send_command_rust(&raw)),
        Err(code) => to_c_string(json!({"ok": false, "error": code}).to_string()),
    })
}

/// Non-blocking poll for the next event JSON. Returns NULL if the queue is empty (free non-NULL).
#[unsafe(no_mangle)]
pub extern "C" fn mu_remote_poll_event() -> *mut c_char {
    ffi_guard(|| match poll_event_rust() {
        Some(ev) => to_c_string(ev),
        None => std::ptr::null_mut(),
    })
}

/// Disconnects the active connection; no events are delivered afterwards until the next connect.
#[unsafe(no_mangle)]
pub extern "C" fn mu_remote_disconnect() {
    let _ = catch_unwind(disconnect_rust);
}

/// Frees a string pointer returned by any `mu_remote_*` function. Call it exactly once per
/// returned pointer. NULL, a pointer this library never handed out, and a pointer that was
/// already freed are all no-ops (the pointer registry is the only check that is possible; a
/// pointer into freed-and-reused memory that happens to equal a live handle cannot be told apart).
#[unsafe(no_mangle)]
pub extern "C" fn mu_remote_free_string(ptr: *mut c_char) {
    if ptr.is_null() {
        return;
    }
    let _ = catch_unwind(|| {
        // Remove first: a second free of the same pointer finds nothing and does nothing.
        if lock(handed_out()).remove(&(ptr as usize)) {
            // SAFETY: `ptr` came from `CString::into_raw` in `to_c_string` and was still registered.
            unsafe {
                drop(CString::from_raw(ptr));
            }
        }
    });
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;

    #[test]
    fn request_timeout_scales_with_payload_and_is_capped() {
        assert_eq!(request_timeout(0), Duration::from_secs(15));
        assert_eq!(request_timeout(100 * 1024 - 1), Duration::from_secs(15));
        assert_eq!(request_timeout(100 * 1024), Duration::from_secs(16));
        assert_eq!(request_timeout(10 * 1024 * 1024), Duration::from_secs(15 + 102));
        assert_eq!(request_timeout(25 * 1024 * 1024), Duration::from_secs(180));
        assert_eq!(request_timeout(usize::MAX), Duration::from_secs(180));
    }

    #[test]
    fn free_string_is_a_noop_for_double_free_foreign_and_null_pointers() {
        let p = to_c_string("hello".into());
        assert!(!p.is_null());
        assert!(lock(handed_out()).contains(&(p as usize)));
        mu_remote_free_string(p);
        assert!(!lock(handed_out()).contains(&(p as usize)));
        // second free of the same pointer: nothing happens (would be UB without the registry)
        mu_remote_free_string(p);
        // a pointer this library never handed out, and NULL
        let foreign = CString::new("mine").unwrap();
        mu_remote_free_string(foreign.as_ptr() as *mut c_char);
        mu_remote_free_string(std::ptr::null_mut());
        assert_eq!(foreign.to_str().unwrap(), "mine", "foreign memory untouched");
    }

    #[test]
    fn long_input_strings_are_refused_not_read_through() {
        let long = CString::new(vec![b'a'; 100]).unwrap();
        assert_eq!(cstr_arg_max(long.as_ptr(), 99).unwrap_err(), "arg_too_long");
        assert_eq!(cstr_arg_max(long.as_ptr(), 100).unwrap().len(), 100);
        assert_eq!(cstr_arg_max(std::ptr::null(), 1).unwrap(), "");
    }

    fn b64(bytes: &[u8]) -> String {
        const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for c in bytes.chunks(3) {
            let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
            out.push(T[(n >> 18) as usize & 63] as char);
            out.push(T[(n >> 12) as usize & 63] as char);
            out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
            out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
        }
        out
    }

    fn sample_ticket() -> String {
        let id = SecretKey::generate().public();
        let t = PairingTicket { v: 1, addr: EndpointAddr::new(id), token: "tok".into(), host: "pc".into() };
        format!("mu-pair://{}", b64(&serde_json::to_vec(&t).unwrap()))
    }

    #[test]
    fn ticket_decode_valid() {
        let t = PairingTicket::decode(&sample_ticket()).unwrap();
        assert_eq!(t.token, "tok");
        assert_eq!(t.host, "pc");
        // also without the prefix and with whitespace
        let raw = sample_ticket();
        let bare = format!("  {}\n", raw.trim_start_matches("mu-pair://"));
        assert!(PairingTicket::decode(&bare).is_ok());
    }

    #[test]
    fn ticket_decode_invalid_and_oversized() {
        assert!(PairingTicket::decode("").is_err());
        assert!(PairingTicket::decode("mu-pair://!!!not base64!!!").is_err());
        assert!(PairingTicket::decode(&format!("mu-pair://{}", b64(b"{\"nope\":1}"))).is_err());
        assert!(PairingTicket::decode(&format!("mu-pair://{}", b64(b"not json"))).is_err());
        let huge = format!("mu-pair://{}", "A".repeat(MAX_TICKET_LEN + 1));
        let e = PairingTicket::decode(&huge).unwrap_err().to_string();
        assert!(e.contains("too large"), "{e}");
    }

    #[test]
    fn hello_shape() {
        let h = build_hello("tok", "Pixel", "0.2.0", &["ctx".to_string(), "git".to_string()]);
        assert!(h.ends_with('\n'));
        let v: Value = serde_json::from_str(h.trim()).unwrap();
        assert_eq!(v["type"], "hello");
        assert_eq!(v["token"], "tok");
        assert_eq!(v["device_name"], "Pixel");
        assert_eq!(v["client"]["proto"], 2);
        assert_eq!(v["client"]["app_version"], "0.2.0");
        assert_eq!(v["client"]["caps"], json!(["ctx", "git", "zstd"]));
    }

    #[test]
    fn pending_expire_and_disconnect_fail_requests() {
        let mut q = EventQueue::new(1 << 20);
        q.begin(5);
        let mut p = Pending::default();
        let t0 = Instant::now();
        p.insert(json!("a"), t0 + Duration::from_secs(15));
        p.insert(json!("b"), t0 + Duration::from_secs(30));
        p.insert(json!(7), t0 + Duration::from_secs(30));
        expire_pending(&mut q, 5, &mut p, t0 + Duration::from_secs(16));
        let ev: Value = serde_json::from_str(&q.pop().unwrap()).unwrap();
        assert_eq!(ev["type"], "reply");
        assert_eq!(ev["id"], "a");
        assert_eq!(ev["conn"], 5);
        assert_eq!(ev["data"], json!({"ok": false, "error": "timeout"}));
        assert!(q.pop().is_none());
        assert_eq!(p.len(), 2);
        assert!(p.take(&json!("b")));
        assert!(!p.take(&json!("b")), "settled once");
        fail_pending(&mut q, 5, &mut p, "disconnected");
        let ev: Value = serde_json::from_str(&q.pop().unwrap()).unwrap();
        assert_eq!(ev["id"], 7);
        assert_eq!(ev["data"]["error"], "disconnected");
        assert!(p.is_empty());
    }

    #[test]
    fn pending_is_bounded() {
        let mut p = Pending::default();
        let d = Instant::now() + Duration::from_secs(1);
        for i in 0..MAX_PENDING {
            assert!(p.insert(json!(i), d));
        }
        assert!(!p.insert(json!("extra"), d));
    }

    #[test]
    fn oversized_command_is_refused_locally() {
        let big = format!("{{\"id\":\"1\",\"action\":\"x\",\"params\":{{\"b\":\"{}\"}}}}", "a".repeat(MAX_OUT_LINE));
        assert_eq!(send_command_rust(&big), Err(SendError("too_large")));
        let json = send_result_json(Err(SendError("too_large")));
        let s = unsafe { CStr::from_ptr(json) }.to_str().unwrap().to_string();
        mu_remote_free_string(json);
        let v: Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v, json!({"ok": false, "error": "too_large"}));
    }

    #[test]
    fn key_missing_dir_and_unreadable_never_regenerate() {
        assert_eq!(load_or_create_client_key("  ").unwrap_err().code, "key_dir_missing");
        let dir = std::env::temp_dir().join(format!("mu_ffi_key_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let d = dir.to_str().unwrap();
        // fresh create persists and is stable
        let k1 = load_or_create_client_key(d).unwrap();
        let k2 = load_or_create_client_key(d).unwrap();
        assert_eq!(k1.to_bytes(), k2.to_bytes());
        // damaged file is reported and left untouched
        let p = dir.join("mu_mobile_key.bin");
        std::fs::write(&p, b"short").unwrap();
        assert_eq!(load_or_create_client_key(d).unwrap_err().code, "key_corrupt");
        assert_eq!(std::fs::read(&p).unwrap(), b"short");
        // unwritable location: a file where the directory should be
        let blocker = dir.join("blocker");
        std::fs::write(&blocker, b"x").unwrap();
        let e = load_or_create_client_key(blocker.join("sub").to_str().unwrap()).unwrap_err();
        // Windows reports the path as missing, so the write is what fails; Linux and Android
        // fail the read itself (ENOTDIR). Either way no key is produced.
        assert!(
            matches!(e.code, "key_write_failed" | "key_unreadable"),
            "unexpected code {}",
            e.code
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn new_connect_supersedes_old_conn_events() {
        // Uses the real global state but never touches the network: the ticket is rejected
        // after the new conn id has been issued.
        let c1 = connect_rust("garbage", "x", "", "0", &[]).unwrap_err().conn;
        assert_eq!(current_conn(), c1);
        let c2 = connect_rust("garbage", "x", "", "0", &[]).unwrap_err().conn;
        assert!(c2 > c1);
        assert_eq!(current_conn(), c2);
        emit(c1, json!({"type": "status", "state": "disconnected"}));
        let mut seen = vec![];
        while let Some(t) = poll_event_rust() {
            seen.push(serde_json::from_str::<Value>(&t).unwrap());
        }
        assert!(seen.iter().all(|v| v["conn"] == c2), "{seen:?}");
        let ev = seen.iter().find(|v| v["type"] == "status").unwrap();
        assert_eq!(ev["state"], "error");
        assert_eq!(ev["kind"], "protocol");
    }

    #[tokio::test]
    async fn line_reader_splits_and_limits() {
        let data: &[u8] = b"{\"a\":1}\n\n{\"b\":2}\npartial";
        let mut r = LineReader::new(data, 64);
        assert_eq!(r.next_line().await.unwrap().unwrap(), "{\"a\":1}");
        assert_eq!(r.next_line().await.unwrap().unwrap(), "");
        assert_eq!(r.next_line().await.unwrap().unwrap(), "{\"b\":2}");
        assert!(r.next_line().await.unwrap().is_none());

        let long = format!("{}\nok\n", "x".repeat(100));
        let mut r = LineReader::new(long.as_bytes(), 50);
        assert!(matches!(r.next_line().await, Err(LineErr::TooLong)));
    }

    /// A big snapshot on a slow link takes longer than `STALE_AFTER`; its bytes count as a sign of life.
    #[tokio::test]
    async fn part_of_a_line_counts_as_received_data() {
        use tokio::io::AsyncWriteExt;
        let (mut tx, rx) = tokio::io::duplex(64);
        let mut r = LineReader::new(rx, 64);
        let start = r.last_rx;
        let wait = Duration::from_millis(30);
        assert!(tokio::time::timeout(wait, r.next_line()).await.is_err());
        assert_eq!(r.last_rx, start);
        tx.write_all(b"{\"half").await.unwrap();
        assert!(tokio::time::timeout(wait, r.next_line()).await.is_err());
        assert!(r.last_rx > start);
        tx.write_all(b"\":1}\n").await.unwrap();
        assert_eq!(r.next_line().await.unwrap().unwrap(), "{\"half\":1}");
    }

    #[test]
    fn c_strings_null_and_invalid_utf8() {
        assert_eq!(cstr_arg(std::ptr::null()).unwrap(), "");
        let bad = CString::new(vec![0xffu8, 0xfe]).unwrap();
        assert_eq!(cstr_arg(bad.as_ptr()).unwrap_err(), "invalid_utf8");
        let p = mu_remote_connect_v2(bad.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null());
        let s = unsafe { CStr::from_ptr(p) }.to_str().unwrap().to_string();
        mu_remote_free_string(p);
        let v: Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["ok"], false);
        assert_eq!(v["code"], "invalid_utf8");
    }

    fn compress_line(enc: &mut zstd::stream::raw::Encoder<'static>, line: &[u8]) -> Vec<u8> {
        use zstd::stream::raw::{InBuffer, Operation, OutBuffer};
        let mut out = Vec::new();
        let mut scratch = [0u8; 16 * 1024];
        let mut in_b = InBuffer::around(line);
        while in_b.pos() < line.len() {
            let mut out_b = OutBuffer::around(&mut scratch[..]);
            enc.run(&mut in_b, &mut out_b).unwrap();
            out.extend_from_slice(out_b.as_slice());
        }
        loop {
            let mut out_b = OutBuffer::around(&mut scratch[..]);
            let rem = enc.flush(&mut out_b).unwrap();
            out.extend_from_slice(out_b.as_slice());
            if rem == 0 {
                break;
            }
        }
        out
    }

    #[tokio::test]
    async fn zstd_line_reader_round_trip_with_buffered_bytes_and_cancel() {
        use tokio::io::AsyncWriteExt;
        let (mut tx, rx) = tokio::io::duplex(64 * 1024);
        let mut r = LineReader::new(rx, MAX_IN_LINE);
        let mut enc = zstd::stream::raw::Encoder::new(3).unwrap();
        enc.set_parameter(zstd::zstd_safe::CParameter::WindowLog(22)).unwrap();
        enc.set_parameter(zstd::zstd_safe::CParameter::EnableLongDistanceMatching(true)).unwrap();

        // Send welcome + FIRST compressed snapshot in a single write so compressed bytes are
        // already sitting in BufReader's buffer behind welcome\n!
        let snap1 = format!("{{\"type\":\"snapshot\",\"data\":{{\"n\":1,\"t\":\"{}\"}}}}\n", "a".repeat(2000));
        let mut combined = b"{\"type\":\"welcome\",\"host\":\"pc\",\"enc\":\"zstd\"}\n".to_vec();
        combined.extend_from_slice(&compress_line(&mut enc, snap1.as_bytes()));
        tx.write_all(&combined).await.unwrap();

        let w = r.next_line().await.unwrap().unwrap();
        assert!(w.contains("\"enc\":\"zstd\""));
        r.enable_zstd().unwrap();

        let l1 = r.next_line().await.unwrap().unwrap();
        assert_eq!(l1, snap1.trim_end());

        // Write half of a reply, cancel next_line() mid-read, then write the rest + 2 growing snapshots.
        let reply = b"{\"type\":\"reply\",\"id\":\"1\",\"data\":{\"ok\":true}}\n";
        let reply_z = compress_line(&mut enc, reply);
        let split = (reply_z.len() / 2).max(1);
        tx.write_all(&reply_z[..split]).await.unwrap();
        assert!(tokio::time::timeout(Duration::from_millis(25), r.next_line()).await.is_err());

        tx.write_all(&reply_z[split..]).await.unwrap();
        let snap2 = format!("{{\"type\":\"snapshot\",\"data\":{{\"n\":2,\"t\":\"{}b\"}}}}\n", "a".repeat(2000));
        let snap3 = format!("{{\"type\":\"snapshot\",\"data\":{{\"n\":3,\"t\":\"{}bc\"}}}}\n", "a".repeat(2000));
        tx.write_all(&compress_line(&mut enc, snap2.as_bytes())).await.unwrap();
        tx.write_all(&compress_line(&mut enc, snap3.as_bytes())).await.unwrap();

        assert_eq!(r.next_line().await.unwrap().unwrap(), std::str::from_utf8(reply).unwrap().trim_end());
        assert_eq!(r.next_line().await.unwrap().unwrap(), snap2.trim_end());
        assert_eq!(r.next_line().await.unwrap().unwrap(), snap3.trim_end());
    }

    #[tokio::test]
    async fn zstd_decompression_bomb_and_corrupt_stream_are_rejected() {
        let mut enc = zstd::stream::raw::Encoder::new(3).unwrap();
        // A tiny compressed payload that expands to > 1024 bytes (MAX for this test reader).
        let bomb = format!("{}\n", "A".repeat(100_000));
        let compressed = compress_line(&mut enc, bomb.as_bytes());
        assert!(compressed.len() < 100, "compressed bomb should be tiny, got {}", compressed.len());
        let mut r = LineReader::new(compressed.as_slice(), 1024);
        r.enable_zstd().unwrap();
        assert!(matches!(r.next_line().await, Err(LineErr::TooLong)));

        // Corrupt zstd bytes yield LineErr::Decode (retryable network error).
        let garbage: &[u8] = b"\x00\x01\x02\x03not-zstd-frame";
        let mut r2 = LineReader::new(garbage, 1024);
        r2.enable_zstd().unwrap();
        assert!(matches!(r2.next_line().await, Err(LineErr::Decode(_))));
    }

    #[test]
    fn build_hello_adds_zstd_without_duplicating() {
        let h = build_hello("t", "d", "0.5.0", &["ctx".into(), "zstd".into()]);
        let v: Value = serde_json::from_str(h.trim()).unwrap();
        assert_eq!(v["client"]["caps"], json!(["ctx", "zstd"]));
    }

    fn new_test_zstd_encoder() -> zstd::stream::raw::Encoder<'static> {
        let mut enc = zstd::stream::raw::Encoder::new(3).unwrap();
        enc.set_parameter(zstd::zstd_safe::CParameter::WindowLog(22)).unwrap();
        enc.set_parameter(zstd::zstd_safe::CParameter::EnableLongDistanceMatching(true)).unwrap();
        enc
    }

    #[tokio::test]
    async fn zstd_large_200kb_and_growing_lines_arrive_without_more_data() {
        use tokio::io::AsyncWriteExt;
        let (mut tx, rx) = tokio::io::duplex(256 * 1024);
        let mut r = LineReader::new(rx, MAX_IN_LINE);
        r.enable_zstd().unwrap();
        let mut enc = new_test_zstd_encoder();

        let timeout = Duration::from_secs(2);
        let mut body = "repetitive_json_payload_".repeat(9000); // ~216 KB
        let line0 = format!("{{\"type\":\"snapshot\",\"data\":{{\"n\":0,\"body\":\"{body}\"}}}}\n");
        assert!(line0.len() > 200 * 1024);
        let z0 = compress_line(&mut enc, line0.as_bytes());
        assert!(z0.len() < 10 * 1024, "expected high compression, got {}", z0.len());
        tx.write_all(&z0).await.unwrap();
        let got0 = tokio::time::timeout(timeout, r.next_line())
            .await
            .expect("200 KB line must not stall waiting for more network data")
            .unwrap()
            .unwrap();
        assert_eq!(got0, line0.trim_end());

        // Three growing ~200 KB lines, each sent alone with no subsequent data.
        for n in 1..=3 {
            body.push_str(&format!("_step_{n}_extra_text"));
            let line = format!("{{\"type\":\"snapshot\",\"data\":{{\"n\":{n},\"body\":\"{body}\"}}}}\n");
            let z = compress_line(&mut enc, line.as_bytes());
            tx.write_all(&z).await.unwrap();
            let got = tokio::time::timeout(timeout, r.next_line())
                .await
                .unwrap_or_else(|_| panic!("growing 200 KB line {n} stalled"))
                .unwrap()
                .unwrap();
            assert_eq!(got, line.trim_end());
        }
    }

    #[tokio::test]
    async fn zstd_large_lines_fed_in_tiny_pieces_and_cancelled_mid_read() {
        use tokio::io::AsyncWriteExt;
        let (mut tx, rx) = tokio::io::duplex(256 * 1024);
        let mut r = LineReader::new(rx, MAX_IN_LINE);
        r.enable_zstd().unwrap();
        let mut enc = new_test_zstd_encoder();

        let body = "chunked_repetitive_json_".repeat(8500); // ~204 KB
        let line1 = format!("{{\"type\":\"snapshot\",\"data\":{{\"n\":1,\"body\":\"{body}\"}}}}\n");
        let z1 = compress_line(&mut enc, line1.as_bytes());
        let split = (z1.len() / 2).max(1);

        // Feed first half in tiny pieces, then cancel next_line() mid-line.
        for chunk in z1[..split].chunks(7) {
            tx.write_all(chunk).await.unwrap();
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(30), r.next_line()).await.is_err(),
            "incomplete line should time out and cancel cleanly"
        );

        // Feed remaining bytes in tiny pieces; full 200 KB line must still arrive intact.
        for chunk in z1[split..].chunks(7) {
            tx.write_all(chunk).await.unwrap();
        }
        let got1 = tokio::time::timeout(Duration::from_secs(2), r.next_line())
            .await
            .expect("200 KB line after tiny chunks and cancel must not stall")
            .unwrap()
            .unwrap();
        assert_eq!(got1, line1.trim_end());

        // Second large line also fed in tiny pieces without any following data.
        let line2 = format!("{{\"type\":\"snapshot\",\"data\":{{\"n\":2,\"body\":\"{body}more\"}}}}\n");
        let z2 = compress_line(&mut enc, line2.as_bytes());
        for chunk in z2.chunks(5) {
            tx.write_all(chunk).await.unwrap();
        }
        let got2 = tokio::time::timeout(Duration::from_secs(2), r.next_line())
            .await
            .expect("second 200 KB line in tiny chunks must not stall")
            .unwrap()
            .unwrap();
        assert_eq!(got2, line2.trim_end());
    }

    #[tokio::test]
    async fn zstd_line_exact_multiple_of_output_buffer_then_eof() {
        use tokio::io::AsyncWriteExt;
        let (mut tx, rx) = tokio::io::duplex(256 * 1024);
        let mut r = LineReader::new(rx, MAX_IN_LINE);
        r.enable_zstd().unwrap();
        let mut enc = new_test_zstd_encoder();

        // Exact multiples of 64 KiB (and 16 KiB): 65536 bytes including '\n', then 131072 bytes including '\n'.
        let exact_64k = format!("{}\n", "a".repeat(64 * 1024 - 1));
        assert_eq!(exact_64k.len(), 64 * 1024);
        let exact_128k = format!("{}\n", "b".repeat(128 * 1024 - 1));
        assert_eq!(exact_128k.len(), 128 * 1024);

        tx.write_all(&compress_line(&mut enc, exact_64k.as_bytes())).await.unwrap();
        let g1 = tokio::time::timeout(Duration::from_secs(2), r.next_line())
            .await
            .expect("exact 64 KiB line must not stall")
            .unwrap()
            .unwrap();
        assert_eq!(g1.len(), 64 * 1024 - 1);

        tx.write_all(&compress_line(&mut enc, exact_128k.as_bytes())).await.unwrap();
        let g2 = tokio::time::timeout(Duration::from_secs(2), r.next_line())
            .await
            .expect("exact 128 KiB line must not stall")
            .unwrap()
            .unwrap();
        assert_eq!(g2.len(), 128 * 1024 - 1);

        // Close stream right after an exact-multiple line: must return Ok(None), not a decode error.
        drop(tx);
        let eof = tokio::time::timeout(Duration::from_secs(2), r.next_line())
            .await
            .expect("EOF after exact-multiple line must not stall")
            .unwrap();
        assert!(eof.is_none());
    }
}
