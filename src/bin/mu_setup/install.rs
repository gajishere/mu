//! Install, update and uninstall work for mu-setup. No UI in here; everything reports through a
//! `progress(fraction, label)` callback so the window and `--silent` share one code path.

use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use winreg::{RegKey, enums::*};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const DETACHED_PROCESS: u32 = 0x0000_0008;
/// Travel with every copy of mu, as the licences of its parts ask.
const LICENCES: [(&str, &str); 3] = [
    ("LICENSE", include_str!("../../../LICENSE")),
    ("THIRD_PARTY_NOTICES.md", include_str!("../../../THIRD_PARTY_NOTICES.md")),
    ("THIRD_PARTY_LICENSES.txt", include_str!("../../../THIRD_PARTY_LICENSES.txt")),
];
static PAYLOAD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/payload.bin"));

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn has_payload() -> bool {
    PAYLOAD.len() > 8
}

/// `MU_SETUP_TEST=1`: separate registry key, and shortcuts land next to the install dir instead
/// of the real Start Menu / Desktop. Only for testing the installer itself.
fn test_mode() -> bool {
    std::env::var_os("MU_SETUP_TEST").is_some_and(|v| v == "1")
}

fn reg_key_name() -> &'static str {
    if test_mode() { "mu-setup-test" } else { "mu" }
}

fn uninstall_path() -> String {
    format!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{}", reg_key_name())
}

pub fn default_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("MU_SETUP_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(d);
    }
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join("Programs").join("mu")
}

/// Whatever a folder picker returns becomes `<picked>\mu` unless it is already named `mu`, so
/// uninstalling can never remove a folder the user owns (Documents, Downloads, ...).
pub fn dir_from_picked(picked: &Path) -> PathBuf {
    if picked.file_name().is_some_and(|n| n.eq_ignore_ascii_case("mu")) {
        picked.to_path_buf()
    } else {
        picked.join("mu")
    }
}

fn shortcut_dirs(dir: &Path) -> (PathBuf, PathBuf) {
    if test_mode() {
        let root = dir.with_file_name(format!(
            "{}-shortcuts",
            dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
        ));
        return (root.join("StartMenu"), root.join("Desktop"));
    }
    let appdata = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_default();
    let desktop = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default().join("Desktop");
    (appdata.join(r"Microsoft\Windows\Start Menu\Programs"), desktop)
}

/// Where mu keeps sessions and settings (mirrors `MuConfig::config_dir`), plus its data dir.
pub fn data_dirs() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(p) = directories::ProjectDirs::from("dev", "mu", "mu") {
        for d in [p.config_dir().to_path_buf(), p.data_dir().to_path_buf()] {
            if !v.contains(&d) {
                v.push(d);
            }
        }
    }
    v
}

pub struct Existing {
    pub version: String,
    pub dir: PathBuf,
}

pub fn existing() -> Option<Existing> {
    let key = RegKey::predef(HKEY_CURRENT_USER).open_subkey(uninstall_path()).ok()?;
    Some(Existing {
        version: key.get_value::<String, _>("DisplayVersion").unwrap_or_default(),
        dir: PathBuf::from(key.get_value::<String, _>("InstallLocation").ok()?),
    })
}

// ---- running mu.exe ----

fn powershell(script: &str, exe: &Path) -> Option<String> {
    let out = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script])
        .env("MU_SETUP_EXE", exe)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

const FIND_MU: &str = "Get-Process mu -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $env:MU_SETUP_EXE }";

/// True when a `mu.exe` living in `dir` is running.
pub fn mu_running(dir: &Path) -> bool {
    powershell(&format!("if ({FIND_MU}) {{ 'yes' }}"), &dir.join("mu.exe")).is_some_and(|s| s == "yes")
}

