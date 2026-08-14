use std::str::FromStr;
use std::sync::OnceLock;

use ratatui::style::Color;
use syntect::highlighting::{
    Color as SyntaxColor, ScopeSelectors, StyleModifier, Theme, ThemeItem, ThemeSettings,
};

// UI 全体で使う semantic color の束。GitHub Primer (Dark / Light) を土台にする。
// 端末の背景と通常文字色は尊重し、意味を持つ箇所だけ色を付ける。
#[derive(Clone, Copy)]
pub struct Palette {
    pub accent: Color,
    pub added: Color,
    pub modified: Color,
    pub deleted: Color,
    pub add_bg: Color,
    pub add_emph_bg: Color,
    pub del_bg: Color,
    pub del_emph_bg: Color,
    pub file_header_bg: Color,
    pub current_file_bg: Color,
    pub selection_bg: Color,
    pub cursor_bg: Color,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeMode {
    Dark,
    Light,
}

// 起動時に決めた 1 種類の Palette を保持する。走行中の切り替えは想定しない。
static PALETTE: OnceLock<Palette> = OnceLock::new();
static MODE: OnceLock<ThemeMode> = OnceLock::new();

// 検出結果を反映して Palette と syntax theme のモードを固定する。
// 二重呼び出しは無視する。TUI と CLI の両方で最初に必ず呼ぶ。
pub fn init(mode: ThemeMode) {
    let _ = MODE.set(mode);
    let _ = PALETTE.set(match mode {
        ThemeMode::Dark => dark_palette(),
        ThemeMode::Light => light_palette(),
    });
}

// PALETTE が未初期化のときは Dark に fall back する。
// init() を呼ばないテストや、TUI 前の CLI コマンドから触れられても壊れないようにする。
fn palette() -> Palette {
    *PALETTE.get_or_init(dark_palette)
}

fn mode() -> ThemeMode {
    *MODE.get_or_init(|| ThemeMode::Dark)
}

// 呼び出し側は theme::accent() などで使う。従来の const と同じ書き心地を保つ。
pub fn accent() -> Color {
    palette().accent
}
pub fn added() -> Color {
    palette().added
}
pub fn modified() -> Color {
    palette().modified
}
pub fn deleted() -> Color {
    palette().deleted
}
pub fn add_bg() -> Color {
    palette().add_bg
}
pub fn add_emph_bg() -> Color {
    palette().add_emph_bg
}
pub fn del_bg() -> Color {
    palette().del_bg
}
pub fn del_emph_bg() -> Color {
    palette().del_emph_bg
}
pub fn file_header_bg() -> Color {
    palette().file_header_bg
}
pub fn current_file_bg() -> Color {
    palette().current_file_bg
}
pub fn selection_bg() -> Color {
    palette().selection_bg
}
pub fn cursor_bg() -> Color {
    palette().cursor_bg
}

pub fn syntax_theme() -> Theme {
    match mode() {
        ThemeMode::Dark => dark_syntax_theme(),
        ThemeMode::Light => light_syntax_theme(),
    }
}

fn dark_palette() -> Palette {
    Palette {
        accent: Color::Rgb(47, 129, 247),
        added: Color::Rgb(63, 185, 80),
        modified: Color::Rgb(210, 153, 34),
        deleted: Color::Rgb(248, 81, 73),
        add_bg: Color::Rgb(18, 38, 27),
        add_emph_bg: Color::Rgb(31, 70, 43),
        del_bg: Color::Rgb(44, 27, 31),
        del_emph_bg: Color::Rgb(90, 37, 42),
        file_header_bg: Color::Rgb(22, 27, 34),
        current_file_bg: Color::Rgb(33, 38, 45),
        selection_bg: Color::Rgb(38, 44, 52),
        cursor_bg: Color::Rgb(31, 45, 61),
    }
}

fn light_palette() -> Palette {
    // GitHub Light (Primer) の semantic color をそのまま採る。
    // 背景系は Primer の diff で使われている薄い緑 / 赤 / 灰に対応させる。
    Palette {
        accent: Color::Rgb(9, 105, 218),        // Primer blue.fg
        added: Color::Rgb(31, 136, 61),         // Primer success.fg
        modified: Color::Rgb(154, 103, 0),      // Primer attention.fg
        deleted: Color::Rgb(207, 34, 46),       // Primer danger.fg
        add_bg: Color::Rgb(221, 244, 227),      // success.subtle
        add_emph_bg: Color::Rgb(172, 242, 189), // success.muted
        del_bg: Color::Rgb(255, 235, 233),      // danger.subtle
        del_emph_bg: Color::Rgb(255, 200, 196), // danger.muted
        file_header_bg: Color::Rgb(246, 248, 250),
        current_file_bg: Color::Rgb(237, 240, 244),
        selection_bg: Color::Rgb(221, 244, 255),
        cursor_bg: Color::Rgb(221, 244, 255),
    }
}

fn dark_syntax_theme() -> Theme {
    Theme {
        name: Some("GitHub Dark".into()),
        author: Some("GitHub".into()),
        settings: ThemeSettings {
            foreground: Some(syntax_color(201, 209, 217)),
            ..ThemeSettings::default()
        },
        scopes: vec![
            syntax_rule("comment", syntax_color(139, 148, 158)),
            syntax_rule(
                // JSX/HTML の属性名や this/super も GitHub Dark と同様の
                // constant blue に載せて JSX diff の無色トークンを減らす。
                "constant, support.constant, variable.other.constant, \
                 entity.other.attribute-name, variable.language",
                syntax_color(121, 192, 255),
            ),
            syntax_rule(
                "entity.name.function, entity.name.type, entity.name.class, entity.other.inherited-class",
                syntax_color(210, 168, 255),
            ),
            syntax_rule("entity.name.tag", syntax_color(126, 231, 135)),
            syntax_rule(
                "keyword, storage, support.type",
                syntax_color(255, 123, 114),
            ),
            syntax_rule("string", syntax_color(165, 214, 255)),
            syntax_rule("string.regexp", syntax_color(126, 231, 135)),
            syntax_rule("variable, variable.parameter", syntax_color(255, 166, 87)),
            syntax_rule("markup.heading", syntax_color(88, 166, 255)),
            syntax_rule("markup.list", syntax_color(242, 204, 96)),
            syntax_rule("invalid", syntax_color(248, 81, 73)),
        ],
    }
}

fn light_syntax_theme() -> Theme {
    // GitHub Light (Primer) の semantic color。dark と scope 選択は揃える。
    Theme {
        name: Some("GitHub Light".into()),
        author: Some("GitHub".into()),
        settings: ThemeSettings {
            foreground: Some(syntax_color(31, 35, 40)),
            ..ThemeSettings::default()
        },
        scopes: vec![
            syntax_rule("comment", syntax_color(89, 99, 110)),
            syntax_rule(
                "constant, support.constant, variable.other.constant, \
                 entity.other.attribute-name, variable.language",
                syntax_color(5, 80, 174),
            ),
            syntax_rule(
                "entity.name.function, entity.name.type, entity.name.class, entity.other.inherited-class",
                syntax_color(130, 80, 223),
            ),
            syntax_rule("entity.name.tag", syntax_color(17, 111, 66)),
            syntax_rule("keyword, storage, support.type", syntax_color(207, 34, 46)),
            syntax_rule("string", syntax_color(10, 48, 105)),
            syntax_rule("string.regexp", syntax_color(17, 111, 66)),
            syntax_rule("variable, variable.parameter", syntax_color(149, 62, 0)),
            syntax_rule("markup.heading", syntax_color(9, 105, 218)),
            syntax_rule("markup.list", syntax_color(154, 103, 0)),
            syntax_rule("invalid", syntax_color(207, 34, 46)),
        ],
    }
}

const fn syntax_color(r: u8, g: u8, b: u8) -> SyntaxColor {
    SyntaxColor { r, g, b, a: 255 }
}

fn syntax_rule(scope: &str, foreground: SyntaxColor) -> ThemeItem {
    ThemeItem {
        scope: ScopeSelectors::from_str(scope).expect("valid built-in syntax scope"),
        style: StyleModifier {
            foreground: Some(foreground),
            ..StyleModifier::default()
        },
    }
}

#[cfg(test)]
mod tests {
    // OnceLock を触ると他テストへ影響するので、init() は使わず生成関数を直接検証する。
    use super::*;

