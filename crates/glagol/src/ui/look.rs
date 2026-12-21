//! The look of the window: black glass over the user's work and one living thing on it,
//! a blue sphere with eyes. Everything else is black, white and gray, so it does not argue with it.

use std::f32::consts::{PI, TAU};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Frame, Margin, Mesh, Painter,
    Pos2, Rect, Response, Role, Sense, Stroke, TextStyle, Ui, Vec2, WidgetInfo, pos2, vec2,
};

use super::icon::shade;

/// The window is always of this size, but only the drawn parts of it exist for the mouse.
pub const WINDOW: Vec2 = vec2(640.0, 740.0);
/// The capsule and the cards.
pub const WIDTH: f32 = 580.0;
/// The place of the sphere, together with its glow.
pub const SPHERE: f32 = 88.0;
const RADIUS: f32 = 27.0;
const ROUND: f32 = 36.0;

pub struct Palette {
    pub glass: Color32,
    /// Fields for typing.
    pub field: Color32,
    pub raised: Color32,
    pub hovered: Color32,
    /// The white button under the mouse.
    pub pressed: Color32,
    pub line: Color32,
    pub text: Color32,
    pub muted: Color32,
    /// The light of the sphere: focus, selection and links.
    pub glow: Color32,
    /// Errors and everything that cannot be undone.
    pub alert: Color32,
    pub good: Color32,
}

pub const PALETTE: Palette = Palette {
    glass: Color32::from_rgb(0x0b, 0x0b, 0x0d),
    field: Color32::from_rgb(0x1a, 0x1a, 0x1e),
    raised: Color32::from_rgb(0x26, 0x26, 0x2b),
    hovered: Color32::from_rgb(0x35, 0x35, 0x3c),
    pressed: Color32::from_rgb(0xd4, 0xd4, 0xda),
    line: Color32::from_rgb(0x2c, 0x2c, 0x32),
    text: Color32::from_rgb(0xf5, 0xf5, 0xf7),
    muted: Color32::from_rgb(0x9c, 0x9c, 0xa6),
    glow: Color32::from_rgb(0x6c, 0xb8, 0xff),
    alert: Color32::from_rgb(0xff, 0x84, 0x78),
    good: Color32::from_rgb(0x7a, 0xd9, 0xa4),
};

pub fn strong(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("strong".into()))
}

pub fn apply(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let fallback = fonts.families[&FontFamily::Proportional].clone();
    for (family, name, file) in [
        (FontFamily::Proportional, "golos", &include_bytes!("../../fonts/GolosText-Regular.ttf")[..]),
        (FontFamily::Name("strong".into()), "golos-strong", &include_bytes!("../../fonts/GolosText-SemiBold.ttf")[..]),
    ] {
        fonts.font_data.insert(name.into(), FontData::from_static(file).into());
        fonts.families.insert(family, [vec![name.into()], fallback.clone()].concat());
    }
    ctx.set_fonts(fonts);
    ctx.set_theme(egui::Theme::Dark);
    ctx.style_mut_of(egui::Theme::Dark, dress);
}

fn dress(style: &mut egui::Style) {
    let palette = &PALETTE;
    for (text, size) in [(TextStyle::Body, 15.0), (TextStyle::Button, 14.0), (TextStyle::Small, 12.5)] {
        style.text_styles.insert(text, FontId::proportional(size));
    }
    style.text_styles.insert(TextStyle::Heading, strong(24.0));
    style.spacing.item_spacing = vec2(8.0, 8.0);
    style.spacing.button_padding = vec2(14.0, 7.0);
    style.spacing.interact_size.y = 34.0;
    style.spacing.slider_width = 190.0;
    style.spacing.scroll = egui::style::ScrollStyle::thin();
    let visuals = &mut style.visuals;
    visuals.panel_fill = Color32::TRANSPARENT;
    visuals.window_fill = palette.raised;
    visuals.window_stroke = Stroke::new(1.0, palette.line);
    visuals.popup_shadow = egui::Shadow::NONE;
    visuals.menu_corner_radius = CornerRadius::same(10);
    visuals.extreme_bg_color = palette.field;
    visuals.text_edit_bg_color = Some(palette.field);
    visuals.weak_text_color = Some(palette.muted);
    visuals.hyperlink_color = palette.glow;
    visuals.warn_fg_color = palette.alert;
    visuals.error_fg_color = palette.alert;
    visuals.selection.bg_fill = Color32::from_rgb(0x1d, 0x4f, 0x9c);
    visuals.selection.stroke = Stroke::new(1.5, palette.glow);
    visuals.text_cursor.stroke = Stroke::new(2.0, palette.glow);
    visuals.slider_trailing_fill = true;
    let widgets = &mut visuals.widgets;
    for (state, fill, border) in [
        (&mut widgets.noninteractive, palette.glass, palette.line),
        (&mut widgets.inactive, palette.raised, Color32::TRANSPARENT),
        (&mut widgets.hovered, palette.hovered, Color32::TRANSPARENT),
        (&mut widgets.active, palette.hovered, palette.glow),
        (&mut widgets.open, palette.raised, Color32::TRANSPARENT),
    ] {
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.bg_stroke = Stroke::new(1.0, border);
        state.fg_stroke = Stroke::new(1.0, palette.text);
        state.corner_radius = CornerRadius::same(17);
        state.expansion = 0.0;
    }
    // The keyboard focus must be visible.
    widgets.active.bg_stroke = Stroke::new(2.0, palette.glow);
}