/// Lets a mu that knows how finish its step and quit; it goes on by itself when it is opened again.
/// Whatever is left after that is ended, and only processes whose path is `<dir>\mu.exe`.
pub fn close_mu(dir: &Path) {
    let finishes = |v: &str| {
        let mut n = v.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
        (n.next().unwrap_or(0), n.next().unwrap_or(0)) >= (0, 5)
    };
    if existing().is_some_and(|e| e.dir == dir && finishes(&e.version)) {
        let asked = Command::new(dir.join("mu.exe")).arg("--finish-and-quit").current_dir(dir).creation_flags(DETACHED_PROCESS).spawn();
        let start = std::time::Instant::now();
        while asked.is_ok() && start.elapsed().as_secs() < 90 && mu_running(dir) {
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    }
    powershell(&format!("{FIND_MU} | Stop-Process -Force; Start-Sleep -Milliseconds 400"), &dir.join("mu.exe"));
}

/// Opens mu, with its Theme Studio when the user wants to change everything.
pub fn launch_mu(dir: &Path, customize: bool) {
    let mut mu = Command::new(dir.join("mu.exe"));
    if customize {
        mu.arg("--customize");
    }
    // Programs installed a moment ago are not on this process's own PATH.
    let _ = mu.env("PATH", path_now()).current_dir(dir).creation_flags(DETACHED_PROCESS).spawn();
}

// ---- themes: asked from the mu that was just installed (`ui/theme/for_setup.rs`) ----

#[derive(Clone, Copy, serde::Deserialize)]
pub struct Colors {
    pub base: u32,
    pub raised: u32,
    pub hover: u32,
    pub line: u32,
    pub ink_1: u32,
    pub ink_2: u32,
    pub ink_3: u32,
    pub accent: u32,
    pub accent_fg: u32,
}

#[derive(Clone, serde::Deserialize)]
pub struct Look {
    pub id: String,
    pub name: String,
    pub colors: Colors,
    #[serde(skip)]
    pub picture: PathBuf,
}

#[derive(Clone, Default, serde::Deserialize)]
pub struct Looks {
    pub current: Option<String>,
    pub looks: Vec<Look>,
}

/// The ready-made themes; none when mu could not draw them, and then nothing is offered.
pub fn looks(dir: &Path) -> Looks {
    let to = std::env::temp_dir().join(format!("mu-setup-looks-{}", std::process::id()));
    let drawn = Command::new(dir.join("mu.exe")).arg("--setup-looks").arg(&to).status().is_ok_and(|s| s.success());
    let read = || serde_json::from_str::<Looks>(&std::fs::read_to_string(to.join("looks.json")).ok()?).ok();
    let mut all = if drawn { read().unwrap_or_default() } else { Looks::default() };
    for l in &mut all.looks {
        l.picture = to.join(format!("{}.png", l.id));
    }
    all
}

pub fn use_look(dir: &Path, id: &str) -> bool {
    Command::new(dir.join("mu.exe")).args(["--use-look", id]).status().is_ok_and(|s| s.success())
}

pub fn forget_looks() {
    let _ = std::fs::remove_dir_all(std::env::temp_dir().join(format!("mu-setup-looks-{}", std::process::id())));
}

// ---- free programs mu works with ----

/// One mu can use and this PC lacks.
#[derive(Clone, Debug, PartialEq)]
pub struct Need {
    pub name: &'static str,
    pub why: &'static str,
    /// Its name for winget, and where to get it without.
    id: &'static str,
    pub page: &'static str,
}

const NODE: Need = Need { name: "Node.js", why: "Needed by most of the AI tools", id: "OpenJS.NodeJS.LTS", page: "https://nodejs.org/en/download" };
const GIT: Need = Need { name: "Git", why: "Lets you review and undo what agents change", id: "Git.Git", page: "https://git-scm.com/downloads/win" };
const BROWSER: Need = Need { name: "Google Chrome", why: "For web pages, screenshots and PDFs", id: "Google.Chrome", page: "https://www.google.com/chrome/" };

/// The PATH as Windows has it now, with this process's own entries after it.
fn path_now() -> std::ffi::OsString {
    let read = |root, key: &str| RegKey::predef(root).open_subkey(key).and_then(|k| k.get_value::<String, _>("Path")).unwrap_or_default();
    let set = format!("{};{}", read(HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment"), read(HKEY_CURRENT_USER, "Environment"));
    let mut dirs: Vec<PathBuf> = Vec::new();
    for d in std::env::split_paths(&expand(&set)).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())) {
        if !d.as_os_str().is_empty() && !dirs.contains(&d) {
            dirs.push(d);
        }
    }
    std::env::join_paths(dirs).unwrap_or_else(|_| std::env::var_os("PATH").unwrap_or_default())
}

/// `%NAME%` replaced by its value; an unknown one stays as it is.
fn expand(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('%') {
        out += before;
        match after.split_once('%').and_then(|(name, more)| Some((std::env::var(name).ok()?, more))) {
            Some((value, more)) => {
                out += &value;
                rest = more;
            }
            None => {
                out.push('%');
                rest = after;
            }
        }
    }
    out + rest
}

fn find(program: &str) -> Option<PathBuf> {
    std::env::split_paths(&path_now()).map(|d| d.join(program)).find(|p| p.is_file())
}

fn node_is_new_enough(version: &str) -> bool {
    version.trim().trim_start_matches('v').split('.').next().and_then(|m| m.parse::<u32>().ok()).is_some_and(|m| m >= 22)
}

fn has(need: &Need) -> bool {
    let bases = || ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"].iter().filter_map(std::env::var_os).map(PathBuf::from);
    match need.name {
        "Node.js" => find("node.exe")
            .and_then(|p| Command::new(p).arg("--version").creation_flags(CREATE_NO_WINDOW).output().ok())
            .is_some_and(|o| node_is_new_enough(&String::from_utf8_lossy(&o.stdout))),
        "Git" => find("git.exe").is_some() || bases().any(|b| b.join(r"Git\cmd\git.exe").is_file() || b.join(r"Programs\Git\cmd\git.exe").is_file()),
        _ => bases().any(|b| [r"Microsoft\Edge\Application\msedge.exe", r"Google\Chrome\Application\chrome.exe", r"Chromium\Application\chrome.exe"].iter().any(|p| b.join(p).is_file())),
    }
}

/// `MU_SETUP_NEEDS=Git,Node.js` in a test pretends these are missing, and gets nothing.
fn pretended() -> Option<String> {
    test_mode().then(|| std::env::var("MU_SETUP_NEEDS").ok()).flatten()
}

pub fn missing() -> Vec<Need> {
    let pretend = pretended();
    [NODE, GIT, BROWSER].into_iter().filter(|n| pretend.as_ref().map_or_else(|| !has(n), |p| p.split(',').any(|x| x == n.name))).collect()
}

pub fn can_download() -> bool {
    find("winget.exe").is_some()
}

/// Downloads and installs one, from its own maker through Windows' package manager. Windows may ask for permission.
pub fn get(need: &Need) -> Result<(), String> {
    if pretended().is_some() {
        std::thread::sleep(std::time::Duration::from_secs(3));
        return if std::env::var_os("MU_SETUP_FAIL").is_some() { Err("It didn't install (test).".into()) } else { Ok(()) };
    }
    let winget = find("winget.exe").ok_or("Windows' package manager is missing.")?;
    let out = Command::new(winget)
        .args(["install", "-e", "--id", need.id, "--source", "winget", "--silent", "--disable-interactivity", "--accept-package-agreements", "--accept-source-agreements"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| e.to_string())?;
    // It also "fails" when Windows wants a restart: what counts is whether the program is there.
    if has(need) { Ok(()) } else { Err(format!("It didn't install (code {:X}).", out.status.code().unwrap_or(-1))) }
}

// ---- install ----

type Progress<'a> = &'a dyn Fn(f32, &str);

fn make_shortcut(lnk: &Path, target: &Path, dir: &Path) -> Result<(), String> {
    if let Some(parent) = lnk.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("Couldn't create {}: {e}", parent.display()))?;
    }
    let script = "$s=(New-Object -ComObject WScript.Shell).CreateShortcut($env:MU_LNK);\
        $s.TargetPath=$env:MU_TARGET;$s.WorkingDirectory=$env:MU_WD;$s.IconLocation=$env:MU_TARGET+',0';$s.Save()";
    let out = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script])
        .env("MU_LNK", lnk)
        .env("MU_TARGET", target)
        .env("MU_WD", dir)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Couldn't create a shortcut: {e}"))?;
    if out.status.success() && lnk.exists() {
        Ok(())
    } else {
        Err(format!("Couldn't create the shortcut {}.", lnk.display()))
    }
}

