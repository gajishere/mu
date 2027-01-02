//! What this PC has. Quick (no PowerShell, no programs run) and fine with anything missing.

use std::path::{Path, PathBuf};

use super::{Backend, Paths};

const MIB: u64 = 1 << 20;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cpu {
    pub name: String,
    pub cores: u32,
    pub threads: u32,
    pub avx2: bool,
    pub avx512: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Vendor {
    Nvidia,
    Amd,
    Intel,
    Apple,
    #[default]
    Other,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Gpu {
    pub name: String,
    pub vendor: Vendor,
    /// Memory of its own, in MiB.
    pub vram_mb: u64,
    /// What a new program can still get, in MiB.
    pub free_mb: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeKind {
    Ollama,
    LmStudio,
    /// A `llama-server` on PATH.
    LlamaServer,
    /// One mu installed.
    Mu { build: u32, backend: Backend },
}

#[derive(Clone, Debug, PartialEq)]
pub struct InstalledRuntime {
    pub kind: RuntimeKind,
    pub path: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FoundIn {
    Mu,
    LmStudio,
    Ollama,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FoundModel {
    pub found_in: FoundIn,
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hardware {
    pub cpu: Cpu,
    /// Real graphics cards, largest first.
    pub gpus: Vec<Gpu>,
    pub ram_mb: u64,
    pub ram_free_mb: u64,
    /// Free space where models are saved. `None` if it could not be read.
    pub disk_free_mb: Option<u64>,
}

/// A graphics card with less memory of its own than this is no help to a model.
pub const MIN_GPU_MB: u64 = 2048;

impl Hardware {
    pub fn gpu(&self) -> Option<&Gpu> {
        self.gpus.iter().find(|g| g.vram_mb >= MIN_GPU_MB)
    }

    /// The llama.cpp build that suits this PC. Vulkan runs on NVIDIA too and is a 30 MB
    /// download; CUDA (800 MB) is there for who chooses it.
    pub fn backend(&self) -> Backend {
        if cfg!(target_os = "macos") {
            Backend::Metal
        } else if self.gpu().is_some() {
            Backend::Vulkan
        } else {
            Backend::Cpu
        }
    }
}

pub fn detect(models_dir: &Path) -> Hardware {
    let (ram_mb, ram_free_mb) = ram();
    Hardware { cpu: cpu(), gpus: gpus(ram_mb), ram_mb, ram_free_mb, disk_free_mb: disk_free(models_dir).map(|b| b / MIB) }
}

fn cpu() -> Cpu {
    let threads = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(1);
    #[cfg(target_arch = "x86_64")]
    let (avx2, avx512) = (std::arch::is_x86_feature_detected!("avx2"), std::arch::is_x86_feature_detected!("avx512f"));
    #[cfg(not(target_arch = "x86_64"))]
    let (avx2, avx512) = (false, false);
    #[cfg(windows)]
    let name = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0")
        .and_then(|k| k.get_value::<String, _>("ProcessorNameString"))
        .unwrap_or_default();
    #[cfg(target_os = "linux")]
    let name = std::fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|t| t.lines().find(|l| l.starts_with("model name")).and_then(|l| l.split_once(':')).map(|l| l.1.to_string()))
        .unwrap_or_default();
    #[cfg(target_os = "macos")]
    let name = sysctl("machdep.cpu.brand_string").unwrap_or_default();
    Cpu { name: name.trim().to_string(), cores: cores().unwrap_or(threads), threads, avx2, avx512 }
}

#[cfg(windows)]
fn cores() -> Option<u32> {
    use windows::Win32::System::SystemInformation::*;
    let mut len = 0u32;
    // SAFETY: the first call only reports the size; the second fills a buffer of that size.
    unsafe {
        let _ = GetLogicalProcessorInformation(None, &mut len);
        let n = len as usize / size_of::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION>();
        let mut list = vec![SYSTEM_LOGICAL_PROCESSOR_INFORMATION::default(); n];
        GetLogicalProcessorInformation(Some(list.as_mut_ptr()), &mut len).ok()?;
        let cores = list.iter().filter(|i| i.Relationship == RelationProcessorCore).count() as u32;
        (cores > 0).then_some(cores)
    }
}
#[cfg(not(windows))]
fn cores() -> Option<u32> {
    None
}

#[cfg(windows)]
fn ram() -> (u64, u64) {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: `m` has its size set, as the call requires.
    match unsafe { GlobalMemoryStatusEx(&mut m) } {
        Ok(()) => (m.ullTotalPhys / MIB, m.ullAvailPhys / MIB),
        Err(_) => (0, 0),
    }
}
#[cfg(target_os = "linux")]
fn ram() -> (u64, u64) {
    let text = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let field = |name: &str| text.lines().find_map(|l| l.strip_prefix(name)?.split_whitespace().next()?.parse::<u64>().ok()).unwrap_or(0) / 1024;
    (field("MemTotal:"), field("MemAvailable:"))
}
#[cfg(target_os = "macos")]
fn sysctl(name: &str) -> Option<String> {
    let out = std::process::Command::new("sysctl").args(["-n", name]).output().ok()?;
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}
#[cfg(target_os = "macos")]
fn ram() -> (u64, u64) {
    let total = sysctl("hw.memsize").and_then(|s| s.parse::<u64>().ok()).unwrap_or(0) / MIB;
    // ponytail: macOS has no one "free" number; assume two thirds, read vm_stat if that proves wrong.
    (total, total * 2 / 3)
}

/// Bytes a normal user can still write in `dir`, or in the nearest folder that exists.
pub fn disk_free(dir: &Path) -> Option<u64> {
    let dir = dir.ancestors().find(|p| p.is_dir())?;
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let wide: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
        let mut free = 0u64;
        // SAFETY: a zero-terminated path and a u64 to write into.
        unsafe { GetDiskFreeSpaceExW(windows::core::PCWSTR(wide.as_ptr()), Some(&mut free), None, None).ok()? };
        Some(free)
    }
    #[cfg(not(windows))]
    {
        let out = std::process::Command::new("df").arg("-Pk").arg(dir).output().ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        text.lines().nth(1)?.split_whitespace().nth(3)?.parse::<u64>().ok().map(|k| k * 1024)
    }
}

/// Screens that are programs, not graphics cards.
fn is_virtual(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    ["virtual", "remote", "basic render", "basic display", "indirect", "parsec", "mumu", "idd "].iter().any(|w| name.contains(w))
}

#[cfg(windows)]
fn gpus(_ram_mb: u64) -> Vec<Gpu> {
    use windows::Win32::Graphics::Dxgi::*;
    use windows::core::Interface;
    let in_use = dedicated_in_use();
    let mut found: Vec<([u32; 4], Gpu)> = vec![];
    // SAFETY: plain COM calls; each out value is a struct of the expected type.
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else { return vec![] };
        for i in 0.. {
            let Ok(adapter) = factory.EnumAdapters1(i) else { break };
            let Ok(desc) = adapter.GetDesc1() else { continue };
            let end = desc.Description.iter().position(|c| *c == 0).unwrap_or(desc.Description.len());
            let name = String::from_utf16_lossy(&desc.Description[..end]);
            let vendor = match desc.VendorId {
                0x10de => Vendor::Nvidia,
                0x1002 | 0x1022 => Vendor::Amd,
                0x8086 => Vendor::Intel,
                // Microsoft's software renderer.
                0x1414 => continue,
                _ => Vendor::Other,
            };
            let luid = ((desc.AdapterLuid.HighPart as i64) << 32) | desc.AdapterLuid.LowPart as i64;
            if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 || is_virtual(&name) {
                continue;
            }
            let vram = desc.DedicatedVideoMemory as u64;
            let mut free = vram;
            if let Ok(a3) = adapter.cast::<IDXGIAdapter3>() {
                let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
                if a3.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info).is_ok() {
                    free = info.Budget.saturating_sub(info.CurrentUsage).min(vram);
                }
            }
            // The budget is this program's share and ignores what the others hold already.
            if let Some(used) = in_use.iter().find(|u| u.0 == luid) {
                free = free.min(vram.saturating_sub(used.1));
            }
            let gpu = Gpu { name, vendor, vram_mb: vram / MIB, free_mb: free / MIB };
            // A virtual screen shows up as a second copy of the card that draws it, with nothing
            // in use. ponytail: two identical cards count once too; advice uses one card anyway.
            let card = [desc.VendorId, desc.DeviceId, desc.SubSysId, desc.Revision];
            match found.iter_mut().find(|f| f.0 == card) {
                Some(f) => f.1.free_mb = f.1.free_mb.min(gpu.free_mb),
                None => found.push((card, gpu)),
            }
        }
    }
    let mut gpus: Vec<Gpu> = found.into_iter().map(|f| f.1).collect();
    gpus.sort_by_key(|g| std::cmp::Reverse(g.vram_mb));
    gpus
}

/// Graphics memory in use by all programs, per adapter, as Task Manager counts it.
#[cfg(windows)]
fn dedicated_in_use() -> Vec<(i64, u64)> {
    use windows::Win32::System::Performance::*;
    let mut out = vec![];
    // SAFETY: the query is closed below; the item array lives in a buffer of the size Windows asked
    // for, 8-byte aligned, and its name pointers point into that same buffer.
    unsafe {
        let mut query = PDH_HQUERY::default();
        if PdhOpenQueryW(None, 0, &mut query) != 0 {
            return out;
        }
        let mut counter = PDH_HCOUNTER::default();
        if PdhAddEnglishCounterW(query, windows::core::w!(r"\GPU Adapter Memory(*)\Dedicated Usage"), 0, &mut counter) == 0 && PdhCollectQueryData(query) == 0 {
            let (mut bytes, mut count) = (0u32, 0u32);
            let _ = PdhGetFormattedCounterArrayW(counter, PDH_FMT_LARGE, &mut bytes, &mut count, None);
            let mut buf = vec![0u64; (bytes as usize).div_ceil(8)];
            let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            if !buf.is_empty() && PdhGetFormattedCounterArrayW(counter, PDH_FMT_LARGE, &mut bytes, &mut count, Some(items)) == 0 {
                for item in std::slice::from_raw_parts(items, count as usize) {
                    if let Some(luid) = item.szName.to_string().ok().and_then(|n| parse_luid(&n)) {
                        out.push((luid, item.FmtValue.Anonymous.largeValue.max(0) as u64));
                    }
                }
            }
        }
        let _ = PdhCloseQuery(query);
    }
    out
}

/// `luid_0x00000000_0x0000B8E1_phys_0`
fn parse_luid(instance: &str) -> Option<i64> {
    let mut parts = instance.strip_prefix("luid_")?.split('_').map(|p| u32::from_str_radix(p.trim_start_matches("0x"), 16).ok());
    let (high, low) = (parts.next()??, parts.next()??);
    Some(((high as i64) << 32) | low as i64)
}

#[cfg(target_os = "macos")]
fn gpus(ram_mb: u64) -> Vec<Gpu> {
    if cfg!(target_arch = "aarch64") {
        // Apple chips share memory; Metal lets a program use about this much of it.
        let usable = ram_mb * 7 / 10;
        vec![Gpu { name: "Apple GPU".into(), vendor: Vendor::Apple, vram_mb: usable, free_mb: usable }]
    } else {
        vec![]
    }
}
// ponytail: no GPU detection on Linux yet (mu ships no Linux runtime); read /sys/class/drm when it does.
#[cfg(not(any(windows, target_os = "macos")))]
fn gpus(_ram_mb: u64) -> Vec<Gpu> {
    vec![]
}

fn home() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf())
}

