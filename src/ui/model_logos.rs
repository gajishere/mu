//! The logo of whoever made a local model, decided from the model's name alone. Where the files
//! in `assets/logos` come from is in `THIRD_PARTY_NOTICES.md`.

use gpui_kit::{Rgba, rgb};

use crate::local_ai::LocalServerKind;

pub struct Logo {
    pub path: &'static str,
    /// Its color on a light and on a dark page. `None`: it brings its own colors.
    tint: Option<(u32, u32)>,
    svg: &'static [u8],
}

impl Logo {
    pub fn color(&self, light: bool) -> Option<Rgba> {
        self.tint.map(|(on_light, on_dark)| rgb(if light { on_light } else { on_dark }))
    }
}

const INK: Option<(u32, u32)> = Some((0x27272a, 0xd4d4d8));

macro_rules! logos {
    ($($name:ident $file:literal $tint:expr;)*) => {
        $(static $name: Logo = Logo { path: concat!("logos/", $file), tint: $tint, svg: include_bytes!(concat!("../../assets/logos/", $file)) };)*
        static ALL: &[&Logo] = &[$(&$name),*];
    };
}

logos! {
    QWEN "qwen.svg" Some((0x082dff, 0x6b83ff));
    AJAX "ajax.svg" Some((0x171c1d, 0xf4f4f5));
    META "meta.svg" Some((0x0467df, 0x3d94ff));
    GOOGLE "google.svg" Some((0x2f74e8, 0x4285f4));
    MISTRAL "mistralai.svg" Some((0xfa520f, 0xfa520f));
    DEEPSEEK "deepseek.svg" Some((0x5786fe, 0x5786fe));
    MICROSOFT "microsoft.svg" None;
    NVIDIA "nvidia.svg" Some((0x5c9100, 0x76b900));
    KIMI "kimi.svg" INK;
    MINIMAX "minimax.svg" Some((0xe73562, 0xe73562));
    ZAI "zai.svg" Some((0x2d2d2d, 0xe4e4e7));
    HUGGING_FACE "huggingface.svg" Some((0xb88a00, 0xffd21e));
    OLLAMA "ollama.svg" INK;
    LM_STUDIO "lmstudio.svg" INK;
    VLLM "vllm.svg" Some((0x1f8fe6, 0x30a2ff));
}
static OPENAI: Logo = Logo { path: "providers/openai.svg", tint: INK, svg: b"" };

pub fn load(path: &str) -> Option<&'static [u8]> {
    ALL.iter().find(|l| l.path == path).map(|l| l.svg)
}

/// Who made the model of this id (`qwen3.5:4b`, `hf.co/x/Llama-3.2-3B-GGUF`) or name. Only what
/// the name *begins* with counts, so somebody's own mix is never given another maker's logo.
pub fn of_model(id: &str) -> Option<&'static Logo> {
    let id = id.trim().to_ascii_lowercase();
    let name = id.rsplit('/').next().unwrap_or_default();
    // How mu names a file of the user's own.
    let name = name.strip_prefix("file-").unwrap_or(name);
    let words: Vec<&str> = name.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect();
    // `llama3` is a Llama, `llamafile` is not.
    let is = |word: &str, family: &str| word.strip_prefix(family).is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_alphabetic()));
    let first = *words.first()?;
    // NVIDIA's own work on other makers' models carries their name first.
    if words.iter().any(|w| is(w, "nemotron") || is(w, "minitron")) {
        return Some(&NVIDIA);
    }
    if first == "gpt" {
        return (words.get(1) == Some(&"oss")).then_some(&OPENAI);
    }
    let families: &[(&[&str], &'static Logo)] = &[
        (&["qwen", "qwq", "qvq"], &QWEN),
        (&["ajax"], &AJAX),
        (&["llama", "codellama", "meta"], &META),
        (&["gemma", "codegemma", "shieldgemma", "medgemma", "embeddinggemma", "functiongemma", "google"], &GOOGLE),
        (&["mistral", "mistralai", "mixtral", "ministral", "magistral", "devstral", "codestral", "pixtral", "voxtral", "mathstral"], &MISTRAL),
        (&["deepseek"], &DEEPSEEK),
        (&["phi", "microsoft"], &MICROSOFT),
        (&["openai"], &OPENAI),
        (&["nvidia"], &NVIDIA),
        (&["kimi"], &KIMI),
        (&["minimax"], &MINIMAX),
        (&["glm", "chatglm"], &ZAI),
        (&["smollm", "smolvlm"], &HUGGING_FACE),
    ];
    families.iter().find(|(names, _)| names.iter().any(|f| is(first, f))).map(|(_, logo)| *logo)
}

