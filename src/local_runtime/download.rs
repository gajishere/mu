//! Downloads through `curl`: resumable, checked by SHA-256 before anything gets its real name,
//! and the pinned llama.cpp builds.
//!
//! Pause is cancel; calling again resumes from the `.part` file, even after a restart.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use sha2::{Digest, Sha256};

use super::catalog::{Model, Role};
use super::{Backend, Job, LLAMA_BUILD, hardware, hidden};

const CURL: &str = if cfg!(windows) { "curl.exe" } else { "curl" };
const TAR: &str = if cfg!(windows) { "tar.exe" } else { "tar" };
/// Kept free on the disk beyond what is being downloaded.
const SPARE_DISK: u64 = 1 << 30;
const TRIES: u32 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Downloading,
    Checking,
    Unpacking,
}

#[derive(Clone, Copy, Debug)]
pub struct Progress {
    pub stage: Stage,
    pub done: u64,
    pub total: u64,
}

#[derive(Debug, PartialEq)]
pub enum Error {
    Cancelled,
    /// The same file is already being downloaded.
    Busy,
    NoSpace { need: u64, free: u64 },
    WrongChecksum,
    Network(String),
    Other(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let gb = |b: u64| b as f64 / (1u64 << 30) as f64;
        match self {
            Error::Cancelled => write!(f, "The download was stopped."),
            Error::Busy => write!(f, "This file is already being downloaded."),
            Error::NoSpace { need, free } => write!(f, "Not enough disk space: {:.1} GB are needed and {:.1} GB are free.", gb(*need), gb(*free)),
            Error::WrongChecksum => write!(f, "The downloaded file did not match its expected checksum, so it was deleted."),
            Error::Network(e) => write!(f, "The download failed: {e}. Try again to continue where it stopped."),
            Error::Other(e) => write!(f, "{e}"),
        }
    }
}
impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Other(format!("Could not write the file: {e}"))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Request<'a> {
    pub url: &'a str,
    pub sha256: &'a str,
    pub size: u64,
    pub dest: &'a Path,
    /// `None`: as fast as the connection goes.
    pub max_bytes_per_sec: Option<u64>,
}

fn sibling(dest: &Path, prefix: &str, suffix: &str) -> PathBuf {
    let name = dest.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    dest.with_file_name(format!("{prefix}{name}{suffix}"))
}

fn part(dest: &Path) -> PathBuf {
    sibling(dest, "", ".part")
}

/// How much of `dest` is already here from an earlier try.
pub fn partial_bytes(dest: &Path) -> u64 {
    fs::metadata(part(dest)).map_or(0, |m| m.len())
}

/// Throws away what was downloaded so far.
pub fn discard(dest: &Path) {
    let _ = fs::remove_file(part(dest));
}

/// Throws away what was downloaded of the engine for `backend`.
pub fn discard_runtime(backend: Backend, dir: &Path) {
    for (name, ..) in archives(backend).unwrap_or_default() {
        let dest = dir.join(".downloads").join(name);
        discard(&dest);
        let _ = fs::remove_file(dest);
    }
}

/// Held while one download runs, against this mu and any other. Windows lets go of it if mu dies.
struct Lock(File, PathBuf);

fn lock(path: PathBuf) -> Result<Lock, Error> {
    let file = File::options().create(true).truncate(false).write(true).open(&path)?;
    file.try_lock().map_err(|_| Error::Busy)?;
    Ok(Lock(file, path))
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.1);
        let _ = self.0.unlock();
    }
}

fn check_space(dir: &Path, missing: u64) -> Result<(), Error> {
    match hardware::disk_free(dir) {
        Some(free) if free < missing + SPARE_DISK => Err(Error::NoSpace { need: missing + SPARE_DISK, free }),
        _ => Ok(()),
    }
}

