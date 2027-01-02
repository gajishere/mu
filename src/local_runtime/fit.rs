//! Which model this PC can run, with how much context, and what to tell the user.
//!
//! Calibrated on 2027-01-01 with llama.cpp b13865 (Vulkan, RX 6700, Q4_K_M, one slot), in MiB:
//!
//! | model | context | graphics memory | free RAM lost |
//! |-------|---------|-----------------|---------------|
//! | 0.8B  | 32k     | 1121            | 835           |
//! | 0.8B  | 64k     | 1538            | 898           |
//! | 4B    | 32k     | 3939            | 3063          |
//! | 4B    | 64k     | 5000            | 3144          |
//! | 9B    | 32k     | 6219            | 5338          |
//! | 9B    | 64k     | 7437 (1181 spilled: the card was busy) | 6444 |
//! | Bolt  | 32k     | about 1900      | about 3200    |
//!
//! Nemotron 3.5 Bolt keeps 2380 MiB of its file in RAM (`ram_only_mb`) even with a card. On the
//! processor alone it takes about 4.5 GB and writes 21 tokens a second on 6 cores.
//! So graphics memory is the file, plus the conversation, plus about 400; and RAM is the
//! file plus about 550 even when the card holds the whole model.
//!
//! Measure the PC with nothing of mu's loaded, or its own model counts as somebody else's.

use super::catalog::{Catalog, Model, Role};
use super::hardware::{Hardware, Vendor};
use super::{Backend, Paths};

/// Agent work needs at least this much context, and does better with twice it.
pub const MIN_CONTEXT: u32 = 32_768;
pub const GOOD_CONTEXT: u32 = 65_536;

/// Working buffers and the driver's own share, on the card.
const OVERHEAD_VRAM: u64 = 400;
const OVERHEAD_RAM: u64 = 550;
/// Left free for Windows and the user's other programs.
const SPARE_RAM: u64 = 1536;
const SPARE_VRAM: u64 = 512;
pub const SPARE_DISK: u64 = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offload {
    /// The whole model on the graphics card.
    Gpu,
    /// Part on the card, the rest on the processor.
    Split,
    Cpu,
}

