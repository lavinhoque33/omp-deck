//! The picture of a page and the user's hands on it: pointer, wheel, keys and input methods go to
//! the page in its own pixels.

use std::{ops::Range, sync::Arc};

use desktop::browser::{
    BrowserAct, BrowserButton, BrowserFrame, BrowserGo, BrowserList, BrowserOption, BrowserStep,
    MouseAction,
};
use gpui::{prelude::*, *};

use super::keys::{self, Press};
use crate::{
    Deck,
    chrome::{ink as rgb, *},
};

/// What a line of the wheel scrolls, in the page's pixels.
const LINE_STEP: f32 = 40.;

pub(super) struct Page {
    deck: WeakEntity<Deck>,
    pub(super) focus: FocusHandle,
    /// Which page the picture is of.
    turn: u64,
    /// In the page's own pixels.
    size: Size<f32>,
    /// The page takes input: it is there and asks nothing.
    open: bool,
    image: Option<Arc<RenderImage>>,
    /// The newest picture, while an earlier one is decoded.
    waiting: Option<String>,
    decoding: Option<Task<()>>,
    /// Where the picture is on the window.
    at: Bounds<Pixels>,
    /// The open list of one of its fields, which its picture lacks.
    list: Option<BrowserList>,
    scroll: ScrollHandle,
    pressed: Option<BrowserButton>,
    /// The last press: where text goes, as far as anyone here knows.
    caret: Point<Pixels>,
    composing: Option<String>,
}

impl Page {
    pub(super) fn new(deck: WeakEntity<Deck>, cx: &mut Context<Self>) -> Self {
        cx.on_release(|p, cx| p.drop_picture(cx)).detach();
        Self {
            deck,
            focus: cx.focus_handle(),
            turn: 0,
            size: Size::default(),
            open: false,
            image: None,
            waiting: None,
            decoding: None,
            at: Bounds::default(),
            list: None,
            scroll: ScrollHandle::new(),
            pressed: None,
            caret: Point::default(),
            composing: None,
        }
    }

    pub(super) fn blank(&self) -> bool {
        self.image.is_none()
    }

    pub(super) fn show(
        &mut self,
        turn: u64,
        frame: Option<&BrowserFrame>,
        picture: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.turn != turn {
            self.turn = turn;
            self.waiting = None;
            self.decoding = None;
            self.pressed = None;
            self.drop_picture(cx);
        }
        self.open = frame.is_some_and(|f| f.dialog.is_none());
        let list = frame.and_then(|f| f.list.as_ref());
        if self.list.as_ref() != list {
            self.list = list.cloned();
            let chosen = rows(list).position(|r| matches!(r, Row::Option(o) if o.selected));
            self.scroll.scroll_to_item(chosen.unwrap_or(0));
        }
        if let Some(frame) = frame {
            self.size = size(frame.width, frame.height);
        }
        if picture.is_some() {
            self.waiting = picture;
            self.decode(cx);
        }
    }

    /// One at a time, the newest next.
    fn decode(&mut self, cx: &mut Context<Self>) {
        if self.decoding.is_some() {
            return;
        }
        let Some(base64) = self.waiting.take() else {
            return;
        };
        self.decoding = Some(cx.spawn(async move |this, cx| {
            let image = cx
                .background_executor()
                .spawn(async move { crate::preview::jpeg(&base64) })
                .await;
            let _ = this.update(cx, |p, cx| {
                p.decoding = None;
                if let Ok(image) = image {
                    p.drop_picture(cx);
                    p.image = Some(image);
                    cx.notify();
                }
                p.decode(cx);
            });
        }));
    }

    fn drop_picture(&mut self, cx: &mut App) {
        if let Some(image) = self.image.take() {
            cx.drop_image(image, None);
        }
    }

    /// Fits the page into `bounds`, never larger than it is.
    fn place(&mut self, bounds: Bounds<Pixels>) -> Bounds<Pixels> {
        if (self.size.width <= 0. || self.size.height <= 0.)
            && let Some(image) = &self.image
        {
            let picture = image.size(0);
            self.size = size(picture.width.0 as f32, picture.height.0 as f32);
        }
        self.at = fit(self.size, bounds);
        self.at
    }

