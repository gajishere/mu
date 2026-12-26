//! What the installer needs of the themes. It holds none of them itself: it asks the mu it just
//! installed for pictures and colors, and tells it which one was chosen.

use std::path::Path;

use super::document::{Foundation, ThemeDocument};
use super::resolve::{Resolved, Rules, Spots};
use super::tokens::{Area, Color};
use super::{library, signature, store};
use crate::config::{AppearanceSettings, DetectedClis, MuConfig};
use crate::ui::palette::blend_over;

/// `looks.json` and one picture per ready-made theme.
pub fn write_looks(to: &Path) -> Result<(), String> {
    let look = MuConfig::load_or_default(&DetectedClis::scan()).appearance;
    let settings = store::ThemeSettings::load();
    let saved = store::load(&look).0;
    let ready: Vec<_> = signature::themes().into_iter().chain(signature::foundations()).collect();
    let current = if saved.is_plain() {
        ready.iter().find(|r| r.doc.is_plain() && r.doc.foundation == Foundation::of(&look)).map(|r| r.id.to_string())
    } else {
        settings.current.filter(|_| settings.enabled)
    };
    std::fs::create_dir_all(to).map_err(|e| e.to_string())?;
    let looks: Vec<_> = ready.iter().map(|r| serde_json::json!({"id": r.id, "name": r.doc.name, "colors": colors(&r.doc)})).collect();
    let failed = std::thread::scope(|s| {
        let drawing: Vec<_> = ready
            .iter()
            .map(|r| s.spawn(|| library::preview(&r.doc, 400, 250).save(to.join(format!("{}.png", r.id))).map_err(|e| e.to_string())))
            .collect();
        drawing.into_iter().find_map(|d| d.join().unwrap_or_else(|_| Err("a picture could not be drawn".into())).err())
    });
    if let Some(e) = failed {
        return Err(e);
    }
    // Last: whoever finds this file finds the pictures too.
    let list = serde_json::json!({"current": current, "looks": looks});
    std::fs::write(to.join("looks.json"), list.to_string()).map_err(|e| e.to_string())
}

/// The installer window in this theme, as `0xRRGGBB`.
fn colors(doc: &ThemeDocument) -> serde_json::Value {
    let mut look = AppearanceSettings::default();
    doc.foundation.apply_to(&mut look);
    let all = Resolved::new(doc, &look, Rules { readable: true, ..Default::default() }, &Spots::new());
    let p = &all.area(Area::Dialogs).palette;
    let base = p.ui.base;
    let hex = |c: gpui_kit::Rgba| Color::of(if c.a < 1. { blend_over(c, base) } else { c }).0 >> 8;
    serde_json::json!({
        "base": hex(base), "raised": hex(p.bg_2), "hover": hex(p.hover), "line": hex(p.line_strong),
        "ink_1": hex(p.ink_1), "ink_2": hex(p.ink_2), "ink_3": hex(p.ink_3), "accent": hex(p.signal), "accent_fg": hex(p.signal_fg),
    })
}

/// Puts a ready-made theme on for the next start.
pub fn use_look(id: &str) -> Result<(), String> {
    let ready = signature::themes().into_iter().chain(signature::foundations()).find(|r| r.id == id).ok_or("There is no such theme.")?;
    let mut config = MuConfig::load_or_default(&DetectedClis::scan());
    let mut settings = store::ThemeSettings::load();
    library::keep_unsaved(&store::load(&config.appearance).0, &library::all());
    store::back_up_settings(&mut settings);
    store::save(&ready.doc).map_err(|e| e.to_string())?;
    ready.doc.foundation.apply_to(&mut config.appearance);
    config.save().map_err(|e| e.to_string())?;
    settings.enabled = true;
    settings.used(id);
    settings.current = Some(id.into());
    settings.save().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_installer_gets_a_picture_and_readable_colors_of_every_ready_theme() {
        let dir = std::env::temp_dir().join(format!("mu-looks-{}", uuid::Uuid::new_v4()));
        write_looks(&dir).unwrap();
        let list: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join("looks.json")).unwrap()).unwrap();
        let looks = list["looks"].as_array().unwrap();
        assert_eq!(looks.len(), signature::themes().len() + signature::foundations().len());
        for l in looks {
            let id = l["id"].as_str().unwrap();
            assert!(dir.join(format!("{id}.png")).is_file(), "{id}");
            let color = |k: &str| gpui_kit::rgb(l["colors"][k].as_u64().unwrap() as u32);
            let c = |k: &str| crate::ui::palette::wcag_contrast(color(k), color("base"));
            assert!(c("ink_1") >= 7. && c("ink_2") >= 4.5, "{id}: {} {}", c("ink_1"), c("ink_2"));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
