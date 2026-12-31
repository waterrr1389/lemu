//! The picture a machine shows.

use super::{widgets::*, *};
use image::{Frame, RgbaImage};
use lemu::Screen;

#[derive(Default)]
pub struct ScreenView {
    /// Whether anybody has drawn on it or asked for it. Most programs for a
    /// machine with a screen never use it.
    used: bool,
    size: Option<(u32, u32)>,
    /// What the image was made from: the state and the enlargement.
    shown: Option<((u64, u64), u32)>,
    image: Option<Arc<RenderImage>>,
    /// Room for the picture in device pixels, measured while painting.
    room: Rc<Cell<(f32, f32)>>,
}

impl ScreenView {
    pub fn is_present(&self) -> bool {
        self.size.is_some()
    }

    pub fn is_used(&self) -> bool {
        self.is_present() && self.used
    }

    pub fn ask_for(&mut self) {
        self.used = true;
    }

    /// Takes over the picture of `machine`, unless `key` says that it is the one
    /// shown. True if there is one worth showing.
    pub fn update<C: Shown>(
        &mut self,
        key: (u64, u64),
        machine: &C,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let scale = self.scale();
        if self.shown == Some((key, scale)) {
            return self.is_used();
        }
        self.shown = Some((key, scale));
        let screen = machine.screen();
        self.size = screen.as_ref().map(|s| (s.width, s.height));
        self.used |= screen
            .as_ref()
            .is_some_and(|s| s.pixels.iter().any(|&pixel| pixel != 0));
        let new = screen.and_then(|screen| enlarge(&screen, scale));
        if let Some(old) = std::mem::replace(&mut self.image, new) {
            // The picture may be in the window of the panel, not in this one.
            cx.drop_image(old, Some(window));
        }
        self.is_used()
    }

    /// Whole pixels stay sharp, so the picture grows by whole factors only.
    fn scale(&self) -> u32 {
        let (Some((width, height)), (room_x, room_y)) = (self.size, self.room.get()) else {
            return 1;
        };
        let fits = (room_x / width as f32).min(room_y / height as f32);
        (fits as u32).clamp(1, 8)
    }
}

fn enlarge(screen: &Screen, scale: u32) -> Option<Arc<RenderImage>> {
    let row_len = (screen.width * scale * 4) as usize;
    let mut data = Vec::with_capacity(row_len * (screen.height * scale) as usize);
    for line in screen.pixels.chunks_exact(screen.width as usize) {
        let start = data.len();
        for pixel in line {
            let [b, g, r, _] = pixel.to_le_bytes();
            for _ in 0..scale {
                data.extend([b, g, r, 0xff]);
            }
        }
        for _ in 1..scale {
            data.extend_from_within(start..start + row_len);
        }
    }
    let image = RgbaImage::from_raw(screen.width * scale, screen.height * scale, data)?;
    Some(Arc::new(RenderImage::new(vec![Frame::new(image)])))
}

impl<C: Shown> Studio<C> {
    pub(super) fn screen_panel(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let panel = column()
            .id("screen")
            .debug_selector(|| "screen".into())
            .flex_1()
            .min_h_0();
        let Some(w) = &self.workspace else {
            return panel;
        };
        let image = w.screen.image.clone();
        let (room, size) = (w.screen.room.clone(), w.screen.size.unwrap_or((1, 1)));
        let factor = w.screen.scale() as f32;
        let studio = cx.weak_entity();
        let picture = canvas(
            move |area, window, cx| {
                let scale = window.scale_factor();
                let now = (
                    f32::from(area.size.width) * scale,
                    f32::from(area.size.height) * scale,
                );
                if room.replace(now) != now {
                    // The picture may fit in another size now.
                    let studio = studio.clone();
                    cx.defer(move |cx| {
                        studio.update(cx, |_, cx| cx.notify()).ok();
                    });
                }
            },
            move |area, (), window, _| {
                let Some(image) = image else { return };
                let scale = window.scale_factor();
                // A screen larger than the room is shrunk to it.
                let whole = (
                    size.0 as f32 * factor / scale,
                    size.1 as f32 * factor / scale,
                );
                let shrink = (f32::from(area.size.width) / whole.0)
                    .min(f32::from(area.size.height) / whole.1)
                    .min(1.);
                let extent = gpui::size(px(whole.0 * shrink), px(whole.1 * shrink));
                let corner = area.center() - point(extent.width / 2., extent.height / 2.);
                let snap = |v: Pixels| px((f32::from(v) * scale).round() / scale);
                let bounds = Bounds::new(point(snap(corner.x), snap(corner.y)), extent);
                window
                    .paint_image(bounds, bounds, Corners::default(), image, 0, false)
                    .ok();
            },
        )
        .size_full();
        panel
            .on_click(cx.listener(|this, _, _, cx| {
                let past = this.workspace.as_ref().is_some_and(Workspace::is_past);
                if past || this.can(Action::TypeToScreen) {
                    this.typing = Typing::Screen;
                    cx.notify();
                }
            }))
            .child(div().flex_1().min_h_0().p_2().child(picture))
    }

    /// Who has the keyboard, and the size of the screen, the most important
    /// first.
    pub(super) fn screen_hint(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let Some(w) = &self.workspace else {
            return vec![];
        };
        let size = w.screen.size.unwrap_or((1, 1));
        let mut hint = if !w.frame.state.has_keyboard() {
            vec![]
        } else if w.is_past() {
            self.past_choices(Typing::Screen, cx)
        } else if self.typing == Typing::Screen {
            vec![
                row()
                    .gap_2()
                    .child(key_hint(actions::pretty("shift-escape")))
                    .child(text("to take it back", FAINT)),
                text("The machine has the keyboard", ACCENT),
            ]
        } else {
            vec![
                row()
                    .gap_2()
                    .child(text("Click, or", FAINT))
                    .child(key_hint(actions::shortcut(Action::TypeToScreen)))
                    .child(text("to use its keyboard", FAINT)),
            ]
        };
        hint.push(text(format!("{} × {}", size.0, size.1), FAINT));
        hint
    }
}