fn wait(cancel: &AtomicBool, time: Duration) -> Result<(), Error> {
    let end = std::time::Instant::now() + time;
    while std::time::Instant::now() < end {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// Downloads one file to `dest`. Blocking.
pub fn fetch(req: &Request, cancel: &AtomicBool, progress: &mut dyn FnMut(Progress)) -> Result<(), Error> {
    if !req.url.starts_with("https://") {
        return Err(Error::Other("Only https downloads are allowed.".into()));
    }
    // Only a checked file ever gets this name.
    if fs::metadata(req.dest).is_ok_and(|m| m.len() == req.size) {
        return Ok(());
    }
    let dir = req.dest.parent().ok_or_else(|| Error::Other("No folder to save to.".into()))?;
    fs::create_dir_all(dir)?;
    let _lock = lock(sibling(req.dest, ".", ".lock"))?;
    let part = part(req.dest);
    if partial_bytes(req.dest) > req.size {
        fs::remove_file(&part)?;
    }
    check_space(dir, req.size - partial_bytes(req.dest))?;

    let mut failures = 0;
    while partial_bytes(req.dest) < req.size {
        let before = partial_bytes(req.dest);
        let Err(problem) = curl(req, &part, cancel, progress) else { continue };
        let Error::Network(_) = problem else { return Err(problem) };
        failures = if partial_bytes(req.dest) > before { 1 } else { failures + 1 };
        if failures >= TRIES {
            return Err(problem);
        }
        wait(cancel, Duration::from_secs(1 << (failures - 1)))?;
    }

    if !checksum_matches(&part, req.sha256, cancel, progress)? {
        fs::remove_file(&part)?;
        return Err(Error::WrongChecksum);
    }
    fs::rename(&part, req.dest)?;
    Ok(())
}

fn online(req: &Request) -> Result<(), Error> {
    let host = req.url.split('/').nth(2).unwrap_or("The download server");
    crate::local_ai::mode::internet(host).map_err(Error::Other)
}

/// One run of curl, continuing `part`. `Network` errors are worth another try.
fn curl(req: &Request, part: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(Progress)) -> Result<(), Error> {
    online(req)?;
    let mut cmd = hidden(CURL);
    // `-q` first: a user's `.curlrc` must not change the download.
    cmd.args(["-q", "-sS", "-L", "--fail", "--proto", "=https", "--proto-redir", "=https", "-A", "mu-desktop"])
        // A connection that goes silent for a minute counts as lost.
        .args(["--connect-timeout", "30", "--speed-limit", "1", "--speed-time", "60", "-w", "%{http_code}", "-C", "-"]);
    if let Some(rate) = req.max_bytes_per_sec {
        cmd.args(["--limit-rate", &rate.to_string()]);
    }
    cmd.arg("-o").arg(part).arg("--").arg(req.url).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| Error::Other(format!("Could not start {CURL}: {e}")))?;
    let _job = Job::hold(&child);
    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Error::Cancelled);
        }
        // Switched to Offline: what is here is kept, and the next try continues it.
        if let Err(refused) = online(req) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(refused);
        }
        if child.try_wait()?.is_some() {
            break;
        }
        progress(Progress { stage: Stage::Downloading, done: fs::metadata(part).map_or(0, |m| m.len()), total: req.size });
        std::thread::sleep(Duration::from_millis(100));
    }
    let out = child.wait_with_output()?;
    let http: u32 = String::from_utf8_lossy(&out.stdout).trim().parse().unwrap_or(0);
    let have = fs::metadata(part).map_or(0, |m| m.len());
    progress(Progress { stage: Stage::Downloading, done: have, total: req.size });
    let code = out.status.code().unwrap_or(-1);
    let reason = || {
        let text = String::from_utf8_lossy(&out.stderr);
        text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("no details").trim().to_string()
    };
    match code {
        0 if have == req.size => Ok(()),
        0 if have < req.size => Err(Error::Network("it ended early".into())),
        0 => {
            fs::remove_file(part)?;
            Err(Error::WrongChecksum)
        }
        // The server cannot continue this file: start it over.
        33 | 36 => {
            fs::remove_file(part)?;
            Err(Error::Network(reason()))
        }
        22 if http == 416 => {
            fs::remove_file(part)?;
            Err(Error::Network(reason()))
        }
        22 if http != 429 && http < 500 => Err(Error::Other(format!("The download failed: the server answered {http}."))),
        23 => Err(Error::Other("Could not write the file. Is the disk full?".into())),
        _ => Err(Error::Network(reason())),
    }
}

fn checksum_matches(file: &Path, sha256: &str, cancel: &AtomicBool, progress: &mut dyn FnMut(Progress)) -> Result<bool, Error> {
    let mut f = File::open(file)?;
    let total = f.metadata()?.len();
    let mut hash = Sha256::new();
    let mut buf = vec![0; 1 << 20];
    let mut done = 0;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        done += n as u64;
        progress(Progress { stage: Stage::Checking, done, total });
    }
    let hex: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    Ok(hex.eq_ignore_ascii_case(sha256))
}

