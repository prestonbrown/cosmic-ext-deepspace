//! Chart colors. Hues come from the position on the circle, at an even
//! perceived brightness (OKLCH), so neighbors differ and no hue shouts.

use cosmic::iced::Color;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgb(pub f32, pub f32, pub f32);

/// Items too small to draw on their own.
pub const SMALLER_ITEMS: Rgb = Rgb(0.42, 0.43, 0.46);
/// Free space: close to the background, so used space stands out.
const FREE: Rgb = Rgb(0.20, 0.21, 0.23);
/// Space the scan could not see.
const HIDDEN: Rgb = Rgb(0.33, 0.30, 0.28);

/// The categories that get a hue, in the order they spread around the circle.
const TYPE_ORDER: [scanner::Category; 12] = {
    use scanner::Category::*;
    [
        Video,
        Audio,
        Images,
        Documents,
        Archives,
        DiskImages,
        Packages,
        Code,
        Models,
        Print3d,
        BuildOutput,
        VersionControl,
    ]
};

pub fn extra(e: crate::chart::Extra) -> Rgb {
    match e {
        crate::chart::Extra::Free => FREE,
        crate::chart::Extra::Hidden => HIDDEN,
    }
}

/// Hue in degrees at a fraction of the circle: blue at the top, then
/// through red, yellow and green.
pub fn hue_at(turn: f32) -> f32 {
    255.0 + 330.0 * turn
}

/// A nested item keeps most of its own hue but leans toward its branch.
pub fn mix_hue(branch: f32, own: f32) -> f32 {
    branch + (own - branch) * 0.6
}

/// Fill of a segment. Rings get lighter outward; files are paler than
/// folders.
pub fn segment(hue: f32, ring: usize, is_dir: bool) -> Rgb {
    let depth = ring.saturating_sub(1) as f32;
    let chroma = (0.155 - 0.012 * depth) * if is_dir { 1.0 } else { 0.45 };
    oklch(0.66 + 0.025 * depth, chroma, hue)
}

/// The many items too small to draw alone: their folder's color, faded
/// toward gray so they read as one quiet block.
pub fn smaller_items(folder: Rgb) -> Rgb {
    let mix = |v: f32, g: f32| v * 0.35 + g * 0.65;
    Rgb(
        mix(folder.0, SMALLER_ITEMS.0),
        mix(folder.1, SMALLER_ITEMS.1),
        mix(folder.2, SMALLER_ITEMS.2),
    )
}

/// A file category in the type breakdown; `Other` is the quiet gray.
pub fn category(c: scanner::Category) -> Rgb {
    use scanner::Category::*;
    if c == Other {
        return SMALLER_ITEMS;
    }
    let at = TYPE_ORDER.iter().position(|&o| o == c).unwrap_or(0);
    segment(hue_at(at as f32 / TYPE_ORDER.len() as f32), 1, true)
}

/// A cleanup kind in the cleanup chart.
pub fn cleanup_kind(k: scanner::CleanupKind) -> Rgb {
    use scanner::CleanupKind::*;
    let at = match k {
        Trash => 0,
        PackageCache => 1,
        AppCache => 2,
        EditorCache => 3,
        FlatpakLeftover => 4,
        OldDownloads => 5,
        Build => 6,
        SystemCache => 7,
    };
    segment(hue_at(at as f32 / 8.0), 1, true)
}

/// Age band `i` of `n`: the older, the warmer.
pub fn age_band(i: usize, n: usize) -> Rgb {
    segment(hue_at(0.15 + 0.5 * i as f32 / n.max(1) as f32), 1, true)
}

/// Folders that grew, and folders that shrank.
pub const GREW: Rgb = Rgb(0.86, 0.38, 0.30);
pub const SHRANK: Rgb = Rgb(0.30, 0.67, 0.45);

pub fn lighter(c: Rgb) -> Rgb {
    let up = |v: f32| v + (1.0 - v) * 0.3;
    Rgb(up(c.0), up(c.1), up(c.2))
}

/// Black or white, whichever reads better on `c`.
pub fn text_on(c: Rgb) -> Color {
    let lin = |v: f32| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    let l = 0.2126 * lin(c.0) + 0.7152 * lin(c.1) + 0.0722 * lin(c.2);
    if (l + 0.05) / 0.05 > 1.05 / (l + 0.05) {
        Color::BLACK
    } else {
        Color::WHITE
    }
}

impl From<Rgb> for Color {
    fn from(c: Rgb) -> Color {
        Color::from_rgb(c.0, c.1, c.2)
    }
}

fn oklch(l: f32, c: f32, hue: f32) -> Rgb {
    let (sin, cos) = hue.to_radians().sin_cos();
    let (a, b) = (c * cos, c * sin);
    let l_ = (l + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
    let m_ = (l - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
    let s_ = (l - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
    let gamma = |v: f32| {
        let v = v.clamp(0.0, 1.0);
        if v <= 0.003_130_8 {
            v * 12.92
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        }
    };
    Rgb(
        gamma(4.076_741_7 * l_ - 3.307_711_6 * m_ + 0.230_969_94 * s_),
        gamma(-1.268_438 * l_ + 2.609_757_4 * m_ - 0.341_319_38 * s_),
        gamma(-0.004_196_086_3 * l_ - 0.703_418_6 * m_ + 1.707_614_7 * s_),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oklch_matches_published_values() {
        // sRGB red is oklch(0.628 0.2577 29.23); white has no chroma.
        let red = oklch(0.627_955, 0.257_683, 29.234);
        assert!(red.0 > 0.99 && red.1 < 0.03 && red.2 < 0.03, "{red:?}");
        let white = oklch(1.0, 0.0, 0.0);
        assert!(white.0 > 0.999 && white.1 > 0.999 && white.2 > 0.999);
    }

    #[test]
    fn text_contrasts_with_its_segment() {
        assert_eq!(text_on(Rgb(1.0, 1.0, 0.6)), Color::BLACK);
        assert_eq!(text_on(Rgb(0.1, 0.1, 0.5)), Color::WHITE);
    }
}