/// The program a server is.
pub fn of_server(kind: LocalServerKind) -> Option<&'static Logo> {
    match kind {
        LocalServerKind::Ollama => Some(&OLLAMA),
        LocalServerKind::LmStudio => Some(&LM_STUDIO),
        LocalServerKind::Vllm => Some(&VLLM),
        LocalServerKind::Managed | LocalServerKind::LlamaCpp | LocalServerKind::OpenAiCompatible => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_models_name_tells_its_maker_or_nothing() {
        for (id, logo) in [
            ("qwen3.5:4b", "qwen"),
            ("Qwen3.5 0.8B", "qwen"),
            ("local/mu/qwen3.5-9b", "qwen"),
            ("unsloth/Qwen3-Coder-30B-GGUF:Q4_K_M", "qwen"),
            ("Qwen_Qwen3-8B-Q4_K_M", "qwen"),
            ("qwq", "qwen"),
            ("Ajax 9B", "ajax"),
            ("ajax-9b", "ajax"),
            ("hf.co/x/Llama-3.2-3B-GGUF", "meta"),
            ("llama3.2:3b", "meta"),
            ("Meta-Llama-3.1-8B-Instruct", "meta"),
            ("codellama:7b", "meta"),
            ("gemma3n:e4b", "google"),
            ("google/gemma-3-12b", "google"),
            ("mistral-small", "mistralai"),
            ("mistralai/devstral-small-2507", "mistralai"),
            ("mixtral:8x7b", "mistralai"),
            ("deepseek-r1-distill-qwen", "deepseek"),
            ("deepseek-r1:8b", "deepseek"),
            ("openai/gpt-oss-20b", "openai"),
            ("gpt-oss:120b-cloud", "openai"),
            ("phi4-mini", "microsoft"),
            ("Phi-3.5-mini-instruct", "microsoft"),
            ("nemotron-mini", "nvidia"),
            ("Llama-3.1-Nemotron-70B-Instruct", "nvidia"),
            ("nemotron-3.5-bolt-e2b", "nvidia"),
            ("Nemotron-3.5-Bolt-E2B-Q4_K_M.gguf", "nvidia"),
            ("kimi-k2:1t-cloud", "kimi"),
            ("glm-4.7-flash", "zai"),
            ("minimax-m2", "minimax"),
            ("smollm2:135m", "huggingface"),
            ("file-llama-3-mine", "meta"),
        ] {
            let found = of_model(id).unwrap_or_else(|| panic!("{id}: no logo"));
            assert!(found.path.ends_with(&format!("/{logo}.svg")), "{id}: {}", found.path);
        }
        for id in ["", "file-my-model", "my-qwen", "tinyllama", "llamafile", "llava:7b", "phind-codellama", "philosopher", "dolphin-mixtral", "hermes-3-llama-3.1", "gpt4all", "gpt-j", "local", "metamath", "vicuna"] {
            assert!(of_model(id).is_none(), "{id}: {}", of_model(id).unwrap().path);
        }
    }

    #[test]
    fn logos_are_plain_shapes() {
        use gpui_kit::AssetSource as _;
        for logo in ALL.iter().copied().chain([&OPENAI]) {
            let svg = crate::ui::assets::MuAssets.load(logo.path).unwrap().unwrap_or_else(|| panic!("{}", logo.path));
            let svg = std::str::from_utf8(&svg).unwrap().replace("http://www.w3.org/2000/svg", "");
            for bad in ["<script", "<image", "<style", "<use", "<foreign", "href", "http", "url(", "on"] {
                assert!(!svg.contains(bad), "{}: {bad}", logo.path);
            }
        }
    }
}
