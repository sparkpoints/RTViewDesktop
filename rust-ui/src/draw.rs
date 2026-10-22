use gpui_kit::*;

pub fn rect(bounds: Bounds<Pixels>) -> [f32; 4] {
    [
        bounds.origin.x.into(),
        bounds.origin.y.into(),
        bounds.size.width.into(),
        bounds.size.height.into(),
    ]
}

pub fn bounds(r: [f32; 4]) -> Bounds<Pixels> {
    Bounds::new(point(px(r[0]), px(r[1])), size(px(r[2]), px(r[3])))
}

pub fn color(c: [u8; 3]) -> Hsla {
    rgb(((c[0] as u32) << 16) | ((c[1] as u32) << 8) | c[2] as u32).into()
}

pub fn path(window: &mut Window, points: &[[f32; 2]], color: Hsla, width: f32) {
    if points.len() < 2 {
        return;
    }
    let mut path = PathBuilder::stroke(px(width));
    path.move_to(point(px(points[0][0]), px(points[0][1])));
    for p in &points[1..] {
        path.line_to(point(px(p[0]), px(p[1])));
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

pub fn segments(window: &mut Window, segments: &[[[f32; 2]; 2]], color: Hsla, width: f32) {
    if segments.is_empty() {
        return;
    }
    let mut path = PathBuilder::stroke(px(width));
    for [a, b] in segments {
        path.move_to(point(px(a[0]), px(a[1])));
        path.line_to(point(px(b[0]), px(b[1])));
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

pub fn text(
    window: &mut Window,
    cx: &mut App,
    value: impl Into<String>,
    at: [f32; 2],
    color: Hsla,
    font_size: f32,
) {
    let value = value.into().replace(['\n', '\r'], " ");
    let len = value.len();
    let run = TextRun {
        len,
        font: font(".AppleSystemUIFont"),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window
        .text_system()
        .shape_line(value.into(), px(font_size), &[run], None);
    let _ = line.paint(
        point(px(at[0]), px(at[1])),
        px(font_size + 4.0),
        TextAlign::Left,
        None,
        window,
        cx,
    );
}
