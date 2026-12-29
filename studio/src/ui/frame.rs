//! Window frame drawn by the application where the desktop leaves it to us.
//! The toolbar then doubles as the title bar.

use super::theme::{BORDER, rgb};
use gpui::{prelude::*, *};
use std::{cell::Cell, rc::Rc};

/// Transparent margin that holds the shadow.
const MARGIN: Pixels = px(20.);
/// How far beyond the visible edge the window can be taken to resize it. The
/// rest of the margin lets the pointer through to what is behind.
const GRIP: Pixels = px(8.);
/// How far gpui blurs a shadow, as a multiple of its radius. The shadow fades
/// out before the margin ends: cut off at the edge of the window, it shows as
/// a ring around it.
const BLUR_REACH: f32 = 3.;
pub const RADIUS: Pixels = px(9.);

/// Whether the application draws its own title bar here.
pub fn is_ours(window: &Window) -> bool {
    matches!(window.window_decorations(), Decorations::Client { .. })
}

/// Which corners are free: a tiled or maximised window has square ones.
pub fn rounded_corners(window: &Window) -> (bool, bool) {
    match window.window_decorations() {
        Decorations::Client { tiling } => (
            !(tiling.top || tiling.left || tiling.right),
            !(tiling.bottom || tiling.left || tiling.right),
        ),
        Decorations::Server => (false, false),
    }
}

/// Where content begins in the window.
pub fn content_origin(window: &Window) -> Point<Pixels> {
    match window.window_decorations() {
        Decorations::Client { tiling } => point(
            if tiling.left { px(0.) } else { MARGIN },
            if tiling.top { px(0.) } else { MARGIN },
        ),
        Decorations::Server => Point::default(),
    }
}

/// The room for content: the window without the margin around a frame of ours.
pub fn content_size(window: &Window) -> Size<Pixels> {
    let mut size = window.viewport_size();
    if let Decorations::Client { tiling } = window.window_decorations() {
        let edges = |a: bool, b: bool| f32::from(u8::from(!a) + u8::from(!b));
        size.width -= MARGIN * edges(tiling.left, tiling.right);
        size.height -= MARGIN * edges(tiling.top, tiling.bottom);
    }
    size
}

/// Where content is in the window: all of it but the margin.
pub fn content_bounds(window: &Window) -> Bounds<Pixels> {
    Bounds::new(content_origin(window), content_size(window))
}

/// What part of a window takes the pointer: its content, and a grip around
/// it where there is a margin. The desktop is told of a change only once it
/// has held for a frame, so not while a resize changes it with every frame:
/// gpui commits the window when it is told.
#[derive(Default)]
pub struct Reach {
    told: Cell<Option<Bounds<Pixels>>>,
    seen: Cell<Option<Bounds<Pixels>>>,
}

#[derive(Debug, PartialEq)]
enum Settle {
    Keep,
    Tell(Bounds<Pixels>),
    /// Look again in the next frame.
    Wait,
}

impl Reach {
    /// The desktop draws the frame now, so all of the window takes the pointer.
    fn forget(&self, window: &Window) {
        self.seen.set(None);
        if self.told.take().is_some() {
            window.set_input_region(None);
        }
    }

    fn settle(&self, now: Bounds<Pixels>) -> Settle {
        let seen = self.seen.replace(Some(now));
        if self.told.get() == Some(now) {
            Settle::Keep
        } else if seen == Some(now) {
            self.told.set(Some(now));
            Settle::Tell(now)
        } else {
            Settle::Wait
        }
    }
}

