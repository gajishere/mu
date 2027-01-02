//! Reads the header of a GGUF file, and keeps the list of model files the user brought along.
//! Files are untrusted: every length is checked against what the file can hold.

use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GgufInfo {
    pub version: u32,
    pub architecture: String,
    pub name: Option<String>,
    pub context_length: Option<u64>,
    pub block_count: Option<u64>,
    /// llama.cpp's `general.file_type`.
    pub file_type: Option<u32>,
    pub size: u64,
    pub has_chat_template: bool,
}

impl GgufInfo {
    pub fn quantization(&self) -> Option<&'static str> {
        const NAMES: [(u32, &str); 20] = [
            (0, "F32"), (1, "F16"), (2, "Q4_0"), (3, "Q4_1"), (7, "Q8_0"), (8, "Q5_0"), (9, "Q5_1"), (10, "Q2_K"), (11, "Q3_K_S"), (12, "Q3_K_M"),
            (13, "Q3_K_L"), (14, "Q4_K_S"), (15, "Q4_K_M"), (16, "Q5_K_S"), (17, "Q5_K_M"), (18, "Q6_K"), (25, "IQ4_NL"), (27, "IQ3_M"), (30, "IQ4_XS"), (32, "BF16"),
        ];
        self.file_type.and_then(|t| NAMES.iter().find(|n| n.0 == t).map(|n| n.1))
    }
}

/// No real header comes near this; it bounds the work a made-up one can cause.
const MAX_HEADER: u64 = 256 << 20;

struct Reader<R> {
    inner: R,
    left: u64,
}

impl<R: Read + Seek> Reader<R> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N]> {
        self.spend(N as u64)?;
        let mut b = [0; N];
        self.inner.read_exact(&mut b).context("the file ends too early")?;
        Ok(b)
    }
    fn spend(&mut self, n: u64) -> Result<()> {
        ensure!(n <= self.left, "the file ends too early");
        self.left -= n;
        Ok(())
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take()?))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.take()?))
    }
    fn skip(&mut self, n: u64) -> Result<()> {
        self.spend(n)?;
        self.inner.seek_relative(i64::try_from(n)?)?;
        Ok(())
    }
    fn string(&mut self, max: u64) -> Result<String> {
        let n = self.u64()?;
        ensure!(n <= max && n <= self.left, "a text in the header has an impossible length");
        self.spend(n)?;
        let mut b = vec![0; n as usize];
        self.inner.read_exact(&mut b)?;
        Ok(String::from_utf8_lossy(&b).into_owned())
    }

    /// A whole number of any width, if the value is one.
    fn number(&mut self, kind: u32) -> Result<Option<u64>> {
        Ok(match kind {
            0 => Some(self.take::<1>()?[0].into()),
            2 => Some(u16::from_le_bytes(self.take()?).into()),
            4 => Some(self.u32()?.into()),
            5 => u64::try_from(i32::from_le_bytes(self.take()?)).ok(),
            10 => Some(self.u64()?),
            11 => u64::try_from(i64::from_le_bytes(self.take()?)).ok(),
            _ => {
                self.value(kind, 0)?;
                None
            }
        })
    }

    /// Passes over one value.
    fn value(&mut self, kind: u32, depth: u8) -> Result<()> {
        match kind {
            0 | 1 | 7 => self.skip(1),
            2 | 3 => self.skip(2),
            4..=6 => self.skip(4),
            10..=12 => self.skip(8),
            8 => {
                let n = self.u64()?;
                self.skip(n)
            }
            9 => {
                ensure!(depth < 3, "lists are nested too deeply");
                let element = self.u32()?;
                let n = self.u64()?;
                let width = match element {
                    0 | 1 | 7 => 1,
                    2 | 3 => 2,
                    4..=6 => 4,
                    10..=12 => 8,
                    // A text or list takes at least its own length field.
                    8 | 9 => {
                        ensure!(n <= self.left / 8, "a list has an impossible length");
                        for _ in 0..n {
                            self.value(element, depth + 1)?;
                        }
                        return Ok(());
                    }
                    _ => bail!("unknown value type {element}"),
                };
                self.skip(n.checked_mul(width).context("a list has an impossible length")?)
            }
            _ => bail!("unknown value type {kind}"),
        }
    }
}

pub fn read(path: &Path) -> Result<GgufInfo> {
    let file = File::open(path).context("the file could not be opened")?;
    let size = file.metadata()?.len();
    ensure!(file.metadata()?.is_file(), "not a file");
    let mut info = parse(BufReader::new(file), size)?;
    info.size = size;
    Ok(info)
}

