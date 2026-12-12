//! omp's `/tan` tangents (19.5): a card per tangent (`omp.tan.note`; `.active` while the composer
//! talks to it; `.folded` as one line), live at the transcript's end and settled in it. The card
//! is framed with a rail in its state's colour and rings while it holds the composer. Its head
//! points the composer at the tangent (`tan.focus=<id>`) while its tool icons (open, stop, fold)
//! stay clickable over it; a streaming body shows only its last lines, as Tern's window does.

use egui::{CursorIcon, Margin, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};

use super::ctx::Cx;
use super::paint;
use super::render;
use super::snap::SNode;
use super::style::Ink;
use super::transcript::measure_size;

/// Width of the state rail down a card's left edge.
const RAIL: f32 = 3.0;
/// Height of a streaming tangent's window (its last lines).
const WINDOW: f32 = 96.0;
/// The soft fade at the top of a clipped window.
const FADE: f32 = 20.0;

/// Draws the tangent roles; `false` for any other node.
pub fn role_node(cx: &Cx, ui: &mut Ui, n: &SNode) -> bool {
    match n.role() {
        "omp.tan.note" if n.kind == "col" => card(cx, ui, n, false),
        "omp.tan.note.active" => card(cx, ui, n, true),
        "omp.tan.note.folded" => folded(cx, ui, n),
        "omp.tan.note.head" => head(cx, ui, n),
        "omp.tan.note.window" => window(cx, ui, n),
        _ => return false,
    }
    true
}

/// The colour of a tangent's state (`status`): running in the accent, then how it ended.
fn state_color(ink: &Ink, status: Option<&str>) -> egui::Color32 {
    match status {
        Some("done") => ink.p.ok,
        Some("failed") => ink.p.danger,
        Some("stopped") => ink.p.warn,
        _ => ink.p.accent,
    }
}

/// An open card: its head, then the live line or the report and its buttons.
fn card(cx: &Cx, ui: &mut Ui, n: &SNode, active: bool) {
    let ink = cx.ink;
    let bg = paint::reserve(ui.painter());
    let rect = egui::Frame::NONE
        .inner_margin(Margin {
            left: (RAIL + 10.0) as i8,
            right: 10,
            top: 7,
            bottom: 9,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = render::step(n.str("gap"));
            render::children(cx, ui, n);
        })
        .response
        .rect;
    frame(ui, bg, rect, ink, state_color(ink, n.str("status")), active);
}

/// A folded card: one framed line that opens it.
fn folded(cx: &Cx, ui: &mut Ui, n: &SNode) {
    let ink = cx.ink;
    let bg = paint::reserve(ui.painter());
    let rect = egui::Frame::NONE
        .inner_margin(Margin {
            left: (RAIL + 8.0) as i8,
            right: 8,
            top: 4,
            bottom: 4,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            render::plain(cx, ui, n);
        })
        .response
        .rect;
    frame(ui, bg, rect, ink, state_color(ink, n.str("status")), false);
}

/// The head: a click anywhere on it but its tool icons points the composer at the tangent (or
/// back at Main). The click is registered on last frame's rect before the content, so the icons
/// drawn after it take their own clicks.
fn head(cx: &Cx, ui: &mut Ui, n: &SNode) {
    let id = ui.scope_id().with(("tan-head", n.id.as_str()));
    let act = n.click();
    let last = ui.data(|d| d.get_temp::<Rect>(id));
    let hit = act.zip(last).map(|(act, rect)| {
        let resp = ui
            .interact(rect, id.with("click"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let resp = match n.str("title") {
            Some(t) => resp.on_hover_text(super::text::clean(t).into_owned()),
            None => resp,
        };
        (act, resp)
    });
    let rect = ui.scope(|ui| render::layout(cx, ui, n)).response.rect;
    if !ui.is_sizing_pass() {
        ui.data_mut(|d| d.insert_temp(id, rect));
    }
    if let Some((act, resp)) = hit {
        let t = ui
            .ctx()
            .animate_bool_with_time(id.with("hov"), resp.hovered(), 0.1);
        paint::pop(ui.painter(), rect.expand(2.0), 4, cx.ink, t);
        if resp.clicked() {
            cx.click(n, act);
        }
    }
}

/// What a streaming tangent thinks or writes: only its last lines, fading in from above.
fn window(cx: &Cx, ui: &mut Ui, n: &SNode) {
    let w = ui.available_width();
    let draw = |ui: &mut Ui| render::children(cx, ui, n);
    let full = measure_size(ui, w, &draw).y;
    let Some(shift) = render::tail_clamp(full, WINDOW) else {
        draw(ui);
        return;
    };
    let (rect, _) = ui.allocate_exact_size(vec2(w, WINDOW), Sense::hover());
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(("tan-window", n.id.as_str()))
            .max_rect(Rect::from_min_size(
                rect.min - vec2(0.0, shift),
                vec2(w, full + 8.0),
            ))
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    child.set_clip_rect(rect.intersect(ui.clip_rect()));
    child.set_width(w);
    draw(&mut child);
    let fade = Rect::from_min_size(rect.min, vec2(w, FADE.min(rect.height())));
    let card = cx.ink.card();
    crate::deco::fill_vertical(
        ui.painter(),
        &[
            fade.left_top(),
            fade.right_top(),
            fade.right_bottom(),
            fade.left_bottom(),
        ],
        card,
        card.gamma_multiply(0.0),
    );
}

/// Card body, state rail and outline into the `bg` slot; a ring with a glow while the composer
/// talks to the tangent.
fn frame(
    ui: &Ui,
    bg: egui::layers::ShapeIdx,
    rect: Rect,
    ink: &Ink,
    color: egui::Color32,
    active: bool,
) {
    let p = ui.painter();
    let body = egui::Shape::rect_filled(rect, 8.0, crate::theme::mix(ink.card(), color, 0.04));
    let back = if active {
        egui::Shape::Vec(vec![
            crate::deco::glow_shape(rect, 8, color.gamma_multiply(0.35), 14),
            body,
        ])
    } else {
        body
    };
    p.set(bg, back);
    let rail = Rect::from_min_max(
        pos2(rect.left() + 1.0, rect.top() + 6.0),
        pos2(rect.left() + 1.0 + RAIL, rect.bottom() - 6.0),
    );
    p.rect_filled(rail, 1.5, color);
    let stroke = if active {
        Stroke::new(1.5, color)
    } else {
        Stroke::new(1.0, crate::theme::mix(ink.line(), color, 0.35))
    };
    p.rect_stroke(rect, 8.0, stroke, StrokeKind::Inside);
}
