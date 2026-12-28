//! Window frame drawn by the application where the desktop leaves it to us.
//! The toolbar then doubles as the title bar.

use super::theme::{BORDER, rgb};
use gpui::{prelude::*, *};

/// Transparent margin that holds the shadow and the resize handles.
const MARGIN: Pixels = px(20.);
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

pub fn frame(content: Div, window: &mut Window) -> Div {
    let Decorations::Client { tiling } = window.window_decorations() else {
        return div().size_full().child(content);
    };
    window.set_client_inset(MARGIN);
    let (top, bottom) = rounded_corners(window);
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
    div()
        .size_full()
        .when(!tiling.top, |s| s.pt(MARGIN))
        .when(!tiling.bottom, |s| s.pb(MARGIN))
        .when(!tiling.left, |s| s.pl(MARGIN))
        .when(!tiling.right, |s| s.pr(MARGIN))
        .child(
            canvas(
                |area, window, _| window.insert_hitbox(area, HitboxBehavior::Normal),
                |area, hitbox, window, _| {
                    if let Some(edge) = edge(window.mouse_position(), area) {
                        window.set_cursor_style(cursor(edge), &hitbox);
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
        .on_mouse_move(|_, window, _| window.refresh())
        .on_mouse_down(MouseButton::Left, |event, window, _| {
            let area = Bounds::new(Point::default(), window.viewport_size());
            if let Some(edge) = edge(event.position, area) {
                window.start_window_resize(edge);
            }
        })
        .child(content)
}

fn edge(at: Point<Pixels>, area: Bounds<Pixels>) -> Option<ResizeEdge> {
    // Corners reach a little further along the edges than the margin is wide.
    let corner = MARGIN * 2.;
    let (left, right) = (at.x - area.left(), area.right() - at.x);
    let (top, bottom) = (at.y - area.top(), area.bottom() - at.y);
    if left.min(right).min(top).min(bottom) > MARGIN {
        return None;
    }
    Some(match (left < corner, right < corner) {
        (true, _) if top < corner => ResizeEdge::TopLeft,
        (true, _) if bottom < corner => ResizeEdge::BottomLeft,
        (_, true) if top < corner => ResizeEdge::TopRight,
        (_, true) if bottom < corner => ResizeEdge::BottomRight,
        _ if left <= MARGIN => ResizeEdge::Left,
        _ if right <= MARGIN => ResizeEdge::Right,
        _ if top <= MARGIN => ResizeEdge::Top,
        _ => ResizeEdge::Bottom,
    })
}

fn cursor(edge: ResizeEdge) -> CursorStyle {
    match edge {
        ResizeEdge::Top | ResizeEdge::Bottom => CursorStyle::ResizeUpDown,
        ResizeEdge::Left | ResizeEdge::Right => CursorStyle::ResizeLeftRight,
        ResizeEdge::TopLeft | ResizeEdge::BottomRight => CursorStyle::ResizeUpLeftDownRight,
        ResizeEdge::TopRight | ResizeEdge::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
    }
}