fn parse<R: Read + Seek>(inner: R, len: u64) -> Result<GgufInfo> {
    let mut r = Reader { inner, left: len.min(MAX_HEADER) };
    ensure!(&r.take::<4>()? == b"GGUF", "this is not a GGUF model file");
    let version = r.u32()?;
    ensure!((2..=3).contains(&version), "GGUF version {version} is not supported");
    let _tensors = r.u64()?;
    let keys = r.u64()?;
    ensure!(keys <= 100_000, "the header claims {keys} entries");
    let mut info = GgufInfo { version, ..Default::default() };
    // Named after the architecture, which may only be read later.
    let (mut contexts, mut blocks) = (Vec::new(), Vec::new());
    for _ in 0..keys {
        let key = r.string(65_535)?;
        let kind = r.u32()?;
        match (key.as_str(), kind) {
            ("general.architecture", 8) => info.architecture = r.string(1024)?,
            ("general.name", 8) => info.name = Some(r.string(65_535)?),
            ("general.file_type", _) => info.file_type = r.number(kind)?.and_then(|n| n.try_into().ok()),
            ("tokenizer.chat_template", 8) => info.has_chat_template = !r.string(16 << 20)?.trim().is_empty(),
            (k, _) if k.ends_with(".context_length") => contexts.extend(r.number(kind)?.map(|n| (key.clone(), n))),
            (k, _) if k.ends_with(".block_count") => blocks.extend(r.number(kind)?.map(|n| (key.clone(), n))),
            _ => r.value(kind, 0)?,
        }
    }
    ensure!(!info.architecture.is_empty(), "the file does not say what kind of model it is");
    let own = |list: Vec<(String, u64)>, what: &str| {
        let key = format!("{}.{what}", info.architecture);
        list.into_iter().find(|(k, _)| *k == key).map(|(_, n)| n)
    };
    info.context_length = own(contexts, "context_length");
    info.block_count = own(blocks, "block_count");
    Ok(info)
}

/// A model file the user added. mu uses it where it is; nothing is copied.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Imported {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
}

fn list_path(state: &Path) -> PathBuf {
    state.join("imported-models.json")
}

pub fn imported(state: &Path) -> Vec<Imported> {
    let text = std::fs::read_to_string(list_path(state)).unwrap_or_default();
    let list: Vec<Imported> = serde_json::from_str(&text).unwrap_or_default();
    // The list is a file anyone could edit, and ids become preset section names.
    list.into_iter().filter(|m| super::catalog::valid_id(&m.id)).collect()
}

fn save(state: &Path, list: &[Imported]) -> Result<()> {
    std::fs::create_dir_all(state)?;
    let tmp = list_path(state).with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(list)?)?;
    std::fs::rename(&tmp, list_path(state))?;
    Ok(())
}

/// Adds a `.gguf` file by reference. Adding it again returns the entry it already has.
pub fn import(state: &Path, path: &Path) -> Result<Imported> {
    let path = std::path::absolute(path)?;
    let info = read(&path)?;
    let mut list = imported(state);
    if let Some(known) = list.iter().find(|m| m.path == path) {
        return Ok(known.clone());
    }
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let slug: String = stem.chars().map(|c| if c.is_ascii_alphanumeric() || "._".contains(c) { c.to_ascii_lowercase() } else { '-' }).take(80).collect();
    let mut id = format!("file-{slug}");
    let mut n = 1;
    while list.iter().any(|m| m.id == id) {
        n += 1;
        id = format!("file-{slug}-{n}");
    }
    let entry = Imported { id, name: info.name.filter(|n| !n.trim().is_empty()).unwrap_or(stem), path };
    list.push(entry.clone());
    save(state, &list)?;
    Ok(entry)
}