/// Several files as one download, with one progress bar.
fn fetch_all(files: &[(String, &str, u64, PathBuf)], cancel: &AtomicBool, progress: &mut dyn FnMut(Progress)) -> Result<(), Error> {
    let total: u64 = files.iter().map(|f| f.2).sum();
    let missing: u64 = files.iter().filter(|f| !fs::metadata(&f.3).is_ok_and(|m| m.len() == f.2)).map(|f| f.2.saturating_sub(partial_bytes(&f.3))).sum();
    if let Some((.., first)) = files.first()
        && missing > 0
    {
        check_space(first.parent().unwrap_or(first), missing)?;
    }
    let mut before = 0;
    for (url, sha256, size, dest) in files {
        let req = Request { url, sha256, size: *size, dest, max_bytes_per_sec: None };
        fetch(&req, cancel, &mut |p| progress(Progress { done: before + p.done, total, ..p }))?;
        before += size;
    }
    Ok(())
}

/// Downloads a catalog model into `models_dir`; `vision` adds the part that reads pictures.
pub fn model(model: &Model, vision: bool, models_dir: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(Progress)) -> Result<(), Error> {
    let files: Vec<_> = model
        .files
        .iter()
        .filter(|f| vision || f.role != Role::Mmproj)
        .map(|f| (model.url(f), f.sha256.as_str(), f.size, models_dir.join(f.local_name())))
        .collect();
    fetch_all(&files, cancel, progress)
}

/// `(file name, size, SHA-256)` of llama.cpp release v1.3.0 (b13865).
type Archive = (&'static str, u64, &'static str);

const WIN_VULKAN: &[Archive] = &[("llama-b13865-bin-win-vulkan-x64.zip", 31_264_196, "de6308c8e95f087e4cd9189b1e26eb731738677f6e312f9fbd008eed10121305")];
const WIN_CPU: &[Archive] = &[("llama-b13865-bin-win-cpu-x64.zip", 27_842_406, "0cb0d604dac80efab250e732999db5bae76eb84c82a18565495156c93eb76949")];
const WIN_CUDA: &[Archive] = &[
    ("llama-b13865-bin-win-cuda-12.4-x64.zip", 393_864_472, "3aafce6a54b226d1d18394cd64364290f9bfc57cc403dfb3ba39723dd3e45630"),
    ("cudart-llama-bin-win-cuda-12.4-x64.zip", 391_443_627, "8c79a9b226de4b3cacfd1f83d24f962d0773be79f1e7b75c6af4ded7e32ae1d6"),
];
const MAC_METAL: &[Archive] = &[("llama-b13865-bin-macos-arm64.tar.gz", 17_997_488, "3c66f81d553a1727965b95798ad859924db0d38866ffb41ff2f146b4b2aee408")];

fn archives(backend: Backend) -> Option<&'static [Archive]> {
    let (windows, mac) = (cfg!(all(windows, target_arch = "x86_64")), cfg!(all(target_os = "macos", target_arch = "aarch64")));
    match backend {
        Backend::Vulkan if windows => Some(WIN_VULKAN),
        Backend::Cpu if windows => Some(WIN_CPU),
        Backend::Cuda if windows => Some(WIN_CUDA),
        Backend::Metal if mac => Some(MAC_METAL),
        _ => None,
    }
}

/// Bytes to download for this runtime. `None`: mu has no build for this PC.
pub fn runtime_bytes(backend: Backend) -> Option<u64> {
    archives(backend).map(|a| a.iter().map(|a| a.1).sum())
}

const SERVER: &str = if cfg!(windows) { "llama-server.exe" } else { "llama-server" };

/// Installed runtimes as `(build, backend, llama-server)`, newest first.
pub fn runtimes(dir: &Path) -> Vec<(u32, Backend, PathBuf)> {
    let mut out: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let (build, backend) = name.strip_prefix("llama-b")?.split_once('-')?;
            let backend = [Backend::Vulkan, Backend::Cuda, Backend::Cpu, Backend::Metal].into_iter().find(|b| b.name() == backend)?;
            let exe = e.path().join(SERVER);
            exe.is_file().then_some((build.parse().ok()?, backend, exe))
        })
        .collect();
    out.sort_by_key(|r| std::cmp::Reverse(r.0));
    out
}