pub fn install(dir: &Path, desktop: bool, progress: Progress) -> Result<(), String> {
    if !has_payload() {
        return Err("This build of the installer has no mu inside it.".into());
    }
    let size = u64::from_le_bytes(PAYLOAD[..8].try_into().unwrap()) as usize;

    progress(0.0, "Copying files");
    let mut exe = Vec::with_capacity(size);
    let mut dec = flate2::read::DeflateDecoder::new(&PAYLOAD[8..]);
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = dec.read(&mut buf).map_err(|e| format!("The embedded mu is damaged: {e}"))?;
        if n == 0 {
            break;
        }
        exe.extend_from_slice(&buf[..n]);
        progress(0.35 * exe.len() as f32 / size.max(1) as f32, "Copying files");
    }
    if exe.len() != size {
        return Err("The embedded mu is damaged (size mismatch).".into());
    }

    progress(0.35, "Writing files");
    std::fs::create_dir_all(dir).map_err(|e| format!("Couldn't create {}: {e}", dir.display()))?;
    let target = dir.join("mu.exe");
    let tmp = dir.join("mu.exe.new");
    let write = || -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        for (i, chunk) in exe.chunks(1 << 20).enumerate() {
            f.write_all(chunk)?;
            progress(0.35 + 0.4 * ((i + 1) << 20).min(exe.len()) as f32 / exe.len() as f32, "Writing files");
        }
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, &target)
    };
    write().map_err(|e| format!("Couldn't write {}: {e}", target.display()))?;
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let un = dir.join("uninstall.exe");
    if me != un {
        std::fs::copy(&me, &un).map_err(|e| format!("Couldn't write {}: {e}", un.display()))?;
    }
    for (name, text) in LICENCES {
        std::fs::write(dir.join(name), text).map_err(|e| format!("Couldn't write {name}: {e}"))?;
    }
    progress(0.8, "Creating shortcuts");

    let (start, desk) = shortcut_dirs(dir);
    make_shortcut(&start.join("mu.lnk"), &target, dir)?;
    if desktop {
        progress(0.88, "Creating shortcuts");
        make_shortcut(&desk.join("mu.lnk"), &target, dir)?;
    } else {
        let _ = std::fs::remove_file(desk.join("mu.lnk"));
    }

    progress(0.94, "Registering with Windows");
    let kb = (exe.len() as u64 + std::fs::metadata(&un).map(|m| m.len()).unwrap_or(0)) / 1024;
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey(uninstall_path())
        .map_err(|e| format!("Couldn't register mu with Windows: {e}"))?;
    let un_s = un.display().to_string();
    let set = |name: &str, v: String| key.set_value(name, &v);
    (|| -> std::io::Result<()> {
        set("DisplayName", "mu".into())?;
        set("DisplayVersion", VERSION.into())?;
        set("Publisher", "gajishere".into())?;
        set("DisplayIcon", target.display().to_string())?;
        set("InstallLocation", dir.display().to_string())?;
        set("UninstallString", format!("\"{un_s}\" --uninstall"))?;
        set("QuietUninstallString", format!("\"{un_s}\" --uninstall --silent"))?;
        key.set_value("EstimatedSize", &(kb as u32))?;
        key.set_value("NoModify", &1u32)?;
        key.set_value("NoRepair", &1u32)
    })()
    .map_err(|e| format!("Couldn't register mu with Windows: {e}"))?;
    progress(1.0, "Done");
    Ok(())
}

