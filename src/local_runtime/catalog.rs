//! The models mu offers, from `assets/local-models.json`. mu's own models go in the same file.

use std::collections::HashSet;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use super::plain_file_name;

pub const SCHEMA_VERSION: u32 = 1;
const BUILT_IN: &str = include_str!("../../assets/local-models.json");

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    pub version: u32,
    pub models: Vec<Model>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Model {
    pub id: String,
    pub name: String,
    pub version: String,
    pub family: String,
    pub license: String,
    pub source: Source,
    pub files: Vec<ModelFile>,
    pub quantization: String,
    pub trained_context: u32,
    pub default_context: u32,
    /// "tools", "reasoning", "vision".
    pub capabilities: Vec<String>,
    /// Memory the conversation takes per token of context, measured.
    pub kv_kib_per_token: u32,
    pub min_vram_mb: u32,
    pub min_ram_mb: u32,
    pub runtime: Runtime,
    /// The part of the file that stays in normal memory even when the card holds the model.
    #[serde(default)]
    pub ram_only_mb: u32,
    /// Offered before the others wherever it runs well enough.
    #[serde(default)]
    pub first_choice: bool,
    #[serde(default)]
    pub experimental: bool,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub evaluation: Option<Evaluation>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    /// A Hugging Face style repository: files are at `<url>/resolve/<revision>/<name>`.
    pub url: String,
    pub revision: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Model,
    /// A LoRA adapter the model does not work without.
    Adapter,
    /// Lets the model see pictures. Optional.
    Mmproj,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelFile {
    pub role: Role,
    /// The name in the repository.
    pub name: String,
    /// The name on this PC, where the repository's would clash with another model's.
    #[serde(default)]
    pub save_as: Option<String>,
    pub size: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Runtime {
    /// The oldest llama.cpp build that can run it.
    pub min_build: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Evaluation {
    pub suite: String,
    pub score: f32,
    #[serde(default)]
    pub date: Option<String>,
}

impl ModelFile {
    pub fn local_name(&self) -> &str {
        self.save_as.as_deref().unwrap_or(&self.name)
    }

    pub fn is_in(&self, models_dir: &Path) -> bool {
        std::fs::metadata(models_dir.join(self.local_name())).is_ok_and(|m| m.is_file() && m.len() == self.size)
    }
}

impl Model {
    pub fn url(&self, file: &ModelFile) -> String {
        format!("{}/resolve/{}/{}", self.source.url.trim_end_matches('/'), self.source.revision, file.name)
    }

    pub fn file(&self, role: Role) -> Option<&ModelFile> {
        self.files.iter().find(|f| f.role == role)
    }

    /// The files it cannot run without.
    pub fn required(&self) -> impl Iterator<Item = &ModelFile> {
        self.files.iter().filter(|f| f.role != Role::Mmproj)
    }

    pub fn installed(&self, models_dir: &Path) -> bool {
        self.required().all(|f| f.is_in(models_dir))
    }

    /// Bytes still to download before it can run.
    pub fn missing_bytes(&self, models_dir: &Path) -> u64 {
        self.required().filter(|f| !f.is_in(models_dir)).map(|f| f.size).sum()
    }
}

/// The catalog inside this mu. A test keeps it valid.
pub fn built_in() -> &'static Catalog {
    static CATALOG: std::sync::OnceLock<Catalog> = std::sync::OnceLock::new();
    CATALOG.get_or_init(|| parse(BUILT_IN).expect("assets/local-models.json is invalid"))
}

/// Reads a catalog, refusing anything mu could not use safely.
pub fn parse(text: &str) -> Result<Catalog> {
    let catalog: Catalog = serde_json::from_str(text).context("the model list could not be read")?;
    ensure!(catalog.version == SCHEMA_VERSION, "the model list has version {}, this mu reads {SCHEMA_VERSION}", catalog.version);
    let mut ids = HashSet::new();
    let mut names = std::collections::HashMap::new();
    for m in &catalog.models {
        validate(m).with_context(|| format!("model {:?}", m.id))?;
        ensure!(ids.insert(m.id.as_str()), "model id {:?} is used twice", m.id);
        for f in &m.files {
            if let Some(other) = names.insert(f.local_name().to_ascii_lowercase(), &f.sha256) {
                ensure!(other == &f.sha256, "two different files are both saved as {:?}", f.local_name());
            }
        }
    }
    Ok(catalog)
}

/// Ids become preset section names, so they stay boring.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 100 && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || ".-_".contains(c))
}

fn validate(m: &Model) -> Result<()> {
    ensure!(valid_id(&m.id), "bad id");
    ensure!(m.source.url.starts_with("https://") && !m.source.url.contains(char::is_whitespace), "the source must be an https address");
    ensure!(!m.source.revision.is_empty() && m.source.revision.chars().all(|c| c.is_ascii_alphanumeric() || ".-_".contains(c)), "bad revision");
    ensure!(m.files.iter().filter(|f| f.role == Role::Model).count() == 1, "needs exactly one model file");
    for f in &m.files {
        if !plain_file_name(&f.name) || !plain_file_name(f.local_name()) {
            bail!("bad file name {:?}", f.local_name());
        }
        ensure!(f.local_name().ends_with(".gguf"), "{:?} is not a .gguf file", f.local_name());
        ensure!(f.size > 0, "{:?} has no size", f.name);
        ensure!(f.sha256.len() == 64 && f.sha256.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')), "{:?} needs its SHA-256", f.name);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_list_is_valid() {
        let c = built_in();
        assert_eq!(c.models.len(), 5);
        let first: Vec<_> = c.models.iter().filter(|m| m.first_choice).map(|m| (m.id.as_str(), m.ram_only_mb)).collect();
        assert_eq!(first, [("nemotron-3.5-bolt-e2b", 2380)]);
        let ajax = c.models.iter().find(|m| m.id == "ajax-9b").unwrap();
        assert!(ajax.experimental && ajax.note.is_some() && ajax.file(Role::Adapter).is_some());
        assert!(c.models.iter().all(|m| ["Apache-2.0", "OpenMDW-1.1"].contains(&m.license.as_str())));
        assert_eq!(
            c.models[0].url(&c.models[0].files[0]),
            "https://huggingface.co/unsloth/Qwen3.5-0.8B-GGUF/resolve/6ab461498e2023f6e3c1baea90a8f0fe38ab64d0/Qwen3.5-0.8B-Q4_K_M.gguf"
        );
    }

    #[test]
    fn unsafe_lists_are_refused() {
        let good = serde_json::to_value(built_in()).unwrap();
        assert!(parse(&good.to_string()).is_ok());
        for (at, value) in [
            ("/version", serde_json::json!(2)),
            ("/models/0/id", serde_json::json!("a]\n[b")),
            ("/models/0/id", serde_json::json!("qwen3.5-4b")),
            ("/models/0/source/url", serde_json::json!("http://huggingface.co/x")),
            ("/models/0/source/revision", serde_json::json!("../main")),
            ("/models/0/files/0/name", serde_json::json!("../x.gguf")),
            ("/models/0/files/0/save_as", serde_json::json!("C:\\x.gguf")),
            ("/models/0/files/0/name", serde_json::json!("x.exe")),
            ("/models/0/files/0/sha256", serde_json::json!("")),
            ("/models/0/files/0/role", serde_json::json!("mmproj")),
            ("/models/1/files/1/save_as", serde_json::json!("Qwen3.5-0.8B-mmproj-F16.gguf")),
        ] {
            let mut bad = good.clone();
            *bad.pointer_mut(at).unwrap_or_else(|| panic!("{at}")) = value;
            assert!(parse(&bad.to_string()).is_err(), "{at}");
        }
        let mut unknown = good.clone();
        unknown["models"][0]["run"] = serde_json::json!("calc.exe");
        assert!(parse(&unknown.to_string()).is_err());
    }
}
