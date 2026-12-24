//! SeraBot's colours and type on Rune's `Kit`. The values are the tokens of
//! `crates/serabot-desktop/assets/app.css`; change both together.

use rune::color::hex;
use rune::{Color, TextStyle};
use rune_kit::{Kit, PaletteSeed, Radius};

fn c(value: &str) -> Color {
    hex(value).unwrap_or(Color::BLACK)
}

pub fn kit(dark: bool) -> Kit {
    let seed = if dark {
        PaletteSeed {
            bg: c("#0e0d14"),
            fg: c("#f2f2f5"),
            accent: c("#7352e8"),
        }
    } else {
        PaletteSeed {
            bg: c("#f6f5fb"),
            fg: c("#1a1a24"),
            accent: c("#6d3fe0"),
        }
    };
    let mut k = Kit::from_palette(seed);
    let p = &mut k.c;
    if dark {
        p.layer_01 = c("#17161f");
        p.layer_02 = c("#1f1e29");
        p.text_muted = c("#c2c1cc");
        p.text_faint = c("#9b9aa6");
        p.text_accent = c("#b9a6ff");
        p.danger.fg = c("#ff6259");
        p.success.fg = c("#3dd17a");
        p.warning.fg = c("#f5c542");
    } else {
        p.layer_01 = c("#ffffff");
        p.layer_02 = c("#efedf8");
        p.text_muted = c("#43434f");
        p.text_faint = c("#5d5d6a");
        p.text_accent = c("#5b2fc9");
        p.danger.fg = c("#c4001d");
        p.success.fg = c("#137a2a");
        p.warning.fg = c("#9a4a00");
    }
    k.radius = Radius {
        xs: 4.0,
        sm: 6.0,
        md: 10.0,
        lg: 14.0,
        xl: 20.0,
    };
    // The Dioxus app reads at 14-15 px; the kit's defaults are 13.
    k.ty.ui = TextStyle::new(14.0, 400.0).lh(20.0);
    k.ty.ui_medium = TextStyle::new(14.0, 550.0).lh(20.0);
    k.ty.small = TextStyle::new(12.0, 400.0).lh(16.0);
    k.ty.small_medium = TextStyle::new(12.0, 550.0).lh(16.0);
    k.ty.body = TextStyle::new(15.0, 400.0).lh(23.0);
    k.ty.body_medium = TextStyle::new(15.0, 600.0).lh(23.0);
    k
}

pub const PAGE_TITLE: TextStyle = TextStyle::new(22.0, 650.0).lh(28.0);
pub const SECTION_TITLE: TextStyle = TextStyle::new(16.0, 600.0).lh(22.0);
/// A one-time or pairing code shown on its own: the Dioxus app's `--fs-hero`
/// (28px) in the mono face with wide tracking (`.device-code`, `.wa-code`).
pub const CODE_HERO: TextStyle = TextStyle::new(28.0, 600.0).mono().lh(34.0).tracking(3.0);