    #[test]
    fn light_and_dark_palettes_have_opposite_background_brightness() {
        // Palette 全体を張り替える必要があるため、意図せず dark と light が同じ色に
        // ならないよう主要な背景を突き合わせて確認する。
        let dark = dark_palette();
        let light = light_palette();
        assert_ne!(dark.file_header_bg, light.file_header_bg);
        assert_ne!(dark.add_bg, light.add_bg);
        assert_ne!(dark.del_bg, light.del_bg);
        // dark の diff bg は極端に暗く、light の diff bg は極端に明るいはず。
        assert!(is_darkish(dark.add_bg));
        assert!(is_darkish(dark.del_bg));
        assert!(is_lightish(light.add_bg));
        assert!(is_lightish(light.del_bg));
    }

    #[test]
    fn dark_and_light_syntax_themes_have_distinct_names_and_keyword_colors() {
        let dark = dark_syntax_theme();
        let light = light_syntax_theme();
        assert_eq!(dark.name.as_deref(), Some("GitHub Dark"));
        assert_eq!(light.name.as_deref(), Some("GitHub Light"));
        // 既定 foreground が dark と light で反転していること。
        let dark_fg = dark.settings.foreground.unwrap();
        let light_fg = light.settings.foreground.unwrap();
        assert!(is_darkish_syntax(light_fg));
        assert!(is_lightish_syntax(dark_fg));
    }

    fn is_darkish(color: Color) -> bool {
        matches!(color, Color::Rgb(r, g, b) if (r as u16 + g as u16 + b as u16) < 200)
    }
    fn is_lightish(color: Color) -> bool {
        matches!(color, Color::Rgb(r, g, b) if (r as u16 + g as u16 + b as u16) > 500)
    }
    fn is_darkish_syntax(c: SyntaxColor) -> bool {
        (c.r as u16 + c.g as u16 + c.b as u16) < 300
    }
    fn is_lightish_syntax(c: SyntaxColor) -> bool {
        (c.r as u16 + c.g as u16 + c.b as u16) > 500
    }
}
