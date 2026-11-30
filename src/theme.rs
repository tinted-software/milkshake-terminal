use crate::vte::{AnsiColor, Intensity, NamedColor, StandardColor};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const WHITE: Self = Self::rgb(255, 255, 255);
    pub const BLACK: Self = Self::rgb(0, 0, 0);
    pub const TRANSPARENT: Self = Self::rgba(0, 0, 0, 0);

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    #[allow(clippy::self_named_constructors)]
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }

    #[inline]
    pub fn to_linear_f32(self) -> [f32; 4] {
        [
            self.r as f32 / 255.0,
            self.g as f32 / 255.0,
            self.b as f32 / 255.0,
            self.a as f32 / 255.0,
        ]
    }
}

/// Tern-inspired dark palette.
pub struct Theme;

impl Theme {
    pub const BG_WINDOW: Rgba = Rgba::rgb(13, 16, 21); // #0d1015
    pub const BG_TOPBAR: Rgba = Rgba::rgb(9, 11, 15); // #090b0f
    pub const BG_TAB_ACTIVE: Rgba = Rgba::rgb(23, 28, 36); // #171c24
    pub const BORDER_TAB_ACTIVE: Rgba = Rgba::rgb(38, 46, 61); // #262e3d
    pub const BG_TAB_HOVER: Rgba = Rgba::rgb(18, 22, 29); // #12161d
    pub const BORDER_SUBTLE: Rgba = Rgba::rgb(29, 35, 46); // #1d232e

    pub const BG_CODE_BLOCK: Rgba = Rgba::rgb(18, 22, 31); // #12161f
    pub const BORDER_CODE_BLOCK: Rgba = Rgba::rgb(34, 42, 56); // #222a38
    pub const BG_INLINE_CODE: Rgba = Rgba::rgb(19, 38, 32); // #132620
    pub const FG_INLINE_CODE: Rgba = Rgba::rgb(74, 222, 128); // #4ade80

    pub const BG_PILL: Rgba = Rgba::rgb(21, 26, 35); // #151a23
    pub const BORDER_PILL: Rgba = Rgba::rgb(40, 49, 65); // #283141
    pub const BG_PILL_ACTIVE: Rgba = Rgba::rgb(39, 48, 64); // #273040
    pub const BG_PILL_HOVER: Rgba = Rgba::rgb(30, 37, 50); // #1e2532

    pub const BG_TOAST: Rgba = Rgba::rgb(27, 33, 45); // #1b212d
    pub const BORDER_TOAST: Rgba = Rgba::rgb(48, 59, 78); // #303b4e

    pub const BG_TABLE_HEADER: Rgba = Rgba::rgb(20, 25, 34); // #141922
    pub const BG_BLOCKQUOTE: Rgba = Rgba::rgba(56, 189, 248, 14);

    pub const FG_PRIMARY: Rgba = Rgba::rgb(216, 222, 233); // #d8dee9
    pub const FG_BRIGHT: Rgba = Rgba::rgb(241, 245, 249); // #f1f5f9
    pub const FG_MUTED: Rgba = Rgba::rgb(124, 134, 150); // #7c8696
    pub const FG_DIM: Rgba = Rgba::rgb(86, 96, 112); // #566070

    pub const ACCENT_CYAN: Rgba = Rgba::rgb(56, 189, 248); // #38bdf8
    pub const ACCENT_CYAN_BRIGHT: Rgba = Rgba::rgb(34, 211, 238); // #22d3ee
    pub const ACCENT_GREEN: Rgba = Rgba::rgb(74, 222, 128); // #4ade80
    pub const ACCENT_TEAL: Rgba = Rgba::rgb(45, 212, 191); // #2dd4bf
    pub const ACCENT_AMBER: Rgba = Rgba::rgb(229, 192, 123); // #e5c07b
    pub const ACCENT_PURPLE: Rgba = Rgba::rgb(192, 132, 252); // #c084fc
    pub const ACCENT_RED: Rgba = Rgba::rgb(248, 113, 113); // #f87171

    pub const SCROLLBAR_THUMB: Rgba = Rgba::rgba(124, 134, 150, 95);
    pub const SCROLLBAR_THUMB_HOVER: Rgba = Rgba::rgba(148, 163, 184, 155);
}

pub static ANSI_TABLE: [Rgba; 16] = [
    Rgba::rgb(30, 35, 44),    // Black
    Rgba::rgb(248, 113, 113), // Red
    Rgba::rgb(74, 222, 128),  // Green
    Rgba::rgb(229, 192, 123), // Yellow
    Rgba::rgb(56, 189, 248),  // Blue
    Rgba::rgb(192, 132, 252), // Magenta
    Rgba::rgb(45, 212, 191),  // Cyan
    Rgba::rgb(216, 222, 233), // White
    Rgba::rgb(92, 102, 118),  // Bright Black
    Rgba::rgb(252, 165, 165), // Bright Red
    Rgba::rgb(134, 239, 172), // Bright Green
    Rgba::rgb(253, 224, 71),  // Bright Yellow
    Rgba::rgb(125, 211, 252), // Bright Blue
    Rgba::rgb(216, 180, 254), // Bright Magenta
    Rgba::rgb(103, 232, 249), // Bright Cyan
    Rgba::rgb(248, 250, 252), // Bright White
];

pub fn ansi_to_rgb(color: AnsiColor) -> Rgba {
    match color {
        AnsiColor::Standard(StandardColor { color, intensity }) => {
            let base = match color {
                NamedColor::Black => 0,
                NamedColor::Red => 1,
                NamedColor::Green => 2,
                NamedColor::Yellow => 3,
                NamedColor::Blue => 4,
                NamedColor::Magenta => 5,
                NamedColor::Cyan => 6,
                NamedColor::White => 7,
            };
            let idx = base + if intensity == Intensity::Bright { 8 } else { 0 };
            ANSI_TABLE[idx]
        }
        AnsiColor::Index(index) => index_to_color(index),
        AnsiColor::Rgb(r, g, b) => Rgba::rgb(r, g, b),
    }
}

fn index_to_color(index: u8) -> Rgba {
    match index {
        0..=15 => ANSI_TABLE[index as usize],
        16..=231 => {
            let idx = index - 16;
            let r = (idx / 36) % 6;
            let g = (idx / 6) % 6;
            let b = idx % 6;
            let r = if r == 0 { 0 } else { r * 40 + 55 };
            let g = if g == 0 { 0 } else { g * 40 + 55 };
            let b = if b == 0 { 0 } else { b * 40 + 55 };
            Rgba::rgb(r, g, b)
        }
        232..=255 => {
            let value = (index - 232) * 10 + 8;
            Rgba::rgb(value, value, value)
        }
    }
}
