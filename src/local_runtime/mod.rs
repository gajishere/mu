//! mu's own local AI runtime: what this PC can do, which model suits it, downloading llama.cpp
//! and models safely, and running one `llama-server` router for them.
//!
//! Everything here blocks: call it from a background thread, never the UI thread.
//! Layout under [`data_dir`]: `runtimes/llama-b<build>-<backend>/` and `models/*.gguf`.

// The settings page, built later, uses the rest (through `local_ai::engine`).
#![allow(dead_code)]

pub mod catalog;
pub mod download;
pub mod fit;
pub mod gguf;
pub mod hardware;
pub mod server;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;

use serde::{Deserialize, Serialize};

/// The llama.cpp release mu installs (v1.3.0).
pub const LLAMA_BUILD: u32 = 13865;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    Vulkan,
    Cuda,
    Cpu,
    Metal,
}

impl Backend {
    pub fn name(self) -> &'static str {
        match self {
            Backend::Vulkan => "vulkan",
            Backend::Cuda => "cuda",
            Backend::Cpu => "cpu",
            Backend::Metal => "metal",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RuntimeSettings {
    pub enabled: bool,
    /// Minutes without a request before a model leaves memory. 0 keeps it loaded.
    pub idle_minutes: u32,
    /// How many models may be in memory at once.
    pub max_loaded: u32,
    /// Context size by model id, where the user wants another than the model's default.
    pub context: BTreeMap<String, u32>,
    pub backend: Option<Backend>,
    /// Another folder for models.
    pub models_dir: Option<PathBuf>,
}

impl Default for RuntimeSettings {
    fn default() -> Self {
        Self { enabled: false, idle_minutes: 10, max_loaded: 1, context: BTreeMap::new(), backend: None, models_dir: None }
    }
}

#[derive(Clone, Debug)]
pub struct Paths {
    pub runtimes: PathBuf,
    pub models: PathBuf,
    /// The preset file, the server log and the list of imported models.
    pub state: PathBuf,
}

/// `%LOCALAPPDATA%\mu\local-ai`: large files that must not roam with the profile.
pub fn data_dir() -> PathBuf {
    // For trying a first download: Windows takes no notice of a changed LOCALAPPDATA.
    if let Some(dir) = std::env::var_os("MU_LOCAL_AI_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(dir);
    }
    directories::BaseDirs::new()
        .map(|b| b.data_local_dir().join("mu").join("local-ai"))
        .unwrap_or_else(|| PathBuf::from(".mu").join("local-ai"))
}

impl Paths {
    pub fn standard(settings: &RuntimeSettings) -> Self {
        let data = data_dir();
        // A test build of mu (`MU_CONFIG_DIR`) shares the downloads but not the running state.
        let state = match std::env::var_os("MU_CONFIG_DIR").filter(|d| !d.is_empty()) {
            Some(dir) => PathBuf::from(dir).join("local-ai"),
            None => data.clone(),
        };
        Self { runtimes: data.join("runtimes"), models: settings.models_dir.clone().unwrap_or_else(|| data.join("models")), state }
    }
}

/// A console program run without a window.
fn hidden(program: impl AsRef<std::ffi::OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c
}

/// Ends a program, and everything it started, when this is dropped or mu is gone.
#[cfg(windows)]
struct Job(isize);
#[cfg(windows)]
impl Job {
    // ponytail: held just after the start, so a program that starts another within that instant
    // escapes. llama-server takes far longer than that before its first child.
    fn hold(child: &std::process::Child) -> Option<Job> {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        use windows::Win32::System::JobObjects::*;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `info` is the struct this information class wants and outlives the call; the
        // child's handle is open while `child` is borrowed.
        unsafe {
            let job = CreateJobObjectW(None, None).ok()?;
            let held = SetInformationJobObject(job, JobObjectExtendedLimitInformation, &info as *const _ as *const _, size_of_val(&info) as u32)
                .and_then(|()| AssignProcessToJobObject(job, HANDLE(child.as_raw_handle())));
            if held.is_err() {
                let _ = CloseHandle(job);
                return None;
            }
            Some(Job(job.0 as isize))
        }
    }
}
#[cfg(windows)]
impl Drop for Job {
    fn drop(&mut self) {
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        // SAFETY: the handle made in `hold`, closed once.
        unsafe {
            let _ = CloseHandle(HANDLE(self.0 as *mut _));
        }
    }
}
// ponytail: elsewhere a program can outlive a mu that is killed; add a watchdog if mu ships a
// runtime there that people rely on.
#[cfg(not(windows))]
struct Job;
#[cfg(not(windows))]
impl Job {
    fn hold(_: &std::process::Child) -> Option<Job> {
        None
    }
}

/// A file name with no way out of its folder.
fn plain_file_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 200 && !name.starts_with('.') && !name.ends_with(['.', ' ']) && !name.chars().any(|c| "/\\:*?\"<>|".contains(c) || c.is_control())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_fill_in_defaults() {
        let s: RuntimeSettings = serde_json::from_str(r#"{"enabled":true,"backend":"cuda"}"#).unwrap();
        assert!(s.enabled);
        assert_eq!((s.idle_minutes, s.max_loaded, s.backend), (10, 1, Some(Backend::Cuda)));
    }

    #[test]
    fn file_names_cannot_leave_their_folder() {
        assert!(plain_file_name("Qwen3.5-4B-Q4_K_M.gguf"));
        for bad in ["", "..", "a/b", "a\\b", "c:x", ".hidden", "a\n.gguf", "x "] {
            assert!(!plain_file_name(bad), "{bad:?}");
        }
    }
}
