//! The user's logo as mu's icon in Windows: the window and its taskbar button, the icon beside the
//! clock, and the shortcuts that start this mu. The program file itself keeps its own.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The icon in use instead of the program's own.
static CUSTOM: Mutex<Option<PathBuf>> = Mutex::new(None);

pub fn custom() -> Option<PathBuf> {
    CUSTOM.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The files kept from now or before, by name.
fn kept(dir: &Path) -> Vec<PathBuf> {
    let Ok(files) = std::fs::read_dir(dir) else { return vec![] };
    let ours = |p: &Path| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("mu-logo-") && n.ends_with(".ico"));
    files.flatten().map(|f| f.path()).filter(|p| ours(p)).collect()
}

/// Puts an icon on, or mu's own back. Slow: call it away from the window.
pub fn put_on(ico: Option<Vec<u8>>) -> Result<(), String> {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock();
    let dir = crate::config::MuConfig::config_dir();
    // Named after its content: Windows goes on showing what it once read under a name.
    let file = ico.as_ref().map(|data| dir.join(format!("mu-logo-{}.ico", &blake3::hash(data).to_hex()[..16])));
    let old: Vec<PathBuf> = kept(&dir).into_iter().filter(|p| Some(p) != file.as_ref()).collect();
    if file.is_none() && old.is_empty() && custom().is_none() {
        return Ok(());
    }
    if let (Some(path), Some(data)) = (&file, &ico)
        && !path.is_file()
    {
        crate::storage::atomic_write(path, data).map_err(|e| format!("The icon could not be saved: {e}"))?;
    }
    *CUSTOM.lock().unwrap_or_else(|e| e.into_inner()) = file.clone();
    #[cfg(windows)]
    win::show(file.as_deref())?;
    old.iter().for_each(|p| drop(std::fs::remove_file(p)));
    Ok(())
}

#[cfg(windows)]
pub use win::load;