pub fn installed_runtimes(paths: &Paths) -> Vec<InstalledRuntime> {
    let mut out = vec![];
    let mut add = |kind, path: PathBuf| {
        if path.is_file() {
            out.push(InstalledRuntime { kind, path });
        }
    };
    let local = directories::BaseDirs::new().map(|b| b.data_local_dir().to_path_buf()).unwrap_or_default();
    match which::which("ollama") {
        Ok(p) => add(RuntimeKind::Ollama, p),
        Err(_) => add(RuntimeKind::Ollama, local.join("Programs/Ollama/ollama.exe")),
    }
    let lms = home().unwrap_or_default().join(".lmstudio/bin").join(if cfg!(windows) { "lms.exe" } else { "lms" });
    if lms.is_file() {
        add(RuntimeKind::LmStudio, lms);
    } else {
        add(RuntimeKind::LmStudio, local.join("Programs/LM Studio/LM Studio.exe"));
    }
    if let Ok(p) = which::which("llama-server") {
        add(RuntimeKind::LlamaServer, p);
    }
    for (build, backend, exe) in super::download::runtimes(&paths.runtimes) {
        add(RuntimeKind::Mu { build, backend }, exe);
    }
    out
}

/// GGUF models already on this PC, whoever downloaded them. Nothing is opened for writing.
pub fn found_models(paths: &Paths) -> Vec<FoundModel> {
    let mut out = vec![];
    gguf_files(&paths.models, FoundIn::Mu, 0, &mut out);
    if let Some(home) = home() {
        gguf_files(&home.join(".lmstudio/models"), FoundIn::LmStudio, 3, &mut out);
        gguf_files(&home.join(".cache/lm-studio/models"), FoundIn::LmStudio, 3, &mut out);
        let ollama = std::env::var_os("OLLAMA_MODELS").map(PathBuf::from).unwrap_or_else(|| home.join(".ollama/models"));
        ollama_models(&ollama, &mut out);
    }
    out
}