/// A piece of black glass with light on two of its corners. Returns the place it took.
pub fn glass(ui: &mut Ui, width: f32, radius: f32, padding: Margin, add: impl FnOnce(&mut Ui)) -> Rect {
    let left = ui.max_rect().center().x - width / 2.0;
    let place = Rect::from_min_max(pos2(left, ui.cursor().top()), pos2(left + width, ui.max_rect().bottom()));
    let under = ui.painter().add(egui::Shape::Noop);
    let inside = ui.scope_builder(egui::UiBuilder::new().max_rect(place), |ui| {
        Frame::new().inner_margin(padding).show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        })
    });
    let rect = inside.inner.response.rect;
    ui.painter().set(under, egui::Shape::Vec(glass_shapes(rect, radius)));
    rect
}

/// Glass behind something small.
pub fn plate(ui: &Ui, rect: Rect, radius: f32) {
    ui.painter().extend(glass_shapes(rect, radius));
}

fn glass_shapes(rect: Rect, radius: f32) -> Vec<egui::Shape> {
    let radius = radius.min(rect.height() / 2.0);
    let middle = rect.shrink(0.75);
    let bend = radius - 0.75;
    let corners = [
        (pos2(middle.right() - bend, middle.bottom() - bend), 0.0),
        (pos2(middle.left() + bend, middle.bottom() - bend), 0.25),
        (pos2(middle.left() + bend, middle.top() + bend), 0.5),
        (pos2(middle.right() - bend, middle.top() + bend), 0.75),
    ];
    let mut points: Vec<Pos2> = Vec::new();
    for (center, turn) in corners {
        points.extend((0..=14_u8).map(|step| center + bend * Vec2::angled(TAU * (turn + f32::from(step) / 56.0))));
    }
    // Where a side has no length, two corners share a point, and it would become a spike.
    points.dedup_by(|next, last| next.distance(*last) < 0.1);
    if points.first().zip(points.last()).is_some_and(|(first, last)| first.distance(*last) < 0.1) {
        points.pop();
    }
    // The straight sides need points too, or the light cannot fade along them.
    let mut edge = Vec::with_capacity(points.len() * 2);
    for (index, from) in points.iter().enumerate() {
        let to = points[(index + 1) % points.len()];
        let parts = ((to - *from).length() / 12.0).ceil().max(1.0) as u16;
        edge.extend((0..parts).map(|part| from.lerp(to, f32::from(part) / f32::from(parts))));
    }
    let light = move |at: Pos2| {
        let across = (at.x - rect.left()) / rect.width();
        let down = (at.y - rect.top()) / rect.height();
        let upper = (1.0 - (across * 1.5 + down)).max(0.0);
        let lower = (1.0 - ((1.0 - across) * 1.5 + 1.0 - down)).max(0.0);
        Color32::from_white_alpha((30.0 + 190.0 * upper.max(lower * 0.7)) as u8)
    };
    let stroke = egui::epaint::PathStroke::new_uv(1.5, move |_, at| light(at));
    vec![
        egui::Shape::rect_filled(rect, radius, PALETTE.glass),
        egui::Shape::Path(egui::epaint::PathShape { points: edge, closed: true, fill: Color32::TRANSPARENT, stroke }),
    ]
}

