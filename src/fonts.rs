//! Bundled styles and lazy system-font fallback. Missing text is always visible.
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Glyph {
    pub font: usize,
    pub id: u16,
}

pub struct FontBook {
    fonts: Vec<fontdue::Font>,
    database: Option<fontdb::Database>,
    loaded: HashMap<fontdb::ID, usize>,
    resolved: HashMap<(char, Style), Glyph>,
    size: f32,
}

impl FontBook {
    pub fn new(size: f32) -> Self {
        let data: [&[u8]; 4] = [
            include_bytes!("../assets/JetBrainsMono-Regular.ttf"),
            include_bytes!("../assets/JetBrainsMono-Bold.ttf"),
            include_bytes!("../assets/JetBrainsMono-Italic.ttf"),
            include_bytes!("../assets/JetBrainsMono-BoldItalic.ttf"),
        ];
        let fonts = data
            .into_iter()
            .map(|bytes| {
                fontdue::Font::from_bytes(
                    bytes,
                    fontdue::FontSettings {
                        scale: size,
                        load_substitutions: false,
                        ..Default::default()
                    },
                )
                .expect("bundled font must parse")
            })
            .collect();
        Self {
            fonts,
            database: None,
            loaded: HashMap::new(),
            resolved: HashMap::new(),
            size,
        }
    }

    pub fn primary(&self) -> &fontdue::Font {
        &self.fonts[0]
    }

    pub fn replacement(&self) -> Glyph {
        let id = self.fonts[0].lookup_glyph_index('\u{fffd}');
        Glyph {
            font: 0,
            id: if id == 0 {
                self.fonts[0].lookup_glyph_index('?')
            } else {
                id
            },
        }
    }

    pub fn resolve(&mut self, c: char, style: Style) -> Glyph {
        if let Some(&glyph) = self.resolved.get(&(c, style)) {
            return glyph;
        }
        let font = usize::from(style.bold) + 2 * usize::from(style.italic);
        let id = self.fonts[font].lookup_glyph_index(c);
        let glyph = if id != 0 {
            Glyph { font, id }
        } else {
            self.fallback(c, style)
                .unwrap_or_else(|| self.replacement())
        };
        // Bound the lookup cache independently of the atlas and history.
        if self.resolved.len() >= 8192 {
            self.resolved.clear();
        }
        self.resolved.insert((c, style), glyph);
        glyph
    }

    fn fallback(&mut self, c: char, style: Style) -> Option<Glyph> {
        let db = self.database.get_or_insert_with(|| {
            let mut db = fontdb::Database::new();
            db.load_system_fonts();
            db
        });
        let mut faces: Vec<_> = db
            .faces()
            .map(|face| {
                (
                    face.id,
                    (face.style
                        != if style.italic {
                            fontdb::Style::Italic
                        } else {
                            fontdb::Style::Normal
                        }) as u8,
                    face.weight.0.abs_diff(if style.bold { 700 } else { 400 }),
                    !face.monospaced,
                )
            })
            .collect();
        faces.sort_by_key(|(_, style, weight, proportional)| (*style, *weight, *proportional));
        for (id, _, _, _) in faces {
            let supports = db
                .with_face_data(id, |data, index| {
                    rustybuzz::Face::from_slice(data, index)
                        .is_some_and(|face| face.glyph_index(c).is_some())
                })
                .unwrap_or(false);
            if !supports {
                continue;
            }
            let font = if let Some(&font) = self.loaded.get(&id) {
                font
            } else {
                if self.loaded.len() >= 16 {
                    continue;
                }
                let parsed = db
                    .with_face_data(id, |data, index| {
                        fontdue::Font::from_bytes(
                            data,
                            fontdue::FontSettings {
                                scale: self.size,
                                collection_index: index,
                                load_substitutions: false,
                            },
                        )
                    })?
                    .ok();
                let Some(parsed) = parsed else {
                    continue;
                };
                let font = self.fonts.len();
                self.fonts.push(parsed);
                self.loaded.insert(id, font);
                font
            };
            let id = self.fonts[font].lookup_glyph_index(c);
            if id != 0 {
                return Some(Glyph { font, id });
            }
        }
        None
    }

    pub fn rasterize(&self, glyph: Glyph) -> (fontdue::Metrics, Vec<u8>) {
        self.fonts[glyph.font].rasterize_indexed(glyph.id, self.size)
    }

    /// The glyph exists but has no ink, like a space.
    pub fn is_blank(&self, glyph: Glyph) -> bool {
        let metrics = self.fonts[glyph.font].metrics_indexed(glyph.id, self.size);
        metrics.width == 0 || metrics.height == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_system_glyphs_have_a_visible_replacement() {
        let mut fonts = FontBook::new(14.0);
        fonts.database = Some(fontdb::Database::new());
        for c in ['中', '日', '🙂', '✅'] {
            let glyph = fonts.resolve(c, Style::default());
            assert_eq!(glyph, fonts.replacement());
            assert_ne!(glyph.id, 0);
            assert!(fonts.rasterize(glyph).1.iter().any(|&v| v != 0));
        }
    }
    #[test]
    fn spaces_are_blank_rather_than_missing() {
        let mut fonts = FontBook::new(14.0);
        for c in [' ', '\u{a0}'] {
            let glyph = fonts.resolve(c, Style::default());
            assert_ne!(glyph.id, 0, "{c:?}");
            assert!(fonts.is_blank(glyph), "{c:?}");
        }
        let replacement = fonts.replacement();
        assert!(!fonts.is_blank(replacement));
        let letter = fonts.resolve('a', Style::default());
        assert!(!fonts.is_blank(letter));
    }
    #[test]
    fn bold_and_italic_select_real_distinct_faces() {
        let mut fonts = FontBook::new(28.0);
        let regular = fonts.resolve('a', Style::default());
        for style in [
            Style {
                bold: true,
                italic: false,
            },
            Style {
                bold: false,
                italic: true,
            },
            Style {
                bold: true,
                italic: true,
            },
        ] {
            let styled = fonts.resolve('a', style);
            assert_ne!(regular.font, styled.font);
            assert_ne!(fonts.rasterize(regular).1, fonts.rasterize(styled).1);
        }
    }
}
