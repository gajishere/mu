//! The product name is "mu", small, also first in a sentence, a title or a button. This reads the
//! repository's own texts and fails where it is capitalised again.

use std::path::Path;

/// Where the texts are: what users see, what models are sent, and the comments.
const ROOTS: &[&str] = &["src", "assets", "docs", "mobile/ci", "mobile/mu_mobile/lib", "mobile/mu_remote_ffi/src", "mobile/README.md", "README.md", "CHANGELOG.md"];

/// (file, text that may stay capitalised there). Only this exact text is let through.
const ALLOWED: &[(&str, &str)] = &[
    // Wire name: older builds on the other end send and expect it (HTTP, any file).
    ("", "X-Mu-Token"),
    // Rust and GPUI identifiers, never shown.
    ("src/background.rs", "link::MU"),
    ("src/bots/", "link::MU"),
    ("src/bots/link.rs", "const MU:"),
    ("src/bots/link.rs", "send(MU,"),
    ("src/bots/run.rs", "struct Mu"),
    ("src/bots/run.rs", "mu: Mu"),
    ("src/bots/run.rs", "new: Mu"),
    ("src/bots/run.rs", "<Mu>"),
    ("src/bots/run.rs", "Mu {"),
    ("src/local_runtime/hardware.rs", "    Mu {"),
    ("src/local_runtime/hardware.rs", "    Mu,"),
    ("src/local_runtime/hardware.rs", "RuntimeKind::Mu"),
    ("src/local_runtime/hardware.rs", "FoundIn::Mu"),
    ("src/ui/app.rs", "key_context(\"Mu\")"),
    // Test input: what a user may type, and a real path in another case.
    ("src/ui/app/local_ai_view.rs", "new_id(\"Mu\""),
    ("src/ui/app/project_filter.rs", "in Mu, please"),
    ("src/backend/policy.rs", "MU.EXE"),
    ("src/backend/orchestrator.rs", "(\"Mu is slow\")"),
    ("src/backend/orchestrator.rs", "(\"Mu's Startup"),
];

fn capitalised(line: &str) -> bool {
    if line.contains("mu mobile") {
        return true; // the phone app is "mu Mobile"
    }
    let b = line.as_bytes();
    let word = |c: &u8| c.is_ascii_alphanumeric() || *c == b'_';
    (0..b.len().saturating_sub(1)).any(|i| {
        // "\nMu" in a source text starts a word too.
        let escaped = i >= 2 && b[i - 2] == b'\\' && matches!(b[i - 1], b'n' | b't' | b'r');
        matches!(&b[i..i + 2], b"Mu" | b"MU") && (i == 0 || escaped || !word(&b[i - 1])) && !b.get(i + 2).is_some_and(word)
    })
}

fn check(root: &Path, path: &Path, found: &mut Vec<String>) {
    if path.is_dir() {
        for entry in std::fs::read_dir(path).unwrap() {
            check(root, &entry.unwrap().path(), found);
        }
        return;
    }
    let name = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
    // Pictures and other binary files are not texts; this file names what it looks for.
    let (Ok(text), false) = (std::fs::read_to_string(path), name == "src/spelling.rs") else { return };
    for (n, line) in text.lines().enumerate() {
        let rest = ALLOWED.iter().filter(|(file, _)| name.starts_with(file)).fold(line.to_string(), |l, (_, ok)| l.replace(ok, ""));
        if capitalised(&rest) {
            found.push(format!("{name}:{}: {}", n + 1, line.trim().chars().take(120).collect::<String>()));
        }
    }
}

#[test]
fn the_product_name_is_written_small() {
    assert!(capitalised("Mu is open") && capitalised(r"x\nMu's") && capitalised("[MU DESIGN]"));
    assert!(!capitalised("mu MuMu MU_CONFIG_DIR MuColors"));
    assert!(capitalised("open mu mobile") && !capitalised("open mu Mobile"));
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut found = Vec::new();
    for path in ROOTS {
        check(root, &root.join(path), &mut found);
    }
    assert!(found.is_empty(), "write \"mu\" small:\n{}", found.join("\n"));
}
