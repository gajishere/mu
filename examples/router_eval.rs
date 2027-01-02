//! Scores the router rules against tools/local-eval/data.
//!
//! cargo run --example router_eval [-- --json] [--split dev|test] [--errors dev|test]

#[path = "../src/router.rs"]
mod router;

use router::*;
use serde_json::{Value, json};
use std::path::Path;
use std::time::Instant;

fn read(path: &Path) -> (Vec<Value>, String) {
    let text = std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .replace('\r', "");
    // FNV-1a, the same as model_eval.py.
    let hash = text.bytes().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ b as u64).wrapping_mul(0x100000001b3)
    });
    let rows = text
        .lines()
        .map(|l| serde_json::from_str(l).expect("a JSON line"))
        .collect();
    (rows, format!("{hash:016x}"))
}

fn tier(v: &Value) -> Tier {
    serde_json::from_value(v.clone()).expect("a tier")
}

fn name(t: Option<Tier>) -> &'static str {
    match t {
        Some(Tier::Fast) => "fast",
        Some(Tier::LocalAgent) => "local_agent",
        Some(Tier::Advanced) => "advanced",
        None => "none",
    }
}

fn request(row: &Value) -> RouteRequest {
    let c = &row["context"];
    let flag = |k: &str| c[k].as_bool().unwrap_or(false);
    let info = |tier, cloud: bool, tools, vision, context_window| TierInfo {
        tier,
        cloud,
        provider: cloud.then(|| "claude".to_string()),
        tools,
        vision,
        context_window,
        ready: true,
    };
    RouteRequest {
        message: row["text"].as_str().expect("text").into(),
        recent: c["recent"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(String::from))
            .collect(),
        has_attachments: flag("attachments"),
        has_images: flag("images"),
        project_open: flag("project"),
        mode: if c["mode"] == "chat" {
            Mode::Chat
        } else {
            Mode::Code
        },
        read_only: flag("read_only"),
        context_tokens: c["context_tokens"].as_u64().unwrap_or(0) as u32,
        tiers: vec![
            info(Tier::Fast, false, false, false, 8_000),
            info(Tier::LocalAgent, false, true, false, 32_000),
            info(Tier::Advanced, true, true, true, 200_000),
        ],
        task: c.get("task_tier").map(|t| Task {
            tier: tier(t),
            changed: false,
        }),
        last_turn_failed: flag("last_turn_failed"),
        ..Default::default()
    }
}