/// Downloads, checks and unpacks the pinned llama.cpp for `backend`, next to any older one
/// (which stays, to fall back on). Returns its `llama-server`.
pub fn install_runtime(backend: Backend, dir: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(Progress)) -> Result<PathBuf, Error> {
    let dest = dir.join(format!("llama-b{LLAMA_BUILD}-{}", backend.name()));
    if dest.join(SERVER).is_file() {
        return Ok(dest.join(SERVER));
    }
    let list = archives(backend).ok_or_else(|| Error::Other(format!("mu has no {} engine for this computer.", backend.name())))?;
    fs::create_dir_all(dir)?;
    let _lock = lock(dir.join(format!(".install-{}.lock", backend.name())))?;
    let downloads = dir.join(".downloads");
    let files: Vec<_> = list
        .iter()
        .map(|(name, size, sha)| (format!("https://github.com/ggml-org/llama.cpp/releases/download/b{LLAMA_BUILD}/{name}"), *sha, *size, downloads.join(name)))
        .collect();
    fetch_all(&files, cancel, progress)?;
    // A file left from an earlier try was only measured, so look inside it again before unpacking.
    for (_, sha, _, file) in &files {
        if !checksum_matches(file, sha, cancel, progress)? {
            fs::remove_file(file)?;
            return Err(Error::WrongChecksum);
        }
    }
    let total = files.iter().map(|f| f.2).sum();
    progress(Progress { stage: Stage::Unpacking, done: 0, total });
    let staging = dir.join(format!(".new-{}", uuid::Uuid::new_v4()));
    let result = unpack(&files, &staging, &dest);
    let _ = fs::remove_dir_all(&staging);
    result?;
    let _ = fs::remove_dir_all(&downloads);
    progress(Progress { stage: Stage::Unpacking, done: total, total });
    Ok(dest.join(SERVER))
}