    /// The page's open list, under its field.
    fn choices(&self, list: &BrowserList, cx: &Context<Self>) -> impl IntoElement + use<> {
        let scale = f32::from(self.at.size.width) / self.size.width.max(1.);
        let below = point(px(list.x * scale), px((list.y + list.height) * scale));
        let mut menu = panel()
            .id("browser-list")
            .occlude()
            .p_1()
            .gap(px(1.))
            .min_w(px((list.width * scale).max(120.)))
            .max_w(px(420.))
            .max_h(px(300.))
            .shadow_lg()
            // A press on the page closes the list there.
            .on_mouse_down_out(cx.listener(|p, e: &MouseDownEvent, _, cx| {
                if !p.at.contains(&e.position) {
                    p.input(vec![keys::escape()], cx);
                }
            }));
        if list.options.is_empty() {
            menu = menu.child(
                label("This picker can't be shown here. Type the value, or press Escape.")
                    .p_1()
                    .whitespace_normal(),
            );
        }
        for row in rows(Some(list)) {
            menu = menu.child(match row {
                Row::Group(name) => label(name.to_owned())
                    .flex_shrink_0()
                    .px_2()
                    .pt(px(4.))
                    .truncate()
                    .into_any_element(),
                Row::Option(o) => {
                    let n = o.n;
                    div()
                        .id(("browser-option", n as usize))
                        .relative()
                        .flex_shrink_0()
                        .px_2()
                        .py(px(3.))
                        .rounded_md()
                        .when(!o.group.is_empty(), |r| r.pl_4())
                        .when(o.selected, chosen_row)
                        .when(o.disabled, |r| r.opacity(0.45))
                        .when(!o.disabled, |r| {
                            r.cursor_pointer()
                                .when(!o.selected, |r| r.hover(|s| s.bg(hover_wash())))
                                .on_click(cx.listener(move |p, _, _, cx| {
                                    p.act(BrowserAct::Choose { n }, cx);
                                }))
                        })
                        .child(div().min_h(px(18.)).truncate().child(o.text.clone()))
                        .into_any_element()
                }
            });
        }
        deferred(
            anchored()
                .position(self.at.origin + below)
                .snap_to_window_with_margin(px(8.))
                .child(crate::scrollbar::vertical(menu).track_scroll(&self.scroll)),
        )
        .with_priority(2)
    }

    fn act(&self, act: BrowserAct, cx: &mut App) {
        let _ = self.deck.update(cx, |d, _| d.desktop.browser_act(act));
    }

    fn input(&self, steps: Vec<BrowserStep>, cx: &mut App) {
        self.act(BrowserAct::Input { steps }, cx);
    }

    fn mouse(
        &self,
        action: MouseAction,
        button: Option<BrowserButton>,
        clicks: Option<u32>,
        position: Point<Pixels>,
        mods: &Modifiers,
    ) -> BrowserStep {
        let at = inside(self.size, self.at, position);
        BrowserStep::Mouse {
            action,
            x: at.x,
            y: at.y,
            button,
            clicks,
            mods: keys::mods(mods),
        }
    }

    fn down(&mut self, e: &MouseDownEvent, hitbox: HitboxId, w: &mut Window, cx: &mut App) {
        let button = match e.button {
            MouseButton::Left => BrowserButton::Left,
            MouseButton::Middle => BrowserButton::Middle,
            MouseButton::Right => BrowserButton::Right,
            MouseButton::Navigate(way) => {
                let go = match way {
                    NavigationDirection::Back => BrowserGo::Back,
                    NavigationDirection::Forward => BrowserGo::Forward,
                };
                return self.act(BrowserAct::Go { go }, cx);
            }
        };
        self.focus.focus(w, cx);
        // Don't let a focusable ancestor take the same press.
        w.prevent_default();
        self.caret = e.position;
        if !self.open || self.pressed.is_some() {
            return;
        }
        // Moves and the release belong to this press wherever the pointer goes.
        w.capture_pointer(hitbox);
        self.pressed = Some(button);
        let steps = vec![
            self.mouse(MouseAction::Move, None, None, e.position, &e.modifiers),
            self.mouse(
                MouseAction::Down,
                Some(button),
                Some(e.click_count as u32),
                e.position,
                &e.modifiers,
            ),
        ];
        self.input(steps, cx);
    }

    fn release(&mut self, position: Point<Pixels>, clicks: usize, mods: &Modifiers, cx: &mut App) {
        if let Some(button) = self.pressed.take() {
            let up = self.mouse(
                MouseAction::Up,
                Some(button),
                Some(clicks as u32),
                position,
                mods,
            );
            self.input(vec![up], cx);
        }
    }

    fn moved(&mut self, e: &MouseMoveEvent, over: bool, w: &Window, cx: &mut App) {
        if self.pressed.is_some() && e.pressed_button.is_none() {
            // Released where nobody told us.
            return self.release(e.position, 1, &e.modifiers, cx);
        }
        // The agent's pointer is left alone until the user takes the page.
        if self.pressed.is_some()
            || self.open && over && e.pressed_button.is_none() && self.focus.is_focused(w)
        {
            let step = self.mouse(MouseAction::Move, None, None, e.position, &e.modifiers);
            self.input(vec![step], cx);
        }
    }

