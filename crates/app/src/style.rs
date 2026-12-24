//! Text sizes and colors over egui's defaults: larger text, and text that
//! reaches WCAG AA, 4.5:1, on the panels of both themes. Lines and marks
//! of one color need 3:1.

use egui::{Color32, Style, TextStyle};

/// Body, button and monospace text, in points. egui's default is 13.
const BODY_SIZE: f32 = 14.0;

/// What text is drawn in, in one theme.
struct TextColors {
    text: Color32,
    weak: Color32,
    warn: Color32,
    error: Color32,
    link: Color32,
}

/// On panels of gray 27. egui's own text, gray 140, passes, but leaves no
/// room below it for weak text that passes too and still reads as weaker.
const DARK: TextColors = TextColors {
    text: Color32::from_gray(190),
    weak: Color32::from_gray(140),
    warn: Color32::from_rgb(255, 143, 0),
    error: Color32::from_rgb(255, 120, 120),
    link: Color32::from_rgb(90, 170, 255),
};

/// On panels of gray 248.
const LIGHT: TextColors = TextColors {
    text: Color32::from_gray(60),
    weak: Color32::from_gray(100),
    warn: Color32::from_rgb(170, 75, 0),
    error: Color32::from_rgb(190, 0, 0),
    link: Color32::from_rgb(0, 100, 190),
};

/// A link that opens in a new tab in the browser: in the same one the page
/// would go, and the logs open on it.
#[expect(clippy::disallowed_methods, reason = "the one place that sets the tab")]
pub fn link(text: impl Into<egui::WidgetText>, url: &str) -> egui::Hyperlink {
    egui::Hyperlink::from_label_and_url(text, url).open_in_new_tab(true)
}

/// Set the sizes and colors in both themes' styles, so a switch of theme
/// keeps them. A `Ui` made before the call keeps its own copy of the
/// style.
pub fn apply(ctx: &egui::Context) {
    ctx.all_styles_mut(readable);
}

/// Whether `style` already has the sizes and colors.
pub fn is_applied(style: &Style) -> bool {
    style
        .text_styles
        .get(&TextStyle::Body)
        .is_some_and(|font| font.size == BODY_SIZE)
}

fn readable(style: &mut Style) {
    for (text_style, size) in [
        (TextStyle::Small, 10.0),
        (TextStyle::Body, BODY_SIZE),
        (TextStyle::Button, BODY_SIZE),
        (TextStyle::Monospace, BODY_SIZE),
        (TextStyle::Heading, 20.0),
    ] {
        if let Some(font) = style.text_styles.get_mut(&text_style) {
            font.size = size;
        }
    }
    let visuals = &mut style.visuals;
    let colors = if visuals.dark_mode { DARK } else { LIGHT };
    visuals.widgets.noninteractive.fg_stroke.color = colors.text;
    visuals.weak_text_color = Some(colors.weak);
    visuals.warn_fg_color = colors.warn;
    visuals.error_fg_color = colors.error;
    visuals.hyperlink_color = colors.link;
}

/// A line's color, picked for the dark theme, as the theme on screen
/// draws it: darker on the light one, where most would be too pale.
pub fn line_color(color: Color32, dark_mode: bool) -> Color32 {
    if dark_mode {
        color
    } else {
        color.lerp_to_gamma(Color32::BLACK, 0.3)
    }
}

/// The WCAG contrast ratio of two opaque colors.
#[cfg(test)]
pub fn contrast(a: Color32, b: Color32) -> f32 {
    fn luminance(color: Color32) -> f32 {
        let channel = |c: u8| {
            let c = f32::from(c) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(color.r()) + 0.7152 * channel(color.g()) + 0.0722 * channel(color.b())
    }
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// Both themes' visuals as the app draws them.
#[cfg(test)]
pub fn both_visuals() -> [egui::Visuals; 2] {
    [egui::Theme::Dark, egui::Theme::Light].map(|theme| {
        let mut style = Style {
            visuals: theme.default_visuals(),
            ..Style::default()
        };
        readable(&mut style);
        assert!(is_applied(&style));
        style.visuals
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_reaches_aa_in_both_themes() {
        for visuals in both_visuals() {
            let dark = visuals.dark_mode;
            let (text, weak) = (visuals.text_color(), visuals.weak_text_color());
            for back in [
                visuals.panel_fill,
                visuals.window_fill,
                visuals.extreme_bg_color,
                // a table's striped row
                visuals.panel_fill + visuals.faint_bg_color,
            ] {
                for color in [
                    text,
                    weak,
                    visuals.warn_fg_color,
                    visuals.error_fg_color,
                    visuals.hyperlink_color,
                ] {
                    let ratio = contrast(color, back);
                    assert!(ratio >= 4.5, "dark {dark}: {color:?} on {back:?}, {ratio}");
                }
                assert!(contrast(text, back) > contrast(weak, back), "dark {dark}");
            }
            let selection = visuals.selection;
            assert!(contrast(selection.stroke.color, selection.bg_fill) >= 4.5);
        }
    }

    #[test]
    fn every_size_grows() {
        let mut style = Style::default();
        assert!(!is_applied(&style));
        let before = style.text_styles.clone();
        readable(&mut style);
        for (text_style, font) in &style.text_styles {
            assert!(font.size > before[text_style].size, "{text_style:?}");
        }
    }
}