// ---- uninstall ----

/// The bots run from their own copy and start with Windows; notifications and links are registered
/// under mu's name. All of it goes with the program.
fn remove_desktop_parts() {
    let bots = data_dirs().first().map(|d| d.join("bots"));
    // "mu-bots" was its name before 0.4.0.
    for bots in ["neko-bots.exe", "mu-bots.exe"].iter().filter_map(|n| bots.as_ref().map(|d| d.join(n))).filter(|p| p.exists()) {
        powershell(
            "Get-Process neko-bots, mu-bots -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $env:MU_SETUP_EXE } | Stop-Process -Force; Start-Sleep -Milliseconds 400",
            &bots,
        );
        let _ = std::fs::remove_file(&bots);
    }
    let user = RegKey::predef(HKEY_CURRENT_USER);
    if let Ok(run) = user.open_subkey_with_flags(r"Software\Microsoft\Windows\CurrentVersion\Run", KEY_ALL_ACCESS) {
        let _ = run.delete_value("neko bots");
        let _ = run.delete_value("mu bots");
    }
    let _ = user.delete_subkey_all(r"Software\Classes\AppUserModelId\gajishere.mu");
    let _ = user.delete_subkey_all(r"Software\Classes\AppUserModelId\gajishere.mu.app");
    let _ = user.delete_subkey_all(r"Software\Classes\mu-app");
}