fn gguf_files(dir: &Path, found_in: FoundIn, depth: u8, out: &mut Vec<FoundModel>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if out.len() >= 500 {
            return;
        }
        let path = e.path();
        let Ok(kind) = e.file_type() else { continue };
        if kind.is_dir() && depth > 0 {
            gguf_files(&path, found_in, depth - 1, out);
        } else if path.extension().is_some_and(|x| x.eq_ignore_ascii_case("gguf")) {
            let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            // Vision add-ons and adapters are not models by themselves.
            if !name.to_ascii_lowercase().contains("mmproj") && !name.to_ascii_lowercase().contains("adapter") {
                let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                out.push(FoundModel { found_in, name, path, size });
            }
        }
    }
}

/// Ollama keeps weights as `blobs/sha256-…`, named by `manifests/<host>/<owner>/<model>/<tag>`.
fn ollama_models(root: &Path, out: &mut Vec<FoundModel>) {
    let mut walk = vec![(root.join("manifests"), 0u8)];
    while let Some((dir, depth)) = walk.pop() {
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = e.path();
            if path.is_dir() {
                if depth < 3 {
                    walk.push((path, depth + 1));
                }
                continue;
            }
            if e.metadata().map_or(true, |m| m.len() > MIB) {
                continue;
            }
            let Some(digest) = std::fs::read(&path).ok().and_then(|b| model_digest(&b)) else { continue };
            let blob = root.join("blobs").join(format!("sha256-{digest}"));
            let Ok(meta) = std::fs::metadata(&blob) else { continue };
            let tag = e.file_name().to_string_lossy().into_owned();
            let model = path.parent().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            out.push(FoundModel { found_in: FoundIn::Ollama, name: format!("{model}:{tag}"), path: blob, size: meta.len() });
        }
    }
}