    fn wheel(&mut self, e: &ScrollEvent, cx: &mut App) {
        if !self.open || self.at.size.width <= px(0.) {
            return;
        }
        let (dx, dy) = match e.delta {
            ScrollDelta::Lines(d) => (d.x * LINE_STEP, d.y * LINE_STEP),
            ScrollDelta::Pixels(d) => {
                let scale = self.size.width / f32::from(self.at.size.width);
                (f32::from(d.x) * scale, f32::from(d.y) * scale)
            }
        };
        // A wheel set to turn pages reports an absurd number of lines.
        let (dx, dy) = (
            (-dx).clamp(-self.size.width, self.size.width),
            (-dy).clamp(-self.size.height, self.size.height),
        );
        if dx == 0. && dy == 0. {
            return;
        }
        let at = inside(self.size, self.at, e.position);
        let step = BrowserStep::Wheel {
            x: at.x,
            y: at.y,
            dx,
            dy,
            mods: keys::mods(&e.modifiers),
        };
        self.input(vec![step], cx);
    }

    fn key(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let Some(press) = keys::press(e, w.modifiers().shift) else {
            return;
        };
        w.prevent_default();
        cx.stop_propagation();
        // A finished compose sequence arrives as a key: its preedit is over.
        if e.keystroke.key_char.is_some() && self.composing.take().is_some() {
            cx.notify();
        }
        match press {
            Press::Address => {
                let _ = self.deck.update(cx, |d, cx| d.focus_address(w, cx));
            }
            _ if !self.open => {}
            Press::Go(go) => self.act(BrowserAct::Go { go }, cx),
            Press::Copy { cut } => self.act(BrowserAct::Copy { cut }, cx),
            Press::Paste => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    self.input(vec![BrowserStep::Text { text }], cx);
                }
            }
            Press::Step(step) => self.input(vec![step], cx),
        }
    }

    fn paint(this: &Entity<Self>, hitbox: &Hitbox, window: &mut Window, cx: &mut App) {
        let page = this.read(cx);
        let (at, focus) = (page.at, page.focus.clone());
        let Some(image) = page.image.clone() else {
            return;
        };
        let _ = window.paint_image(at, at, Corners::default(), image, 0, false);
        let line = if focus.is_focused(window) { BLUE } else { LINE };
        window.paint_quad(outline(at, rgb(line), BorderStyle::Solid));
        window.handle_input(&focus, ElementInputHandler::new(at, this.clone()), cx);

        let (page, hit) = (this.clone(), hitbox.clone());
        window.on_mouse_event(move |e: &MouseDownEvent, phase, w, cx| {
            if phase == DispatchPhase::Bubble && hit.is_hovered(w) {
                page.update(cx, |p, cx| p.down(e, hit.id, w, cx));
            }
        });
        let page = this.clone();
        window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
            if phase == DispatchPhase::Bubble {
                page.update(cx, |p, cx| {
                    p.release(e.position, e.click_count, &e.modifiers, cx);
                });
            }
        });
        let (page, hit) = (this.clone(), hitbox.clone());
        window.on_mouse_event(move |e: &MouseMoveEvent, phase, w, cx| {
            if phase == DispatchPhase::Bubble {
                let over = hit.is_hovered(w);
                page.update(cx, |p, cx| p.moved(e, over, w, cx));
            }
        });
        let (page, hit) = (this.clone(), hitbox.clone());
        window.on_mouse_event(move |e: &ScrollEvent, phase, w, cx| {
            if phase == DispatchPhase::Bubble && hit.should_handle_scroll(w) {
                cx.stop_propagation();
                page.update(cx, |p, cx| p.wheel(e, cx));
            }
        });
    }
}

enum Row<'a> {
    Group(&'a str),
    Option(&'a BrowserOption),
}

/// A list's lines: its options, each group's after its name.
fn rows(list: Option<&BrowserList>) -> impl Iterator<Item = Row<'_>> {
    let mut group = "";
    list.into_iter()
        .flat_map(|l| &l.options)
        .flat_map(move |o| {
            let named = (o.group != group && !o.group.is_empty()).then_some(Row::Group(&o.group));
            group = &o.group;
            named.into_iter().chain([Row::Option(o)])
        })
}