pub fn frame(content: Div, window: &mut Window, reach: &Rc<Reach>) -> Div {
    let Decorations::Client { tiling } = window.window_decorations() else {
        reach.forget(window);
        return div().size_full().child(content);
    };
    window.set_client_inset(MARGIN);
    let (top, bottom) = rounded_corners(window);
    let radius = |rounded: bool| if rounded { RADIUS } else { px(0.) };
    window.set_client_corner_radii(Corners {
        top_left: radius(top),
        top_right: radius(top),
        bottom_right: radius(bottom),
        bottom_left: radius(bottom),
    });
    let content = content
        .border_color(rgb(BORDER))
        .when(!tiling.top, |s| s.border_t_1())
        .when(!tiling.bottom, |s| s.border_b_1())
        .when(!tiling.left, |s| s.border_l_1())
        .when(!tiling.right, |s| s.border_r_1())
        .when(top, |s| s.rounded_t(RADIUS))
        .when(bottom, |s| s.rounded_b(RADIUS))
        .when(!tiling.is_tiled(), |s| {
            // Faint and a little below, as the desktops draw theirs.
            let (down, near) = (px(2.), px(1.));
            let wide = BoxShadow::new(px(0.), down, hsla(0., 0., 0., 0.18));
            let close = BoxShadow::new(px(0.), near, hsla(0., 0., 0., 0.12));
            s.shadow(vec![
                wide.blur_radius((MARGIN - down) / BLUR_REACH),
                close.blur_radius(px(1.5)),
            ])
        })
        .on_mouse_move(|_, _, cx| cx.stop_propagation())
        .cursor(CursorStyle::Arrow);
    let reach = reach.clone();
    div()
        .size_full()
        .when(!tiling.top, |s| s.pt(MARGIN))
        .when(!tiling.bottom, |s| s.pb(MARGIN))
        .when(!tiling.left, |s| s.pl(MARGIN))
        .when(!tiling.right, |s| s.pr(MARGIN))
        .child(
            // A hitbox for each grip: the pointer finds its cursor as it
            // moves, and one cursor chosen while painting would lag a frame.
            canvas(
                move |_, window, _| {
                    let grips = grips(content_bounds(window), tiling).into_iter();
                    let mut hitbox = |area| window.insert_hitbox(area, HitboxBehavior::Normal);
                    grips
                        .map(|(area, edge)| (hitbox(area), edge))
                        .collect::<Vec<_>>()
                },
                move |_, grips, window, _| {
                    for (hitbox, edge) in grips {
                        window.set_cursor_style(cursor(edge), &hitbox);
                    }
                    match reach.settle(grip(content_bounds(window), tiling)) {
                        Settle::Tell(area) => window.set_input_region(Some(&[area])),
                        Settle::Wait => window.request_animation_frame(),
                        Settle::Keep => {}
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
        .on_mouse_down(MouseButton::Left, move |event, window, _| {
            if let Some(edge) = edge(event.position, content_bounds(window), tiling) {
                window.start_window_resize(edge);
            }
        })
        .child(content)
}

/// The content and the grip around it, on the sides that have a margin.
fn grip(content: Bounds<Pixels>, tiling: Tiling) -> Bounds<Pixels> {
    let side = |tiled: bool| if tiled { px(0.) } else { GRIP };
    content.extend(Edges {
        top: side(tiling.top),
        right: side(tiling.right),
        bottom: side(tiling.bottom),
        left: side(tiling.left),
    })
}

/// The grips that resize the window, just outside the content on the sides
/// that have a margin, and the edge each takes. A corner reaches along both
/// of its edges as far again as the grip is wide.
fn grips(content: Bounds<Pixels>, tiling: Tiling) -> Vec<(Bounds<Pixels>, ResizeEdge)> {
    use ResizeEdge::*;
    let (g, c) = (GRIP, GRIP * 2.);
    // How far a grip reaches past a side: nowhere past a tiled one.
    let past = |tiled: bool| if tiled { px(0.) } else { g };
    let (gl, gr) = (past(tiling.left), past(tiling.right));
    let (l, r, t, b) = (
        content.left(),
        content.right(),
        content.top(),
        content.bottom(),
    );
    // A corner only where both of its sides are free.
    let corner = |free: bool, both: ResizeEdge, one: ResizeEdge| if free { both } else { one };
    let mut grips = Vec::new();
    let mut add = |(x0, x1): (Pixels, Pixels), (y0, y1): (Pixels, Pixels), edge| {
        if x0 < x1 && y0 < y1 {
            grips.push((Bounds::from_corners(point(x0, y0), point(x1, y1)), edge));
        }
    };
    for (free, y, near, far, middle) in [
        (!tiling.top, (t - g, t), TopLeft, TopRight, Top),
        (!tiling.bottom, (b, b + g), BottomLeft, BottomRight, Bottom),
    ] {
        if free {
            add((l - gl, l + c), y, corner(!tiling.left, near, middle));
            add((l + c, r - c), y, middle);
            add((r - c, r + gr), y, corner(!tiling.right, far, middle));
        }
    }
    for (free, x, near, far, middle) in [
        (!tiling.left, (l - g, l), TopLeft, BottomLeft, Left),
        (!tiling.right, (r, r + g), TopRight, BottomRight, Right),
    ] {
        if free {
            add(x, (t, t + c), corner(!tiling.top, near, middle));
            add(x, (t + c, b - c), middle);
            add(x, (b - c, b), corner(!tiling.bottom, far, middle));
        }
    }
    grips
}

/// The edge that a press at `at` takes to resize the window.
fn edge(at: Point<Pixels>, content: Bounds<Pixels>, tiling: Tiling) -> Option<ResizeEdge> {
    let mut grips = grips(content, tiling).into_iter();
    grips
        .find(|(area, _)| area.contains(&at))
        .map(|(_, edge)| edge)
}

fn cursor(edge: ResizeEdge) -> CursorStyle {
    match edge {
        ResizeEdge::Top | ResizeEdge::Bottom => CursorStyle::ResizeUpDown,
        ResizeEdge::Left | ResizeEdge::Right => CursorStyle::ResizeLeftRight,
        ResizeEdge::TopLeft | ResizeEdge::BottomRight => CursorStyle::ResizeUpLeftDownRight,
        ResizeEdge::TopRight | ResizeEdge::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
    }
}

#[cfg(test)]
mod tests {
    use super::{GRIP, Reach, Settle, edge, grip, grips};
    use gpui::{Bounds, Pixels, ResizeEdge, Tiling, point, px, size};

    fn content() -> Bounds<Pixels> {
        Bounds::new(point(px(20.), px(20.)), size(px(400.), px(300.)))
    }

    #[test]
    fn only_a_grip_beside_the_content_resizes() {
        let at = |x: f32, y: f32| edge(point(px(x), px(y)), content(), Tiling::default());
        // On the content, and in the margin beyond the grip: nothing.
        assert_eq!(at(200., 100.), None);
        assert_eq!(at(20., 100.), None);
        assert_eq!(at(11., 100.), None);
        assert_eq!(at(200., 330.), None);
        // In the grip: the side, and the corner near a corner.
        assert_eq!(at(13., 100.), Some(ResizeEdge::Left));
        assert_eq!(at(419.5, 100.), None);
        assert_eq!(at(421., 100.), Some(ResizeEdge::Right));
        assert_eq!(at(200., 15.), Some(ResizeEdge::Top));
        assert_eq!(at(200., 325.), Some(ResizeEdge::Bottom));
        assert_eq!(at(15., 30.), Some(ResizeEdge::TopLeft));
        assert_eq!(at(30., 15.), Some(ResizeEdge::TopLeft));
        assert_eq!(at(425., 315.), Some(ResizeEdge::BottomRight));
        assert_eq!(at(15., 60.), Some(ResizeEdge::Left));
    }

    #[test]
    fn the_grip_is_only_where_there_is_a_margin() {
        let left = Tiling {
            left: true,
            ..Tiling::default()
        };
        let area = grip(content(), left);
        assert_eq!(area.left(), content().left());
        assert_eq!(area.right(), content().right() + GRIP);
        assert_eq!(area.top(), content().top() - GRIP);
        // Tiled at the left, the grips there are plain edges, and all of them
        // lie in the part of the window that takes the pointer.
        let at = |x: f32, y: f32| edge(point(px(x), px(y)), content(), left);
        assert_eq!(at(13., 100.), None);
        assert_eq!(at(25., 15.), Some(ResizeEdge::Top));
        assert_eq!(at(425., 15.), Some(ResizeEdge::TopRight));
        for (piece, _) in grips(content(), left) {
            assert!(area.contains(&piece.origin));
            assert!(piece.right() <= area.right() && piece.bottom() <= area.bottom());
        }
    }

    #[test]
    fn the_desktop_hears_of_a_part_that_holds_for_a_frame() {
        let reach = Reach::default();
        let (a, b) = (content(), content().dilate(px(1.)));
        assert_eq!(reach.settle(a), Settle::Wait);
        assert_eq!(reach.settle(a), Settle::Tell(a));
        assert_eq!(reach.settle(a), Settle::Keep);
        // While the window is resized, nothing is told.
        assert_eq!(reach.settle(b), Settle::Wait);
        assert_eq!(reach.settle(a.dilate(px(2.))), Settle::Wait);
        assert_eq!(reach.settle(b), Settle::Wait);
        assert_eq!(reach.settle(b), Settle::Tell(b));
        // Back to what was told before.
        assert_eq!(reach.settle(a), Settle::Wait);
        assert_eq!(reach.settle(a), Settle::Tell(a));
    }
}