fn unpack(files: &[(String, &str, u64, PathBuf)], staging: &Path, dest: &Path) -> Result<(), Error> {
    fs::create_dir_all(staging)?;
    for (.., archive) in files {
        let out = hidden(TAR).arg("-xf").arg(archive).arg("-C").arg(staging).output()?;
        if !out.status.success() {
            return Err(Error::Other(format!("Unpacking failed: {}", String::from_utf8_lossy(&out.stderr).trim())));
        }
    }
    // Some archives keep everything in one folder.
    let root = if staging.join(SERVER).is_file() {
        staging.to_path_buf()
    } else {
        fs::read_dir(staging)?.flatten().map(|e| e.path()).find(|p| p.join(SERVER).is_file()).ok_or_else(|| Error::Other(format!("The download did not contain {SERVER}.")))?
    };
    // A folder without the server is not an install; move it out of the way rather than into it.
    if dest.exists() {
        fs::rename(dest, sibling(dest, ".broken-", &format!("-{}", uuid::Uuid::new_v4())))?;
    }
    fs::rename(root, dest)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch() -> PathBuf {
        let d = std::env::temp_dir().join(format!("mu-dl-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_finished_part_is_checked_without_the_network() {
        let dir = scratch();
        let dest = dir.join("a.gguf");
        let sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let req = Request { url: "https://invalid.invalid/a", sha256: sha, size: 3, dest: &dest, max_bytes_per_sec: None };
        let cancel = AtomicBool::new(false);
        // A whole but wrong file is deleted and reported.
        fs::write(part(&dest), b"abd").unwrap();
        assert_eq!(fetch(&req, &cancel, &mut |_| {}), Err(Error::WrongChecksum));
        assert!(!dest.exists() && !part(&dest).exists());
        // Only one at a time.
        let held = lock(sibling(&dest, ".", ".lock")).unwrap();
        assert_eq!(fetch(&req, &cancel, &mut |_| {}), Err(Error::Busy));
        drop(held);
        // A whole and right one gets its name.
        fs::write(part(&dest), b"abc").unwrap();
        fetch(&req, &cancel, &mut |_| {}).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"abc");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        assert!(matches!(fetch(&Request { url: "http://x", ..req }, &cancel, &mut |_| {}), Err(Error::Other(_))));
        let huge = Request { size: u64::MAX / 2, ..req };
        assert!(matches!(fetch(&huge, &cancel, &mut |_| {}), Err(Error::NoSpace { .. })));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn installed_runtimes_newest_first() {
        let dir = scratch();
        for name in ["llama-b100-vulkan", "llama-b200-vulkan", "llama-b300-cpu", "llama-b400-vulkan", ".new-x", "other"] {
            fs::create_dir_all(dir.join(name)).unwrap();
            if name != "llama-b400-vulkan" {
                fs::write(dir.join(name).join(SERVER), b"x").unwrap();
            }
        }
        let found: Vec<_> = runtimes(&dir).iter().map(|r| (r.0, r.1)).collect();
        assert_eq!(found, [(300, Backend::Cpu), (200, Backend::Vulkan), (100, Backend::Vulkan)]);
        let _ = fs::remove_dir_all(dir);
    }

    /// Needs the internet: a 31 MB download, paused and resumed, then a wrong hash, then a real
    /// install into a scratch folder.
    #[test]
    #[ignore]
    fn live_download_pause_resume_and_wrong_hash() {
        let dir = scratch();
        let (name, size, sha) = WIN_VULKAN[0];
        let url = format!("https://github.com/ggml-org/llama.cpp/releases/download/b{LLAMA_BUILD}/{name}");
        let dest = dir.join(name);
        let req = Request { url: &url, sha256: sha, size, dest: &dest, max_bytes_per_sec: Some(4 << 20) };

        let cancel = AtomicBool::new(false);
        let paused = fetch(&req, &cancel, &mut |p| {
            if p.done > 4 << 20 {
                cancel.store(true, Ordering::Relaxed);
            }
        });
        let half = partial_bytes(&dest);
        println!("paused: {paused:?} with {half} of {size} bytes");
        assert_eq!(paused, Err(Error::Cancelled));
        assert!(half > 4 << 20 && half < size && !dest.exists());

        cancel.store(false, Ordering::Relaxed);
        let mut first = None;
        fetch(&Request { max_bytes_per_sec: None, ..req }, &cancel, &mut |p| {
            first.get_or_insert(p.done);
        })
        .unwrap();
        println!("resumed: first progress at {first:?}, finished {} bytes, checksum matched", fs::metadata(&dest).unwrap().len());
        assert!(first.unwrap() >= half);

        let wrong = dir.join("wrong.zip");
        let bad = "0".repeat(64);
        let result = fetch(&Request { sha256: &bad, dest: &wrong, max_bytes_per_sec: None, ..req }, &cancel, &mut |_| {});
        println!("wrong hash: {result:?}, file kept: {}", wrong.exists() || part(&wrong).exists());
        assert_eq!(result, Err(Error::WrongChecksum));
        assert!(!wrong.exists() && !part(&wrong).exists());

        let missing = fetch(&Request { url: "https://github.com/ggml-org/llama.cpp/releases/download/b13865/nope.zip", dest: &wrong, ..req }, &cancel, &mut |_| {});
        println!("missing file: {missing:?}");
        assert!(matches!(missing, Err(Error::Other(_))));

        let runtimes_dir = dir.join("runtimes");
        fs::create_dir_all(runtimes_dir.join(".downloads")).unwrap();
        fs::copy(&dest, runtimes_dir.join(".downloads").join(name)).unwrap();
        let exe = install_runtime(Backend::Vulkan, &runtimes_dir, &cancel, &mut |_| {}).unwrap();
        let version = hidden(&exe).arg("--version").output().unwrap();
        println!("installed {}: {}", exe.display(), String::from_utf8_lossy(&version.stderr).lines().chain(String::from_utf8_lossy(&version.stdout).lines()).next().unwrap_or(""));
        assert_eq!(runtimes(&runtimes_dir).len(), 1);
        assert_eq!(fs::read_dir(&runtimes_dir).unwrap().count(), 1, "no leftovers");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn offline_starts_no_download_and_stops_a_running_one_keeping_what_is_here() {
        use crate::local_ai::{AiMode, mode::TestMode};
        let dir = scratch();
        let dest = dir.join("a.bin");
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("https://{}/a.bin", server.local_addr().unwrap());
        let req = Request { url: &url, sha256: "00", size: 8, dest: &dest, max_bytes_per_sec: None };
        fs::write(part(&dest), b"half").unwrap();
        let cancel = AtomicBool::new(false);
        let _mode = TestMode::set(AiMode::LocalOnly);
        // curl hangs on a server that never answers; Offline is switched on while it does.
        let mut switched = None;
        let stopped = fetch(&req, &cancel, &mut |_| drop(switched.get_or_insert_with(TestMode::offline)));
        assert!(matches!(&stopped, Err(Error::Other(why)) if why.starts_with("Offline is on. 127.0.0.1")), "{stopped:?}");
        assert_eq!(partial_bytes(&dest), 4);
        // Still on: nothing starts.
        let refused = fetch(&req, &cancel, &mut |_| panic!("curl ran"));
        assert!(matches!(refused, Err(Error::Other(why)) if why.starts_with("Offline is on. ")));
        let _ = fs::remove_dir_all(&dir);
    }
}
