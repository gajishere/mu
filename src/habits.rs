//! User-written standing habits stored in `<config>/habits.md` and given to the lead model
//! in every project and research session.

use std::path::PathBuf;

use crate::config::MuConfig;

const FILE_NAME: &str = "habits.md";
const MAX_CHARS: usize = 4000;

pub fn file() -> PathBuf {
    MuConfig::config_dir().join(FILE_NAME)
}

pub fn load() -> String {
    std::fs::read_to_string(file()).unwrap_or_default()
}

pub fn save(text: &str) -> std::io::Result<()> {
    let path = file();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("md.tmp");
    if let Err(e) = std::fs::write(&tmp, text) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

pub fn note() -> String {
    note_text(&load())
}

pub fn note_text(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let body = match trimmed.char_indices().nth(MAX_CHARS) {
        Some((idx, _)) => &trimmed[..idx],
        None => trimmed,
    };
    format!(
        "[USER'S HABITS] Standing requests the user wrote in mu's settings for every session. \
        Follow them without being asked again. The user's current message and the project's own \
        rules win where they differ, and approvals are still needed as usual:\n{body}\n\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_text_gives_empty_note() {
        assert!(note_text("").is_empty());
        assert!(note_text("   \n\t\r\n  ").is_empty());
    }

    #[test]
    fn text_is_included_and_trimmed() {
        let out = note_text("  \nWhen I say send to phone, use ntfy.\n  ");
        assert!(out.starts_with("[USER'S HABITS] "));
        assert!(out.ends_with("\nWhen I say send to phone, use ntfy.\n\n"));
    }

    #[test]
    fn over_long_multibyte_text_is_capped_without_panic() {
        let long: String = "é🎉".repeat(MAX_CHARS);
        let out = note_text(&long);
        let (_, body_with_tail) = out.split_once(":\n").expect("header");
        let body = body_with_tail.strip_suffix("\n\n").expect("trailing blank line");
        assert_eq!(body.chars().count(), MAX_CHARS);
        assert!(body.starts_with("é🎉"));
    }
}
