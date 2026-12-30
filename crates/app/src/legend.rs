//! The legend over the map while three or more logs are open: a row for
//! each, with its letter in its track's color, its vehicle's ID and its
//! file. A click on a row compares that log. It folds to a row of letters.

use egui::{
    Align2, Color32, FontId, Painter, Pos2, Rect, Role, Sense, Stroke, StrokeKind, Ui, Vec2,
    WidgetInfo,
};

use crate::letter::Letter;
use crate::model::LogId;

/// How far the legend stays from the map's edges.
const MARGIN: f32 = 6.0;
/// What it leaves free at the map's bottom, where the tiles' credit is.
const CREDIT_ROOM: f32 = 28.0;
/// The most of the map's width it takes.
const MOST_WIDTH: f32 = 0.5;
/// The side of the square a letter is on.
const CHIP: f32 = 15.0;
/// The same in a lane of mode names, which is one line of small text high.
pub const SMALL_CHIP: f32 = 12.0;
const CHIP_CORNER: f32 = 3.0;
const ROW_HEIGHT: f32 = 20.0;
const GAP: f32 = 6.0;
const NO_TRACK: &str = "no track";

/// A log in the legend.
#[derive(Debug)]
pub struct Row<'a> {
    pub log: LogId,
    pub letter: Letter,
    /// The vehicle's system ID, where the log has it.
    pub vehicle: Option<u8>,
    pub name: &'a str,
    /// Whether it has a track on the map.
    pub track: bool,
    /// Whether it is the one compared with A.
    pub compared: bool,
    /// What a hover adds.
    pub about: String,
}

/// What the legend shows, and where.
#[derive(Debug)]
pub struct Shown {
    /// Its place on screen, which the map leaves to it.
    pub rect: Rect,
    /// The log whose row was clicked, to compare.
    pub asked: Option<LogId>,
}

/// The legend of `rows`, A's first, in the top left corner of the map in
/// `map`, one row of letters when `folded`, which its button changes.
pub fn show(ui: &mut Ui, map: Rect, rows: &[Row<'_>], folded: &mut bool) -> Shown {
    let room = Rect::from_min_max(
        map.min + Vec2::splat(MARGIN),
        Pos2::new(
            map.left() + map.width() * MOST_WIDTH,
            (map.bottom() - CREDIT_ROOM).max(map.top() + MARGIN + 2.0 * ROW_HEIGHT),
        ),
    );
    // with a sense of its own, so a click or a drag between two rows is
    // not the map's
    let mut ui = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("map_legend")
            .max_rect(room)
            .layout(egui::Layout::top_down(egui::Align::Min))
            .sense(Sense::click_and_drag()),
    );
    ui.set_clip_rect(ui.clip_rect().intersect(map));
    let mut asked = None;
    let frame = egui::Frame::new()
        .fill(ui.visuals().window_fill.gamma_multiply(0.9))
        .corner_radius(4.0)
        .inner_margin(4.0);
    let drawn = frame.show(&mut ui, |ui| {
        ui.spacing_mut().item_spacing = Vec2::new(4.0, 0.0);
        let height = ui.available_height();
        ui.horizontal_top(|ui| {
            fold_button(ui, folded);
            if *folded {
                letters(ui, rows);
            } else {
                egui::ScrollArea::vertical()
                    .max_height(height)
                    .show(ui, |ui| asked = list(ui, rows));
            }
        });
    });
    Shown {
        rect: drawn.response.rect,
        asked,
    }
}

/// A square in the color of `letter` with the letter on it, its middle at
/// `at`: the log's mark in the legend, beside its marker on the map and in
/// its rows of the events list.
pub fn chip(painter: &Painter, at: Pos2, letter: Letter) {
    chip_of(painter, at, letter, CHIP);
}

/// The same, [`SMALL_CHIP`] wide: the log's mark at its lane of mode
/// names.
pub fn small_chip(painter: &Painter, at: Pos2, letter: Letter) {
    chip_of(painter, at, letter, SMALL_CHIP);
}

/// An outline as wide as [`small_chip`] in the color of `letter`, with the
/// letter in `text`, the color of the text around it: on nothing but the
/// background, a letter in some of the logs' own colors is hard to read.
pub fn small_hollow_chip(painter: &Painter, at: Pos2, letter: Letter, text: Color32) {
    painter.rect_stroke(
        Rect::from_center_size(at, Vec2::splat(SMALL_CHIP)),
        CHIP_CORNER,
        Stroke::new(1.5, letter.color()),
        StrokeKind::Inside,
    );
    letter_on(painter, at, letter, SMALL_CHIP, text);
}

fn chip_of(painter: &Painter, at: Pos2, letter: Letter, side: f32) {
    let color = letter.color();
    let rect = Rect::from_center_size(at, Vec2::splat(side));
    painter.rect_filled(rect, CHIP_CORNER, color);
    let text = if egui::Rgba::from(color).intensity() > 0.3 {
        Color32::BLACK
    } else {
        Color32::WHITE
    };
    letter_on(painter, at, letter, side, text);
}

/// The letter of a chip `side` wide with its middle at `at`.
fn letter_on(painter: &Painter, at: Pos2, letter: Letter, side: f32, color: Color32) {
    painter.text(
        at,
        Align2::CENTER_CENTER,
        letter,
        FontId::proportional((side * 0.75).round()),
        color,
    );
}