/// Takes it off the list. The file itself stays.
pub fn forget(state: &Path, id: &str) -> Result<()> {
    let mut list = imported(state);
    list.retain(|m| m.id != id);
    save(state, &list)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    fn text(s: &str) -> Vec<u8> {
        [(s.len() as u64).to_le_bytes().to_vec(), s.as_bytes().to_vec()].concat()
    }

    fn entry(key: &str, kind: u32, value: Vec<u8>) -> Vec<u8> {
        [text(key), kind.to_le_bytes().to_vec(), value].concat()
    }

    /// A small but complete header, as llama.cpp writes it.
    pub fn sample() -> Vec<u8> {
        let tokens = [8u32.to_le_bytes().to_vec(), 2u64.to_le_bytes().to_vec(), text("a"), text("b")].concat();
        let scores = [6u32.to_le_bytes().to_vec(), 2u64.to_le_bytes().to_vec(), vec![0; 8]].concat();
        let entries = [
            entry("qwen.context_length", 4, 262_144u32.to_le_bytes().to_vec()),
            entry("general.architecture", 8, text("qwen")),
            entry("general.name", 8, text("Tiny")),
            entry("qwen.block_count", 4, 24u32.to_le_bytes().to_vec()),
            entry("general.file_type", 4, 15u32.to_le_bytes().to_vec()),
            entry("tokenizer.ggml.tokens", 9, tokens),
            entry("tokenizer.ggml.scores", 9, scores),
            entry("tokenizer.chat_template", 8, text("{{ messages }}")),
        ];
        let mut out = b"GGUF".to_vec();
        out.extend(3u32.to_le_bytes());
        out.extend(0u64.to_le_bytes());
        out.extend((entries.len() as u64).to_le_bytes());
        out.extend(entries.concat());
        out
    }

    fn check(bytes: &[u8]) -> Result<GgufInfo> {
        parse(BufReader::new(std::io::Cursor::new(bytes)), bytes.len() as u64)
    }

    #[test]
    fn reads_the_header() {
        let i = check(&sample()).unwrap();
        assert_eq!((i.architecture.as_str(), i.name.as_deref(), i.context_length, i.block_count), ("qwen", Some("Tiny"), Some(262_144), Some(24)));
        assert_eq!((i.quantization(), i.has_chat_template, i.version), (Some("Q4_K_M"), true, 3));
    }

    #[test]
    fn damaged_and_made_up_files_are_refused_without_panics() {
        let good = sample();
        for end in 0..good.len() {
            assert!(check(&good[..end]).is_err(), "truncated at {end}");
        }
        assert!(check(b"MZ\x90\x00 not a model").is_err());
        // Every single byte set to every extreme: an answer or an error, never a panic or a huge allocation.
        for at in 0..good.len() {
            for value in [0x00, 0x09, 0x7f, 0xff] {
                let mut bad = good.clone();
                bad[at] = value;
                let _ = check(&bad);
            }
        }
        for at in 0..good.len() - 8 {
            let mut bad = good.clone();
            bad[at..at + 8].copy_from_slice(&u64::MAX.to_le_bytes());
            let _ = check(&bad);
        }
        // A list of lists of lists... would otherwise recurse until the stack is gone.
        let mut deep = b"GGUF".to_vec();
        deep.extend(3u32.to_le_bytes());
        deep.extend(0u64.to_le_bytes());
        deep.extend(1u64.to_le_bytes());
        deep.extend(text("x"));
        deep.extend(9u32.to_le_bytes());
        for _ in 0..100_000 {
            deep.extend(9u32.to_le_bytes());
            deep.extend(1u64.to_le_bytes());
        }
        assert!(check(&deep).is_err());
    }

    /// The headers of the models this PC has downloaded.
    #[test]
    #[ignore]
    fn live_reads_the_downloaded_models() {
        let dir = crate::local_runtime::data_dir().join("models");
        let mut seen = 0;
        for e in std::fs::read_dir(dir).unwrap().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "gguf")) {
            let start = std::time::Instant::now();
            let i = read(&e.path()).unwrap();
            println!("{:?} in {:?}: {i:?} {:?}", e.file_name(), start.elapsed(), i.quantization());
            assert!(i.context_length.is_some() && i.block_count.is_some() && i.has_chat_template);
            seen += 1;
        }
        assert!(seen > 0);
    }

    #[test]
    fn imports_by_reference() {
        let dir = std::env::temp_dir().join(format!("mu-gguf-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("My Model.gguf");
        std::fs::write(&file, sample()).unwrap();
        let a = import(&dir, &file).unwrap();
        assert_eq!((a.id.as_str(), a.name.as_str()), ("file-my-model", "Tiny"));
        assert_eq!(import(&dir, &file).unwrap(), a);
        assert_eq!(imported(&dir), vec![a.clone()]);
        std::fs::write(dir.join("bad.gguf"), b"nope").unwrap();
        assert!(import(&dir, &dir.join("bad.gguf")).is_err());
        forget(&dir, &a.id).unwrap();
        assert!(imported(&dir).is_empty() && file.exists());
        let _ = std::fs::remove_dir_all(dir);
    }
}