/// How the sphere behaves now.
#[derive(Clone, Copy, PartialEq)]
pub enum Mood {
    Calm,
    Listening,
    Thinking,
    Speaking,
}

/// The assistant itself. `size` is 1 when it has fully appeared, `gaze` is where it looks.
pub fn sphere(painter: &Painter, center: Pos2, mood: Mood, loudness: f32, gaze: Vec2, size: f32, time: f64) {
    let radius = RADIUS * size;
    if radius < 1.0 {
        return;
    }
    // Long work must not make the steps of the sine visible.
    let time = (time % (f64::from(TAU) * 100.0)) as f32;
    let (wave, speed) = match mood {
        Mood::Calm => (0.022, 0.8),
        Mood::Listening | Mood::Speaking => (0.03 + loudness * 0.14, 2.6),
        Mood::Thinking => (0.05, 3.6),
    };
    let edge = |angle: f32| {
        radius
            * (1.0 - wave
                + wave * ((angle * 3.0 + time * speed).sin() * 0.6 + (angle * 5.0 - time * speed * 1.4).sin() * 0.4))
    };
    const SIDES: u32 = 72;
    // How far from the center, how visible.
    let glow = 0.30 + loudness * 0.35;
    let rings: [(f32, f32); 7] =
        [(0.35, 1.0), (0.65, 1.0), (0.88, 1.0), (0.98, 1.0), (1.02, glow), (1.18, glow * 0.4), (1.55, 0.0)];
    let mut mesh = Mesh::default();
    let paint = |[red, green, blue]: [u8; 3], alpha: f32| {
        Color32::from_rgba_unmultiplied(red, green, blue, (alpha.min(1.0) * 255.0) as u8)
    };
    mesh.colored_vertex(center, paint(shade(0.0, 0.0, time * speed), 1.0));
    for (far, alpha) in rings {
        for side in 0..SIDES {
            let angle = side as f32 / SIDES as f32 * TAU;
            let color = paint(shade(far.min(1.0), angle, time * speed), alpha);
            mesh.colored_vertex(center + edge(angle) * far * Vec2::angled(angle), color);
        }
    }
    for side in 0..SIDES {
        let next = (side + 1) % SIDES;
        mesh.add_triangle(0, 1 + side, 1 + next);
        for ring in 1..rings.len() as u32 {
            let (inner, outer) = (1 + (ring - 1) * SIDES, 1 + ring * SIDES);
            mesh.add_triangle(inner + side, outer + side, outer + next);
            mesh.add_triangle(inner + side, outer + next, inner + next);
        }
    }
    painter.add(mesh);

    let bar = |x: f32, height: f32, shift: Vec2| {
        let shape = vec2(radius * 0.24, (radius * height).max(radius * 0.1));
        let rect = Rect::from_center_size(center + shift * radius + vec2(x * radius, 0.0), shape);
        painter.rect_filled(rect, shape.x / 2.0, Color32::WHITE);
    };
    if mood == Mood::Listening {
        // The eyes become the voice of the user.
        for (index, x) in [-0.54, -0.18, 0.18, 0.54].into_iter().enumerate() {
            let beat = (time * 9.0 + index as f32 * 1.7).sin() * 0.5 + 0.5;
            bar(x, 0.24 + loudness * (0.45 + 0.6 * beat), Vec2::ZERO);
        }
        return;
    }
    let shift = if mood == Mood::Thinking {
        vec2((time * 2.4).cos() * 0.16, -0.08 + (time * 2.4).sin() * 0.1)
    } else {
        gaze * 0.18
    };
    let blink = (time % 4.6 - 4.4).max(0.0) / 0.2;
    let open = 1.0 - (blink * PI).sin();
    let height = if mood == Mood::Speaking { 0.46 + loudness * 0.4 } else { 0.66 };
    for x in [-0.32, 0.32] {
        bar(x, height * open, shift);
    }
}