fn rate(hit: usize, all: usize) -> f64 {
    if all == 0 {
        0.0
    } else {
        hit as f64 / all as f64
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    sorted
        .get(((sorted.len() as f64 - 1.0) * p).round() as usize)
        .copied()
        .unwrap_or(0.0)
}

fn evaluate(split: &str, routing: &[Value], tools: &[Value], show_errors: bool) -> Value {
    const TIERS: [Tier; 3] = [Tier::Fast, Tier::LocalAgent, Tier::Advanced];
    // expected x predicted (last column: no tier).
    let mut matrix = [[0usize; 4]; 3];
    let (mut total, mut exact, mut acceptable, mut under, mut over) = (0, 0, 0, 0, 0);
    let (mut hard, mut hard_under) = (0, 0);
    let (mut needed_caps, mut found_caps, mut listed_caps) = (0, 0, 0);
    let mut buckets = [(0usize, 0usize, 0.0f64); 4];
    let mut micros = Vec::new();
    for row in routing.iter().filter(|r| r["split"] == split) {
        let req = request(row);
        let start = Instant::now();
        let d = route(&req);
        micros.push(start.elapsed().as_secs_f64() * 1e6);

        let expected = tier(&row["expected"]);
        let fine: Vec<Tier> = row["acceptable"]
            .as_array()
            .expect("acceptable")
            .iter()
            .map(tier)
            .collect();
        let got = d.recommended_tier;
        total += 1;
        matrix[expected as usize][got.map_or(3, |t| t as usize)] += 1;
        let right = got == Some(expected);
        exact += right as usize;
        acceptable += got.is_some_and(|t| fine.contains(&t)) as usize;
        let is_under = got.is_none_or(|t| fine.iter().all(|f| t < *f));
        under += is_under as usize;
        over += got.is_some_and(|t| fine.iter().all(|f| t > *f)) as usize;
        if expected == Tier::Advanced {
            hard += 1;
            hard_under += is_under as usize;
        }
        listed_caps += d.capabilities.len();
        for cap in row["capabilities"].as_array().expect("capabilities") {
            needed_caps += 1;
            let found = d.capabilities.iter().any(|c| cap == c.as_str());
            found_caps += found as usize;
            if show_errors && !found {
                println!("  {} without {cap} {:?}", row["id"], row["text"]);
            }
        }
        let bucket = match d.confidence {
            c if c < 0.5 => 0,
            c if c < 0.7 => 1,
            c if c < 0.85 => 2,
            _ => 3,
        };
        buckets[bucket].0 += 1;
        buckets[bucket].1 += right as usize;
        buckets[bucket].2 += d.confidence as f64;
        if show_errors && !right {
            println!(
                "  {} want {} got {} ({:.2}) {:?}",
                row["id"].as_str().unwrap_or(""),
                name(Some(expected)),
                name(got),
                d.confidence,
                row["text"].as_str().unwrap_or("")
            );
        }
    }

    let (mut tool_all, mut tool_found, mut extra_all, mut extra_found, mut offered) =
        (0, 0, 0, 0, 0);
    let rows: Vec<&Value> = tools.iter().filter(|r| r["split"] == split).collect();
    for row in &rows {
        let ids = suggest_capabilities(row["text"].as_str().expect("text"), default_registry());
        offered += ids.len();
        for cap in row["required"].as_array().expect("required") {
            let cap = cap.as_str().expect("id");
            let found = ids.iter().any(|i| i == cap) as usize;
            tool_all += 1;
            tool_found += found;
            if !CORE_CAPABILITIES.contains(&cap) {
                extra_all += 1;
                extra_found += found;
            }
            if show_errors && found == 0 {
                println!(
                    "  {} missing {cap} {:?}",
                    row["id"].as_str().unwrap_or(""),
                    row["text"].as_str().unwrap_or("")
                );
            }
        }
    }

    micros.sort_by(f64::total_cmp);
    let (p50, p95) = (percentile(&micros, 0.5), percentile(&micros, 0.95));

    println!(
        "\n== {split}: {total} routing examples, {} capability examples ==",
        rows.len()
    );
    println!("accuracy (exact tier)   {:.1}%", 100.0 * rate(exact, total));
    println!(
        "accuracy (acceptable)   {:.1}%",
        100.0 * rate(acceptable, total)
    );
    for t in TIERS {
        let row = matrix[t as usize];
        println!(
            "  {:<12} {:.1}% of {}",
            name(Some(t)),
            100.0 * rate(row[t as usize], row.iter().sum()),
            row.iter().sum::<usize>()
        );
    }
    println!("confusion (rows expected, columns chosen)");
    println!(
        "  {:<12}{:>8}{:>13}{:>10}{:>6}",
        "", "fast", "local_agent", "advanced", "none"
    );
    for t in TIERS {
        let r = matrix[t as usize];
        println!(
            "  {:<12}{:>8}{:>13}{:>10}{:>6}",
            name(Some(t)),
            r[0],
            r[1],
            r[2],
            r[3]
        );
    }
    println!(
        "UNDER-ROUTING           {:.1}% of all ({under}), {:.1}% of advanced work ({hard_under}/{hard})",
        100.0 * rate(under, total),
        100.0 * rate(hard_under, hard)
    );
    println!(
        "over-routing            {:.1}% ({over})",
        100.0 * rate(over, total)
    );
    println!(
        "capability recall       {:.1}% ({found_caps}/{needed_caps}) on routing examples, precision {:.1}% ({found_caps}/{listed_caps})",
        100.0 * rate(found_caps, needed_caps),
        100.0 * rate(found_caps, listed_caps)
    );
    println!(
        "suggest_capabilities    {:.1}% ({tool_found}/{tool_all}) recall, {:.1}% ({extra_found}/{extra_all}) without the always-offered core, {:.1} ids offered",
        100.0 * rate(tool_found, tool_all),
        100.0 * rate(extra_found, extra_all),
        rate(offered, rows.len())
    );
    println!("confidence calibration");
    let labels = ["<0.50", "0.50-0.70", "0.70-0.85", ">=0.85"];
    let calibration: Vec<Value> = labels
        .iter()
        .zip(buckets)
        .map(|(label, (n, right, sum))| {
            let (said, was) = (if n == 0 { 0.0 } else { sum / n as f64 }, rate(right, n));
            println!("  {label:<10} n={n:<4} said {said:.2}  right {was:.2}");
            json!({"bucket": label, "n": n, "mean_confidence": said, "accuracy": was})
        })
        .collect();
    println!("latency                 p50 {p50:.0} us, p95 {p95:.0} us");

    json!({
        "routing_examples": total,
        "capability_examples": rows.len(),
        "accuracy": rate(exact, total),
        "acceptable_accuracy": rate(acceptable, total),
        "confusion": matrix,
        "under_routing": rate(under, total),
        "under_routing_advanced": rate(hard_under, hard),
        "over_routing": rate(over, total),
        "capability_recall": rate(found_caps, needed_caps),
        "capability_precision": rate(found_caps, listed_caps),
        "suggest_recall": rate(tool_found, tool_all),
        "suggest_recall_without_core": rate(extra_found, extra_all),
        "calibration": calibration,
        "latency_us": {"p50": p50, "p95": p95},
    })
}

fn git(args: &[&str]) -> String {
    std::process::Command::new("git")
        .args(args)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |flag: &str| {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .map(String::as_str)
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tools/local-eval");
    let (routing, routing_hash) = read(&root.join("data/routing.v1.jsonl"));
    let (tools, tools_hash) = read(&root.join("data/tools.v1.jsonl"));

    let mut splits = serde_json::Map::new();
    for split in ["dev", "test"] {
        if value("--split").is_some_and(|s| s != split) {
            continue;
        }
        let errors = value("--errors") == Some(split);
        splits.insert(split.into(), evaluate(split, &routing, &tools, errors));
    }

    if args.iter().any(|a| a == "--json") {
        let mut commit = git(&["rev-parse", "--short", "HEAD"]);
        if !git(&[
            "status",
            "--porcelain",
            "--",
            "src/router.rs",
            "tools/local-eval/data",
        ])
        .is_empty()
        {
            commit.push_str("-dirty");
        }
        let now = chrono::Local::now();
        let report = json!({
            "kind": "router-rules",
            "date": now.to_rfc3339(),
            "commit": commit,
            "datasets": {"routing.v1": routing_hash, "tools.v1": tools_hash},
            "splits": splits,
        });
        let dir = root.join("reports");
        std::fs::create_dir_all(&dir).expect("reports folder");
        let path = dir.join(format!(
            "router-rules-{}-{commit}.json",
            now.format("%Y-%m-%d")
        ));
        std::fs::write(
            &path,
            serde_json::to_string_pretty(&report).expect("json") + "\n",
        )
        .expect("write report");
        println!("\nwrote {}", path.display());
    }
}