/// Where a page of `page` pixels goes: at the top, in the middle.
fn fit(page: Size<f32>, into: Bounds<Pixels>) -> Bounds<Pixels> {
    if page.width <= 0. || page.height <= 0. {
        return Bounds::new(into.origin, Size::default());
    }
    let (width, height) = (f32::from(into.size.width), f32::from(into.size.height));
    let scale = (width / page.width).min(height / page.height).clamp(0., 1.);
    let shown = size(px(page.width * scale), px(page.height * scale));
    let left = into.left() + (into.size.width - shown.width) / 2.;
    Bounds::new(point(left, into.top()), shown)
}

/// `position` in the page's pixels; the nearest one when it is beside the picture.
fn inside(page: Size<f32>, at: Bounds<Pixels>, position: Point<Pixels>) -> Point<f32> {
    let along = |offset: Pixels, shown: Pixels, whole: f32| {
        if shown <= px(0.) {
            return 0.;
        }
        (offset / shown * whole).clamp(0., (whole - 1.).max(0.))
    };
    let offset = position - at.origin;
    point(
        along(offset.x, at.size.width, page.width),
        along(offset.y, at.size.height, page.height),
    )
}

/// Input methods and text that arrives without a key.
impl EntityInputHandler for Page {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        // The page's text is not known here.
        None
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self
            .composing
            .as_ref()
            .map_or(0, |t| t.encode_utf16().count());
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.composing.as_ref().map(|t| 0..t.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self.composing.take().is_some() {
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.composing.take().is_some() {
            cx.notify();
        }
        if self.open && !text.is_empty() && !text.chars().any(|c| c.is_ascii_control()) {
            self.input(vec![BrowserStep::Text { text: text.into() }], cx);
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composing = (!text.is_empty()).then(|| text.to_owned());
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(Bounds::new(self.caret, size(px(1.), px(20.))))
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }

    fn accepts_text_input(&self, _: &mut Window, _: &mut Context<Self>) -> bool {
        self.open
    }
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (placed, painted) = (cx.entity(), cx.entity());
        div()
            .id("browser-page")
            .relative()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let at = placed.update(cx, |p, _| p.place(bounds));
                        window.insert_hitbox(at, HitboxBehavior::Normal)
                    },
                    move |_, hitbox, window, cx| Self::paint(&painted, &hitbox, window, cx),
                )
                .absolute()
                .inset_0(),
            )
            .children(
                self.list
                    .as_ref()
                    .filter(|_| self.open && !self.blank())
                    .map(|list| self.choices(list, cx)),
            )
            .when_some(self.composing.clone(), |page, text| {
                page.child(
                    row()
                        .absolute()
                        .left_2()
                        .bottom_2()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .border_1()
                        .border_color(rgb(BLUE))
                        .bg(rgb(PANEL))
                        .child(text),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{Row, fit, inside, rows};
    use desktop::browser::{BrowserList, BrowserOption};
    use gpui::{Bounds, Size, point, px, size};

    #[test]
    fn a_group_is_named_once_before_its_options() {
        let option = |n, group: &str| BrowserOption {
            n,
            group: group.into(),
            ..Default::default()
        };
        let list = BrowserList {
            options: vec![option(0, ""), option(1, "A"), option(2, "A"), option(3, "")],
            ..Default::default()
        };
        let lines: Vec<String> = rows(Some(&list))
            .map(|r| match r {
                Row::Group(name) => name.to_owned(),
                Row::Option(o) => o.n.to_string(),
            })
            .collect();
        assert_eq!(lines, ["0", "A", "1", "2", "3"]);
    }

    #[test]
    fn a_page_is_shrunk_to_fit_and_never_enlarged() {
        let into = Bounds::new(point(px(10.), px(20.)), size(px(640.), px(900.)));
        let at = fit(size(1280., 800.), into);
        assert_eq!(at.origin, point(px(10.), px(20.)));
        assert_eq!(at.size, size(px(640.), px(400.)));
        let small = fit(size(320., 200.), into);
        assert_eq!(small.origin, point(px(170.), px(20.)));
        assert_eq!(small.size, size(px(320.), px(200.)));
        assert_eq!(fit(Size::default(), into).size, Size::default());
    }

    #[test]
    fn positions_are_the_pages_own_and_stay_in_it() {
        let page = size(1280., 800.);
        let at = Bounds::new(point(px(10.), px(20.)), size(px(640.), px(400.)));
        let of = |x, y| inside(page, at, point(px(x), px(y)));
        assert_eq!(of(10., 20.), point(0., 0.));
        assert_eq!(of(330., 220.), point(640., 400.));
        assert_eq!(of(-50., 1000.), point(0., 799.));
        assert_eq!(
            inside(page, Bounds::default(), point(px(5.), px(5.))),
            point(0., 0.)
        );
    }
}
