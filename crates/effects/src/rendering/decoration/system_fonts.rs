//! The bundled Inter and the system's fonts, read on a thread of their own.
//!
//! Reading them takes as long as opening the display, and the first title
//! comes long after both. So the two run side by side, and only text drawn
//! before the fonts are there waits for them.

use std::{
    sync::Arc,
    thread::{self, JoinHandle},
};

use cosmic_text::{FontSystem, fontdb};

const INTER_FONT_DATA: &[u8] = include_bytes!("../../../resources/fonts/Inter.ttf");

pub struct SystemFonts {
    loader: Option<JoinHandle<FontSystem>>,
    fonts: Option<FontSystem>,
}

impl SystemFonts {
    pub fn load_in_background() -> Self {
        let loader = thread::Builder::new()
            .name(String::from("crown-fonts"))
            .spawn(load)
            .inspect_err(|err| tracing::warn!(%err, "the fonts load with the first title"))
            .ok();
        Self {
            loader,
            fonts: None,
        }
    }

    pub fn get(&mut self) -> &mut FontSystem {
        let loader = &mut self.loader;
        self.fonts.get_or_insert_with(|| {
            loader
                .take()
                .and_then(|loader| loader.join().ok())
                .unwrap_or_else(load)
        })
    }
}

fn load() -> FontSystem {
    let mut fonts = FontSystem::new();
    fonts
        .db_mut()
        .load_font_source(fontdb::Source::Binary(Arc::new(INTER_FONT_DATA)));
    fonts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fonts_are_not_awaited_before_the_first_title() {
        let mut fonts = SystemFonts::load_in_background();
        assert!(fonts.fonts.is_none() && fonts.loader.is_some());

        let has_inter = fonts.get().db().faces().any(|face| {
            face.families
                .iter()
                .any(|(family, _)| family == "Inter Variable")
        });
        assert!(has_inter, "the bundled Inter is there");
        assert!(fonts.loader.is_none(), "the thread's fonts are used");
    }
}