/// The weights in an Ollama manifest. The digest becomes a file name, so only hex passes.
fn model_digest(manifest: &[u8]) -> Option<String> {
    let v: serde_json::Value = serde_json::from_slice(manifest).ok()?;
    let layer = v["layers"].as_array()?.iter().find(|l| l["mediaType"] == "application/vnd.ollama.image.model")?;
    let hex = layer["digest"].as_str()?.strip_prefix("sha256:")?;
    (hex.len() == 64 && hex.chars().all(|c| c.is_ascii_hexdigit())).then(|| hex.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_pc_is_read_quickly() {
        let dir = super::super::data_dir();
        let start = std::time::Instant::now();
        let _ = detect(&dir);
        let first = start.elapsed();
        let start = std::time::Instant::now();
        let hw = detect(&dir);
        let took = start.elapsed();
        let paths = Paths::standard(&Default::default());
        let start = std::time::Instant::now();
        let (engines, models) = (installed_runtimes(&paths), found_models(&paths));
        println!("{hw:#?}\nbackend {:?}; first read {first:?}, second {took:?}; runtimes and models {:?}", hw.backend(), start.elapsed());
        println!("{engines:#?}\n{models:#?}");
        assert!(hw.ram_mb > 1000 && hw.ram_free_mb <= hw.ram_mb && hw.cpu.threads >= 1);
        assert!(hw.gpus.iter().all(|g| !is_virtual(&g.name) && g.free_mb <= g.vram_mb));
        assert!(took.as_millis() < 300 && first.as_millis() < 1500, "{first:?} {took:?}");
    }

    #[test]
    fn virtual_screens_are_not_graphics_cards() {
        assert!(is_virtual("MuMuPlayer Virtual Display Adapter"));
        assert!(is_virtual("Microsoft Basic Render Driver"));
        assert!(!is_virtual("AMD Radeon RX 6700"));
        assert_eq!(parse_luid("luid_0x00000000_0x0000B8E1_phys_0"), Some(0xB8E1));
        assert_eq!(parse_luid("something else"), None);
    }

    #[test]
    fn ollama_manifests_name_their_weights() {
        let root = std::env::temp_dir().join(format!("mu-ollama-{}", uuid::Uuid::new_v4()));
        let hex = "a".repeat(64);
        let dir = root.join("manifests/registry.ollama.ai/library/tiny");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(root.join("blobs")).unwrap();
        std::fs::write(root.join(format!("blobs/sha256-{hex}")), b"weights").unwrap();
        std::fs::write(dir.join("latest"), format!(r#"{{"layers":[{{"mediaType":"application/vnd.ollama.image.model","digest":"sha256:{hex}"}}]}}"#)).unwrap();
        std::fs::write(dir.join("evil"), br#"{"layers":[{"mediaType":"application/vnd.ollama.image.model","digest":"sha256:../../x"}]}"#).unwrap();
        let mut out = vec![];
        ollama_models(&root, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!((out[0].name.as_str(), out[0].size), ("tiny:latest", 7));
        let _ = std::fs::remove_dir_all(root);
    }
}