/// Before a step that is done, or was not allowed to happen.
pub fn step_mark(ui: &mut Ui, worked: bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(14.0, 18.0), Sense::hover());
    let line = |points: &[(f32, f32)], color| {
        let points = points.iter().map(|(x, y)| rect.center() + vec2(*x, *y)).collect();
        ui.painter().add(egui::Shape::line(points, Stroke::new(1.8, color)));
    };
    if worked {
        line(&[(-5.0, 0.0), (-1.5, 3.5), (5.0, -4.0)], PALETTE.good);
    } else {
        line(&[(-4.0, -4.0), (4.0, 4.0)], PALETTE.alert);
        line(&[(4.0, -4.0), (-4.0, 4.0)], PALETTE.alert);
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Icon {
    Microphone,
    Stop,
    Send,
    Menu,
    Close,
    Copy,
    Trash,
    Keyboard,
}

/// A round button with a drawing. `name` is for the tooltip and screen readers.
pub fn icon_button(ui: &mut Ui, icon: Icon, name: &str, color: Color32) -> Response {
    round_button(ui, icon, name, color, Color32::TRANSPARENT)
}

pub fn round_button(ui: &mut Ui, icon: Icon, name: &str, color: Color32, fill: Color32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(ROUND), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
    let fill = match response.hovered() {
        true if fill == PALETTE.text => PALETTE.pressed,
        true => PALETTE.hovered,
        false => fill,
    };
    ui.painter().circle_filled(rect.center(), ROUND / 2.0, fill);
    if response.has_focus() {
        ui.painter().circle_stroke(rect.center(), ROUND / 2.0 - 1.0, Stroke::new(2.0, PALETTE.glow));
    }
    draw(ui.painter(), icon, rect.center(), color);
    response.on_hover_text(name)
}

fn draw(painter: &Painter, icon: Icon, at: Pos2, color: Color32) {
    let stroke = Stroke::new(1.6, color);
    let path = |points: &[(f32, f32)]| {
        painter.add(egui::Shape::line(points.iter().map(|p| at + Vec2::from(*p)).collect(), stroke));
    };
    match icon {
        Icon::Microphone => {
            let body = Rect::from_center_size(at - vec2(0.0, 3.0), vec2(6.5, 11.0));
            painter.rect_stroke(body, 3.25, stroke, egui::StrokeKind::Middle);
            let arc = (0..=12_u8).map(|step| {
                let angle = std::f32::consts::PI * f32::from(step) / 12.0;
                at + vec2(angle.cos() * 6.5, -1.0 + angle.sin() * 6.0)
            });
            painter.add(egui::Shape::line(arc.collect(), stroke));
            path(&[(0.0, 5.0), (0.0, 8.5)]);
        }
        Icon::Stop => {
            painter.rect_filled(Rect::from_center_size(at, Vec2::splat(11.0)), 2.5, color);
        }
        Icon::Send => {
            path(&[(-7.0, 0.0), (7.0, 0.0)]);
            path(&[(2.0, -5.0), (7.0, 0.0), (2.0, 5.0)]);
        }
        Icon::Menu => {
            for y in [-5.0, 0.0, 5.0] {
                path(&[(-7.0, y), (7.0, y)]);
            }
        }
        Icon::Close => {
            path(&[(-5.0, -5.0), (5.0, 5.0)]);
            path(&[(5.0, -5.0), (-5.0, 5.0)]);
        }
        Icon::Copy => {
            painter.rect_stroke(
                Rect::from_center_size(at + vec2(2.0, 2.0), vec2(9.0, 10.0)),
                1.0,
                stroke,
                egui::StrokeKind::Middle,
            );
            path(&[(-5.0, 3.0), (-5.0, -6.0), (4.0, -6.0)]);
        }
        Icon::Keyboard => {
            let body = Rect::from_center_size(at, vec2(17.0, 12.0));
            painter.rect_stroke(body, 3.0, stroke, egui::StrokeKind::Middle);
            for x in [-4.5, 0.0, 4.5] {
                painter.circle_filled(at + vec2(x, -2.0), 1.1, color);
            }
            path(&[(-3.5, 2.5), (3.5, 2.5)]);
        }
        Icon::Trash => {
            path(&[(-6.0, -5.0), (6.0, -5.0)]);
            path(&[(-2.0, -7.5), (2.0, -7.5)]);
            path(&[(-4.5, -5.0), (-3.5, 7.0), (3.5, 7.0), (4.5, -5.0)]);
        }
    }
}

/// The main action: white, and only one of them is seen at a time.
pub fn main_button(ui: &mut Ui, text: &str) -> Response {
    pill(ui, text, true)
}

/// One of several choices, or a page.
pub fn pill(ui: &mut Ui, text: &str, chosen: bool) -> Response {
    let palette = &PALETTE;
    let color = if chosen { palette.glass } else { palette.text };
    let galley = ui.painter().layout_no_wrap(text.into(), strong(14.0), color);
    let size = vec2(galley.size().x + 30.0, 34.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, chosen, text));
    let fill = match (chosen, response.hovered()) {
        (true, false) => palette.text,
        (true, true) => palette.pressed,
        (false, false) => palette.raised,
        (false, true) => palette.hovered,
    };
    ui.painter().rect_filled(rect, 17.0, fill);
    if response.has_focus() {
        ui.painter().rect_stroke(rect.expand(1.0), 18.0, Stroke::new(2.0, palette.glow), egui::StrokeKind::Outside);
    }
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, color);
    response
}