#[cfg(windows)]
mod win {
    use super::*;
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile, STGM_READWRITE};
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::Shell::*;
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::{BOOL, HSTRING, Interface as _, PCWSTR};

    /// The icons the windows show now, by handle, to free them when others take their place.
    static SHOWN: Mutex<Vec<isize>> = Mutex::new(Vec::new());

    pub fn load(file: &Path, small: bool) -> Option<HICON> {
        let (w, h) = if small { (SM_CXSMICON, SM_CYSMICON) } else { (SM_CXICON, SM_CYICON) };
        // SAFETY: reads an icon file; the caller owns the handle.
        unsafe { LoadImageW(None, &HSTRING::from(file), IMAGE_ICON, GetSystemMetrics(w), GetSystemMetrics(h), LR_LOADFROMFILE) }.ok().map(|h| HICON(h.0))
    }

    pub(super) fn show(file: Option<&Path>) -> Result<(), String> {
        let icons = file.map(|f| (load(f, false), load(f, true)));
        if let Some((None, _) | (_, None)) = icons {
            return Err("Windows could not read the icon.".into());
        }
        let (big, small) = icons.map_or((0, 0), |(b, s)| (b.map_or(0, |i| i.0 as isize), s.map_or(0, |i| i.0 as isize)));
        for w in own_windows() {
            // SAFETY: a window of this process; without an icon of its own it shows the program's.
            unsafe {
                SendMessageW(w, WM_SETICON, Some(WPARAM(ICON_BIG as usize)), Some(LPARAM(big)));
                SendMessageW(w, WM_SETICON, Some(WPARAM(ICON_SMALL as usize)), Some(LPARAM(small)));
            }
        }
        let before = std::mem::replace(&mut *SHOWN.lock().unwrap_or_else(|e| e.into_inner()), vec![big, small]);
        for i in before.into_iter().filter(|i| *i != 0) {
            // SAFETY: made by `load`, and no window shows it any more.
            unsafe { drop(DestroyIcon(HICON(i as *mut _))) };
        }
        crate::background::refresh_tray();
        // A test copy on another config folder leaves the installed mu's shortcuts alone.
        if std::env::var_os("MU_CONFIG_DIR").is_none()
            && let Ok(exe) = std::env::current_exe()
        {
            shortcuts(&folders(), &exe, file);
        }
        Ok(())
    }

    fn own_windows() -> Vec<HWND> {
        unsafe extern "system" fn each(w: HWND, out: LPARAM) -> BOOL {
            // SAFETY: `out` is the list below, alive for the whole enumeration.
            unsafe {
                let mut pid = 0;
                GetWindowThreadProcessId(w, Some(&mut pid));
                // Only windows with a title bar have an icon to show.
                if pid == GetCurrentProcessId() && WINDOW_STYLE(GetWindowLongPtrW(w, GWL_STYLE) as u32).contains(WS_SYSMENU) {
                    (*(out.0 as *mut Vec<HWND>)).push(w);
                }
            }
            true.into()
        }
        let mut list: Vec<HWND> = Vec::new();
        // SAFETY: the callback only runs during this call.
        unsafe { drop(EnumWindows(Some(each), LPARAM(&mut list as *mut _ as isize))) };
        list
    }

    /// Start menu, desktop and pinned to the taskbar.
    fn folders() -> Vec<PathBuf> {
        let known = |id| {
            // SAFETY: the text is copied before it is freed.
            unsafe {
                let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
                let path = p.to_string().ok().map(PathBuf::from);
                CoTaskMemFree(Some(p.0 as *const _));
                path
            }
        };
        let pinned = known(&FOLDERID_RoamingAppData).map(|d| d.join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar"));
        [known(&FOLDERID_Programs), known(&FOLDERID_Desktop), pinned].into_iter().flatten().collect()
    }

    /// Gives every shortcut to `exe` in these folders the icon, or the program's own.
    pub(super) fn shortcuts(folders: &[PathBuf], exe: &Path, icon: Option<&Path>) {
        let links = folders.iter().filter_map(|d| std::fs::read_dir(d).ok()).flatten().flatten().map(|f| f.path());
        // SAFETY: COM on this thread for as long as the loop runs.
        let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
        for lnk in links.filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk"))) {
            if let Err(e) = give(&lnk, exe, icon.unwrap_or(exe)) {
                eprintln!("icon of {}: {e}", lnk.display());
            }
        }
        if com {
            // SAFETY: pairs with the call above.
            unsafe { CoUninitialize() };
        }
    }

    fn give(lnk: &Path, exe: &Path, icon: &Path) -> windows::core::Result<()> {
        let text = |b: &[u16]| String::from_utf16_lossy(&b[..b.iter().position(|c| *c == 0).unwrap_or(b.len())]);
        let same = |a: &str, b: &Path| a.eq_ignore_ascii_case(&b.to_string_lossy());
        // SAFETY: plain COM calls on objects of this thread; the buffers outlive them.
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            let file: IPersistFile = link.cast()?;
            let name = HSTRING::from(lnk);
            file.Load(&name, STGM_READWRITE)?;
            let mut buf = [0u16; 1024];
            link.GetPath(&mut buf, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)?;
            if !same(&text(&buf), exe) {
                return Ok(());
            }
            let (mut now, mut index) = ([0u16; 1024], 0);
            link.GetIconLocation(&mut now, &mut index)?;
            let now = text(&now);
            // An empty one is the program's own already. One the user picked elsewhere is theirs.
            let ours = now.is_empty() || same(&now, exe) || now.to_lowercase().contains("mu-logo-");
            if !ours || same(&now, icon) || (now.is_empty() && icon == exe) {
                return Ok(());
            }
            link.SetIconLocation(&HSTRING::from(icon), 0)?;
            file.Save(&name, true)?;
            SHChangeNotify(SHCNE_UPDATEITEM, SHCNF_PATHW, Some(PCWSTR(name.as_ptr()).0 as *const _), None);
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn only_shortcuts_to_this_mu_change_and_go_back() {
            let dir = std::env::temp_dir().join(format!("mu-links-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            let [mu, other, ico] = ["mu.exe", "other.exe", "mu-logo-1.ico"].map(|n| dir.join(n));
            [&mu, &other, &ico].iter().for_each(|f| std::fs::write(f, b"x").unwrap());
            // SAFETY: as in `give`; this thread keeps COM until it ends.
            unsafe { drop(CoInitializeEx(None, COINIT_APARTMENTTHREADED)) };
            let make = |name: &str, to: &Path, icon: Option<&Path>| unsafe {
                let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
                link.SetPath(&HSTRING::from(to)).unwrap();
                if let Some(i) = icon {
                    link.SetIconLocation(&HSTRING::from(i), 0).unwrap();
                }
                link.cast::<IPersistFile>().unwrap().Save(&HSTRING::from(dir.join(name).as_path()), true).unwrap();
            };
            let icon_of = |name: &str| unsafe {
                let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
                link.cast::<IPersistFile>().unwrap().Load(&HSTRING::from(dir.join(name).as_path()), STGM_READWRITE).unwrap();
                let (mut b, mut i) = ([0u16; 1024], 0);
                link.GetIconLocation(&mut b, &mut i).unwrap();
                String::from_utf16_lossy(&b[..b.iter().position(|c| *c == 0).unwrap()]).rsplit('\\').next().unwrap().to_string()
            };
            make("mu.lnk", &mu, None);
            make("other.lnk", &other, None);
            make("picked.lnk", &mu, Some(&other));
            shortcuts(&[dir.clone()], &mu, Some(&ico));
            assert_eq!(["mu.lnk", "other.lnk", "picked.lnk"].map(icon_of), ["mu-logo-1.ico", "", "other.exe"]);
            shortcuts(&[dir.clone()], &mu, None);
            assert_eq!(icon_of("mu.lnk"), "mu.exe");
            std::fs::remove_dir_all(dir).unwrap();
        }
    }
}