/// [`chip`] on a highlighted row, whose fill some of the letters' colors
/// come close to: with a thin line around it in the row's text color,
/// `edge`.
pub fn chip_on_highlight(painter: &Painter, at: Pos2, letter: Letter, edge: Color32) {
    chip(painter, at, letter);
    painter.rect_stroke(
        Rect::from_center_size(at, Vec2::splat(CHIP)),
        CHIP_CORNER,
        Stroke::new(1.0, edge),
        StrokeKind::Outside,
    );
}

/// The triangle that folds the legend, and opens it.
fn fold_button(ui: &mut Ui, folded: &mut bool) {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(ROW_HEIGHT), Sense::click());
    if response.clicked() {
        *folded = !*folded;
    }
    let says = if *folded {
        "Open the legend"
    } else {
        "Fold the legend"
    };
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, says));
    let icon = response.clone().with_new_rect(rect.shrink(5.0));
    let openness = if *folded { 0.0 } else { 1.0 };
    egui::collapsing_header::paint_default_icon(ui, openness, &icon);
    response.on_hover_text(says);
}

/// The letters of `rows` in their colors, wrapped where they are too many
/// for the room.
fn letters(ui: &mut Ui, rows: &[Row<'_>]) {
    let across = (ui.available_width() / ROW_HEIGHT).floor().max(1.0) as usize;
    let lines = rows.chunks(across);
    let size = Vec2::new(
        rows.len().min(across) as f32 * ROW_HEIGHT,
        lines.len() as f32 * ROW_HEIGHT,
    );
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    for (down, line) in lines.enumerate() {
        for (along, row) in line.iter().enumerate() {
            let place = Vec2::new(along as f32 + 0.5, down as f32 + 0.5);
            chip(ui.painter(), rect.min + place * ROW_HEIGHT, row.letter);
        }
    }
}

/// A row for each log. The log whose row is clicked is returned.
fn list(ui: &mut Ui, rows: &[Row<'_>]) -> Option<LogId> {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let width = |text: &str| {
        let text = text.to_string();
        ui.painter()
            .layout_no_wrap(text, font.clone(), Color32::PLACEHOLDER)
            .size()
            .x
    };
    let vehicle = |row: &Row<'_>| row.vehicle.map(|id| format!("ID {id}"));
    let widest = |widths: &mut dyn Iterator<Item = f32>| widths.fold(0.0, f32::max);
    // no column of IDs when no log has one
    let ids = widest(&mut rows.iter().filter_map(vehicle).map(|id| width(&id) + GAP));
    let none = width(NO_TRACK) + GAP;
    let before = CHIP + 2.0 * GAP + ids;
    let needed = widest(
        &mut rows
            .iter()
            .map(|row| width(row.name) + if row.track { 0.0 } else { none }),
    );
    let size = Vec2::new(
        (before + needed + GAP).min(ui.available_width()),
        ROW_HEIGHT,
    );
    ui.spacing_mut().item_spacing.y = 0.0;
    let mut asked = None;
    ui.vertical(|ui| {
        for row in rows {
            // there is nothing to compare A with in A
            let of_a = row.letter == Letter::A;
            let sense = if of_a { Sense::hover() } else { Sense::click() };
            let (rect, response) = ui.allocate_exact_size(size, sense);
            let words = [
                Some(row.letter.to_string()),
                vehicle(row),
                Some(row.name.to_string()),
                (!row.track).then(|| NO_TRACK.to_string()),
            ];
            let says = words.into_iter().flatten().collect::<Vec<_>>().join(" ");
            let kind = if of_a { Role::Label } else { Role::Button };
            response.widget_info(|| WidgetInfo::selected(kind, true, row.compared, &says));
            let visuals = ui.style().interact_selectable(&response, row.compared);
            let pointed = response.hovered() || response.has_focus();
            if row.compared || (!of_a && pointed) {
                ui.painter()
                    .rect_filled(rect, visuals.corner_radius, visuals.weak_bg_fill);
            }
            let color = if of_a {
                ui.visuals().text_color()
            } else {
                visuals.text_color()
            };
            let middle = rect.center().y;
            let left = rect.left() + GAP / 2.0;
            chip(
                ui.painter(),
                Pos2::new(left + CHIP / 2.0, middle),
                row.letter,
            );
            let text = |x: f32, text: String, room: f32, color: Color32| {
                let mut job = egui::text::LayoutJob::simple_singleline(text, font.clone(), color);
                job.wrap = egui::text::TextWrapping::truncate_at_width(room.max(0.0));
                let galley = ui.painter().layout_job(job);
                let top = middle - galley.size().y / 2.0;
                let end = x + galley.size().x;
                ui.painter().galley(Pos2::new(x, top), galley, color);
                end
            };
            let at = left + CHIP + GAP;
            if let Some(id) = vehicle(row) {
                text(at, id, ids, color);
            }
            let at = at + ids;
            let room = rect.right() - at - if row.track { 0.0 } else { none };
            let end = text(at, row.name.to_string(), room, color);
            if !row.track {
                let weak = if row.compared {
                    color
                } else {
                    ui.visuals().weak_text_color()
                };
                text(end + GAP, NO_TRACK.to_string(), none, weak);
            }
            let response = response.on_hover_text(&row.about);
            if response.clicked() {
                asked = Some(row.log);
            }
        }
    });
    asked
}