pub fn uninstall(dir: &Path, delete_data: bool, progress: Progress) -> Result<(), String> {
    progress(0.1, "Removing shortcuts");
    let (start, desk) = shortcut_dirs(dir);
    let _ = std::fs::remove_file(start.join("mu.lnk"));
    let _ = std::fs::remove_file(desk.join("mu.lnk"));
    if test_mode() {
        let _ = std::fs::remove_dir(&start);
        let _ = std::fs::remove_dir(&desk);
        if let Some(root) = start.parent() {
            let _ = std::fs::remove_dir(root);
        }
    }

    progress(0.35, "Removing from Windows");
    let _ = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(r"Software\Microsoft\Windows\CurrentVersion\Uninstall", KEY_ALL_ACCESS)
        .and_then(|k| k.delete_subkey_all(reg_key_name()));

    if !test_mode() {
        remove_desktop_parts();
    }

    progress(0.55, "Removing files");
    let mu = dir.join("mu.exe");
    if mu.exists() {
        std::fs::remove_file(&mu).map_err(|e| format!("Couldn't remove {}: {e}", mu.display()))?;
    }
    for (name, _) in LICENCES {
        let _ = std::fs::remove_file(dir.join(name));
    }

    if delete_data {
        progress(0.75, "Deleting sessions and settings");
        for d in data_dirs() {
            if d.exists() {
                std::fs::remove_dir_all(&d).map_err(|e| format!("Couldn't delete {}: {e}", d.display()))?;
            }
            // Drop the now-empty `mu\mu` parents; remove_dir refuses a non-empty one.
            for up in d.ancestors().skip(1).take(2) {
                let _ = std::fs::remove_dir(up);
            }
        }
    }

    progress(1.0, "Done");
    Ok(())
}

/// Removes the install folder once this process (`<dir>\\uninstall.exe`) has exited, however it
/// exits. Recursive only for a folder named `mu`; anything else is removed only if empty.
pub fn schedule_cleanup(dir: &Path) {
    let d = dir.display().to_string().replace('\'', "''");
    let pid = std::process::id();
    let remove = if dir.file_name().is_some_and(|n| n.eq_ignore_ascii_case("mu")) {
        format!("Remove-Item -LiteralPath '{d}' -Recurse -Force")
    } else {
        format!(
            "Remove-Item -LiteralPath '{d}\\uninstall.exe' -Force; \
             if (-not (Get-ChildItem -LiteralPath '{d}' -Force)) {{ Remove-Item -LiteralPath '{d}' -Force }}"
        )
    };
    let script = format!(
        "$ErrorActionPreference='SilentlyContinue'; Wait-Process -Id {pid}; Start-Sleep -Milliseconds 400; {remove}"
    );
    let _ = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &script])
        // Not DETACHED_PROCESS: PowerShell exits at once without a console.
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_entries_are_expanded_and_unknown_ones_kept() {
        let root = std::env::var("SystemRoot").unwrap();
        assert_eq!(expand(r"%SystemRoot%\x;C:\a;%no such%;100%"), format!(r"{root}\x;C:\a;%no such%;100%"));
        assert!(find("cmd.exe").is_some());
    }

    #[test]
    fn an_old_node_counts_as_missing() {
        assert!(node_is_new_enough("v22.0.0\n") && node_is_new_enough("v26.15.1"));
        assert!(!node_is_new_enough("v20.11.1") && !node_is_new_enough(""));
    }
}
