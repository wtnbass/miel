use std::str::FromStr;

use ratatui::style::Color;
use syntect::highlighting::{
    Color as SyntaxColor, ScopeSelectors, StyleModifier, Theme, ThemeItem, ThemeSettings,
};

// GitHub Dark / Primer の semantic color を土台にした miel の単一パレット。
// 端末の背景と通常文字色は尊重し、意味を持つ箇所だけ色を付ける。
pub const ACCENT: Color = Color::Rgb(47, 129, 247);
pub const ADDED: Color = Color::Rgb(63, 185, 80);
pub const MODIFIED: Color = Color::Rgb(210, 153, 34);
pub const DELETED: Color = Color::Rgb(248, 81, 73);

pub const ADD_BG: Color = Color::Rgb(18, 38, 27);
pub const ADD_EMPH_BG: Color = Color::Rgb(31, 70, 43);
pub const DEL_BG: Color = Color::Rgb(44, 27, 31);
pub const DEL_EMPH_BG: Color = Color::Rgb(90, 37, 42);
pub const FILE_HEADER_BG: Color = Color::Rgb(22, 27, 34);
pub const CURRENT_FILE_BG: Color = Color::Rgb(33, 38, 45);
pub const SELECTION_BG: Color = Color::Rgb(38, 44, 52);
pub const CURSOR_BG: Color = Color::Rgb(31, 45, 61);

pub fn syntax_theme() -> Theme {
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