/// Best first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Speed {
    Good,
    Slow,
    TooSlowForAgents,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Fit {
    pub model_id: String,
    pub context: u32,
    /// `None`: it does not run here (see `reason`).
    pub offload: Option<Offload>,
    pub speed: Speed,
    pub vram_mb: u64,
    pub ram_mb: u64,
    /// Bytes still to download.
    pub download_bytes: u64,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Recommendation {
    pub best: Option<Fit>,
    /// Every model at 32k and 64k, experimental ones included.
    pub all: Vec<Fit>,
    /// Something more the user should know.
    pub note: Option<String>,
}

fn mib(bytes: u64) -> u64 {
    bytes.div_ceil(1 << 20)
}

/// `(graphics memory, RAM)` in MiB with the whole model on the card.
pub fn memory_on_gpu(file_mb: u64, kv_kib_per_token: u32, context: u32) -> (u64, u64) {
    let conversation = u64::from(context) * u64::from(kv_kib_per_token) / 1024;
    (file_mb + conversation + OVERHEAD_VRAM, file_mb + OVERHEAD_RAM)
}

/// Judges one model at one context size. `models` is where its files are or would go.
pub fn fit_model(hw: &Hardware, model: &Model, context: u32, backend: Option<Backend>, paths: &Paths) -> Fit {
    let file_mb: u64 = model.files.iter().filter(|f| f.role != Role::Mmproj || f.is_in(&paths.models)).map(|f| mib(f.size)).sum();
    judge(hw, model, file_mb, context, model.missing_bytes(&paths.models), backend)
}

fn judge(hw: &Hardware, model: &Model, file_mb: u64, context: u32, download_bytes: u64, backend: Option<Backend>) -> Fit {
    let (id, ram_only) = (model.id.as_str(), u64::from(model.ram_only_mb));
    let (whole, plain_beside) = memory_on_gpu(file_mb, model.kv_kib_per_token, context);
    // What stays in RAM is not on the card, and is all the card's model needs beside it.
    let on_card = whole.saturating_sub(ram_only);
    let beside = if ram_only > 0 { ram_only + OVERHEAD_RAM } else { plain_beside };
    let mut fit = Fit { model_id: id.into(), context, offload: None, speed: Speed::TooSlowForAgents, vram_mb: on_card, ram_mb: beside, download_bytes, reason: String::new() };
    if download_bytes > 0 && let Some(free) = hw.disk_free_mb {
        let need = mib(download_bytes) + SPARE_DISK;
        if free < need {
            fit.reason = format!("Not enough free disk space: it needs {:.1} GB.", need as f64 / 1024.0);
            return fit;
        }
    }
    let gpu = if backend == Some(Backend::Cpu) { None } else { hw.gpu() };
    // Apple's graphics memory is the RAM itself, so only the total of the two counts.
    if let Some(g) = gpu.filter(|g| g.vendor == Vendor::Apple) {
        if on_card + SPARE_VRAM <= g.free_mb && on_card + SPARE_RAM <= hw.ram_free_mb {
            (fit.offload, fit.speed, fit.ram_mb) = (Some(Offload::Gpu), Speed::Good, on_card);
            fit.reason = "Fits your graphics memory.".into();
            return fit;
        }
    } else if let Some(g) = gpu {
        if on_card + SPARE_VRAM <= g.free_mb && beside + SPARE_RAM <= hw.ram_free_mb {
            (fit.offload, fit.speed) = (Some(Offload::Gpu), Speed::Good);
            fit.reason = if g.free_mb - on_card >= 2048 { "Fits your graphics card with room to spare." } else { "Fits your graphics card." }.into();
            return fit;
        }
        let usable = g.free_mb.saturating_sub(SPARE_VRAM);
        let spilled = on_card.saturating_sub(usable);
        let ram = beside.max(ram_only + spilled + OVERHEAD_RAM);
        if usable >= 1024 && spilled > 0 && ram + SPARE_RAM <= hw.ram_free_mb {
            (fit.offload, fit.vram_mb, fit.ram_mb) = (Some(Offload::Split), usable, ram);
            // Every layer on the processor costs far more than it holds.
            fit.speed = if spilled * 2 <= on_card { Speed::Slow } else { Speed::TooSlowForAgents };
            fit.reason = "Only part of it fits your graphics card and the rest runs on the processor, so answers are slower.".into();
            return fit;
        }
    }
    let all_in_ram = whole + OVERHEAD_RAM - OVERHEAD_VRAM;
    if gpu.is_none() && all_in_ram + SPARE_RAM <= hw.ram_free_mb {
        (fit.offload, fit.vram_mb, fit.ram_mb) = (Some(Offload::Cpu), 0, all_in_ram);
        let quick = (file_mb <= 1024 || model.first_choice) && hw.cpu.cores >= 6 && hw.cpu.avx2;
        fit.speed = if quick { Speed::Slow } else { Speed::TooSlowForAgents };
        fit.reason = match (quick, model.first_choice) {
            (true, true) => "Runs on your processor, fast enough for small questions.",
            (true, false) => "Runs on your processor. Without a graphics card, expect slow answers.",
            (false, _) => "Runs on your processor, but too slowly for agent work.",
        }
        .into();
        return fit;
    }
    let would_fit_empty = match gpu {
        Some(g) => on_card + SPARE_VRAM <= g.vram_mb + hw.ram_mb.saturating_sub(beside + SPARE_RAM) && beside + SPARE_RAM <= hw.ram_mb,
        None => all_in_ram + SPARE_RAM <= hw.ram_mb,
    };
    fit.reason = if would_fit_empty { "Not enough memory is free right now. Close some programs and try again." } else { "This PC does not have enough memory for it." }.into();
    fit
}

/// The model to offer first: the catalog's first choice wherever it runs well enough; otherwise
/// fast beats big, then bigger, then more context. Experimental models are never recommended.
pub fn recommend(hw: &Hardware, catalog: &Catalog, backend: Option<Backend>, paths: &Paths) -> Recommendation {
    let all: Vec<Fit> = catalog
        .models
        .iter()
        .flat_map(|m| [MIN_CONTEXT, GOOD_CONTEXT].map(|c| fit_model(hw, m, c, backend, paths)))
        .collect();
    let model = |f: &Fit| catalog.models.iter().find(|m| m.id == f.model_id);
    let size = |f: &Fit| model(f).and_then(|m| m.file(Role::Model)).map_or(0, |f| f.size);
    let usual = |f: &&Fit| model(f).is_some_and(|m| !m.experimental);
    let first = |f: &Fit| model(f).is_some_and(|m| m.first_choice);
    let chosen = all
        .iter()
        .filter(|f| f.offload.is_some() && f.speed != Speed::TooSlowForAgents && first(f))
        .min_by_key(|f| (f.speed, std::cmp::Reverse(f.context)));
    let best = chosen.or_else(|| all
        .iter()
        .filter(|f| f.offload.is_some() && !first(f))
        .filter(usual)
        .min_by_key(|f| {
            // On the processor every extra gigabyte is felt, so small wins there.
            let by_size = if f.offload == Some(Offload::Cpu) { size(f) } else { u64::MAX - size(f) };
            (f.speed, by_size, std::cmp::Reverse(f.context))
        }))
        .cloned();
    let note = match &best {
        None => Some("No model can run here with enough context for agent work. You can still use your usual cloud models.".to_string()),
        Some(b) if b.speed == Speed::TooSlowForAgents => Some("This PC is too slow for agent work with local models. You can try it, but your usual cloud models will serve you better.".into()),
        Some(b) if first(b) => None,
        Some(b) => {
            // A better one that only other programs are keeping out.
            let idle = Hardware {
                ram_free_mb: hw.ram_mb * 7 / 10,
                gpus: hw.gpus.iter().map(|g| { let mut g = g.clone(); g.free_mb = g.vram_mb * 9 / 10; g }).collect(),
                ..hw.clone()
            };
            let runs = |m: &&Model| fit_model(&idle, m, MIN_CONTEXT, backend, paths).speed == Speed::Good;
            let bigger = || {
                catalog
                    .models
                    .iter()
                    .filter(|m| !m.experimental && !m.first_choice && m.file(Role::Model).is_some_and(|f| f.size > size(b)))
                    .rfind(runs)
            };
            catalog
                .models
                .iter()
                .filter(|m| m.first_choice)
                .find(runs)
                .or_else(bigger)
                .map(|m| format!("Close other programs to use {}, which is better.", m.name))
        }
    };
    Recommendation { best, all, note }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_runtime::catalog::built_in;
    use crate::local_runtime::hardware::{Cpu, Gpu};

    fn pc(vram: u64, vram_free: u64, ram: u64, ram_free: u64, disk: u64, cores: u32) -> Hardware {
        let gpus = if vram > 0 { vec![Gpu { name: "Card".into(), vendor: Vendor::Amd, vram_mb: vram, free_mb: vram_free }] } else { vec![] };
        Hardware { cpu: Cpu { cores, threads: cores * 2, avx2: true, ..Default::default() }, gpus, ram_mb: ram, ram_free_mb: ram_free, disk_free_mb: Some(disk) }
    }

    #[test]
    fn machines() {
        let none = Paths { runtimes: "x".into(), models: "does-not-exist".into(), state: "x".into() };
        use Offload::*;
        use Speed::*;
        // (what, machine, expected (model, context, offload, speed))
        const BOLT: &str = "nemotron-3.5-bolt-e2b";
        let table: [(&str, Hardware, Option<(&str, u32, Offload, Speed)>); 13] = [
            ("this PC, idle", pc(10224, 9400, 16300, 10000, 100_000, 6), Some((BOLT, 65536, Gpu, Good))),
            ("this PC, busy", pc(10224, 6300, 16300, 10000, 100_000, 6), Some((BOLT, 65536, Gpu, Good))),
            ("24 GB card", pc(24576, 23000, 65536, 50000, 500_000, 16), Some((BOLT, 65536, Gpu, Good))),
            ("4 GB card", pc(4096, 3600, 16300, 9000, 100_000, 6), Some((BOLT, 65536, Gpu, Good))),
            ("2 GB card", pc(2048, 1850, 16300, 9000, 100_000, 6), Some((BOLT, 65536, Split, Slow))),
            ("no card, 16 GB", pc(0, 0, 16300, 9000, 100_000, 8), Some((BOLT, 65536, Cpu, Slow))),
            // Where Bolt does not fit or is too slow, the order is as it was before it.
            ("no disk room for Bolt", pc(10224, 9400, 16300, 10000, 4000, 6), Some(("qwen3.5-4b", 65536, Gpu, Good))),
            ("card free, little memory", pc(10224, 9400, 16300, 3600, 100_000, 6), Some(("qwen3.5-0.8b", 65536, Gpu, Good))),
            ("no card, little memory", pc(0, 0, 8192, 4000, 100_000, 8), Some(("qwen3.5-0.8b", 65536, Cpu, Slow))),
            ("no card, old laptop", pc(0, 0, 8192, 4000, 100_000, 2), Some(("qwen3.5-0.8b", 65536, Cpu, TooSlowForAgents))),
            ("no card, 4 cores, 16 GB", pc(0, 0, 16300, 9000, 100_000, 4), Some(("qwen3.5-0.8b", 65536, Cpu, TooSlowForAgents))),
            ("no memory left", pc(0, 0, 4096, 1200, 100_000, 4), None),
            ("full disk", pc(10224, 9400, 16300, 10000, 900, 6), None),
        ];
        for (what, hw, want) in table {
            let r = recommend(&hw, built_in(), None, &none);
            let got = r.best.as_ref().map(|b| (b.model_id.as_str(), b.context, b.offload.unwrap(), b.speed));
            assert_eq!(got, want, "{what}: {:#?}", r.best);
            assert!(r.all.iter().all(|f| !f.reason.is_empty()));
            if want.is_none() || want.is_some_and(|w| w.3 == TooSlowForAgents) {
                assert!(r.note.is_some(), "{what}");
            }
        }
    }

    #[test]
    fn says_why() {
        let none = Paths { runtimes: "x".into(), models: "does-not-exist".into(), state: "x".into() };
        let nine = built_in().models.iter().find(|m| m.id == "qwen3.5-9b").unwrap();
        let at = |hw: &Hardware| fit_model(hw, nine, MIN_CONTEXT, None, &none);
        assert_eq!(at(&pc(24576, 23000, 65536, 50000, 100_000, 8)).reason, "Fits your graphics card with room to spare.");
        let split = at(&pc(6144, 5600, 32768, 20000, 100_000, 8));
        assert_eq!((split.offload, split.speed), (Some(Offload::Split), Speed::Slow));
        assert!(at(&pc(10224, 9000, 16300, 2000, 100_000, 6)).reason.contains("Close some programs"));
        assert!(at(&pc(0, 0, 4096, 3000, 100_000, 4)).reason.contains("does not have enough memory"));
        assert!(at(&pc(10224, 9000, 16300, 9000, 2000, 6)).reason.contains("disk space"));
        // The card is there, but the user chose the processor.
        assert_eq!(fit_model(&pc(10224, 9400, 16300, 10000, 100_000, 6), nine, MIN_CONTEXT, Some(Backend::Cpu), &none).offload, Some(Offload::Cpu));
        // A busy PC is told what closing programs would buy, but not beside the first choice.
        let r = recommend(&pc(10224, 6300, 16300, 3600, 100_000, 6), built_in(), None, &none);
        assert_eq!(r.note.as_deref(), Some("Close other programs to use Nemotron 3.5 Bolt, which is better."));
        assert_eq!(recommend(&pc(10224, 6300, 16300, 10000, 100_000, 6), built_in(), None, &none).note, None);
        let bolt = built_in().models.iter().find(|m| m.first_choice).unwrap();
        let card = fit_model(&pc(10224, 9400, 16300, 10000, 100_000, 6), bolt, MIN_CONTEXT, None, &none);
        assert!((1800..2300).contains(&card.vram_mb) && (2900..3400).contains(&card.ram_mb), "{card:?}");
        let cpu = fit_model(&pc(0, 0, 16300, 9000, 100_000, 6), bolt, MIN_CONTEXT, None, &none);
        assert!((4400..4800).contains(&cpu.ram_mb), "{cpu:?}");
        assert_eq!((cpu.speed, cpu.reason.as_str()), (Speed::Slow, "Runs on your processor, fast enough for small questions."));
    }

    #[test]
    fn estimates_cover_the_measurements() {
        // (file MiB, KiB per token, context, measured graphics memory, measured RAM)
        for (file, kv, ctx, vram, ram) in [(508, 12, 32768, 1121, 835), (508, 12, 65536, 1538, 898), (2614, 32, 32768, 3939, 3063), (2614, 32, 65536, 5000, 3144), (5418, 32, 32768, 6219, 5338), (5418, 32, 65536, 7437, 6444)] {
            let (v, r) = memory_on_gpu(file, kv, ctx);
            assert!(v >= vram && v <= vram * 125 / 100, "{file} {ctx}: {v} for {vram}");
            // The spilled case holds part of the card's share in RAM.
            let ram_needed = if ctx == 65536 && file > 5000 { ram - 1181 } else { ram };
            assert!(r >= ram_needed && r <= ram_needed * 130 / 100, "{file} {ctx}: {r} for {ram_needed}");
        }
    }
}