/// The pages stand side by side on one dark plate.
pub fn tab(ui: &mut Ui, text: &str, open: bool) -> Response {
    let palette = &PALETTE;
    let galley = ui.painter().layout_no_wrap(text.into(), strong(14.0), Color32::PLACEHOLDER);
    let (rect, response) = ui.allocate_exact_size(vec2(galley.size().x + 26.0, 34.0), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Tab, true, open, text));
    if open {
        ui.painter().rect_filled(rect, 17.0, palette.hovered);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(rect, 17.0, Stroke::new(2.0, palette.glow), egui::StrokeKind::Inside);
    }
    let color = if open || response.hovered() { palette.text } else { palette.muted };
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, color);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A line of settings with a switch at its right end.
pub fn switch(ui: &mut Ui, on: &mut bool, text: &str, about: &str) -> bool {
    let palette = &PALETTE;
    let width = ui.available_width();
    let words = |text: &str, font, color| ui.painter().layout(text.into(), font, color, width - 70.0);
    let name = words(text, FontId::proportional(15.0), palette.text);
    let about = words(about, FontId::proportional(12.5), palette.muted);
    let has_about = !about.text().is_empty();
    let height = name.size().y + if has_about { about.size().y + 3.0 } else { 0.0 };
    let (rect, response) = ui.allocate_exact_size(vec2(width, height.max(24.0) + 10.0), Sense::click());
    if response.clicked() {
        *on = !*on;
    }
    response.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, *on, text));
    let top = pos2(rect.left(), rect.center().y - height / 2.0);
    let below = top + vec2(0.0, name.size().y + 3.0);
    ui.painter().galley(top, name, palette.text);
    if has_about {
        ui.painter().galley(below, about, palette.muted);
    }
    let plate = Rect::from_center_size(pos2(rect.right() - 24.0, rect.center().y), vec2(42.0, 24.0));
    let way = ui.ctx().animate_bool(response.id, *on);
    ui.painter().rect_filled(plate, 12.0, palette.hovered.lerp_to_gamma(palette.text, way));
    let knob = pos2(egui::lerp(plate.left() + 12.0..=plate.right() - 12.0, way), plate.center().y);
    ui.painter().circle_filled(knob, 9.0, palette.text.lerp_to_gamma(palette.glass, way));
    if response.has_focus() {
        ui.painter().rect_stroke(plate.expand(2.0), 14.0, Stroke::new(2.0, palette.glow), egui::StrokeKind::Middle);
    }
    response.clicked()
}

/// An action that must not catch the eye.
pub fn quiet_button(ui: &mut Ui, text: &str) -> Response {
    ui.add(egui::Link::new(egui::RichText::new(text).color(PALETTE.muted)))
}

pub fn progress(ui: &mut Ui, done: f32, text: &str) {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::ProgressIndicator, true, text));
    let painter = ui.painter();
    painter.text(rect.left_top(), Align2::LEFT_TOP, text, FontId::proportional(14.0), PALETTE.text);
    let line = Rect::from_min_max(pos2(rect.left(), rect.bottom() - 6.0), rect.right_bottom());
    painter.rect_filled(line, 3.0, PALETTE.raised);
    let end = egui::lerp(line.left() + 6.0..=line.right(), done.clamp(0.0, 1.0));
    painter.rect_filled(line.with_max_x(end), 3.0, PALETTE.glow);
}
