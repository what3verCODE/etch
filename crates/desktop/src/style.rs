use eframe::egui::{
    self, Color32 as Color, FontData, FontDefinitions, FontFamily, FontId, Rect, Response, Role,
    Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo, pos2, vec2,
};
use etch_core::{document::Kind, scene::Scene};
use fontdb::{Family, Query, Weight};
use std::collections::BTreeSet;
use std::sync::Arc;

pub const ACCENT: Color = Color::from_rgb(0, 122, 235);

pub fn icon() -> egui::IconData {
    let mut rgba = Vec::with_capacity(64 * 64 * 4);
    for y in 0_i32..64 {
        for x in 0_i32..64 {
            let dx = (12 - x.min(63 - x)).max(0);
            let dy = (12 - y.min(63 - y)).max(0);
            let ink = (14..50).contains(&x)
                && ((14..22).contains(&y)
                    || (42..50).contains(&y)
                    || ((28..36).contains(&y) && x < 42)
                    || (x < 22 && (14..50).contains(&y)));
            let pixel = if dx * dx + dy * dy > 144 {
                [0; 4]
            } else if ink {
                [134, 248, 255, 255]
            } else {
                [24, 24, 26, 255]
            };
            rgba.extend(pixel);
        }
    }
    egui::IconData {
        rgba,
        width: 64,
        height: 64,
    }
}

#[derive(Clone, Copy)]
pub struct Palette {
    pub panel: Color,
    pub well: Color,
    pub field: Color,
    pub highlight: Color,
    pub text: Color,
    pub dim: Color,
    pub accent: Color,
}

impl Palette {
    pub const DARK: Self = Self {
        panel: Color::from_rgb(24, 24, 26),
        well: Color::BLACK,
        field: Color::from_rgb(33, 36, 38),
        highlight: Color::from_rgb(47, 52, 53),
        text: Color::from_rgb(236, 242, 245),
        dim: Color::from_rgb(158, 174, 184),
        accent: Color::from_rgb(134, 248, 255),
    };

    pub const LIGHT: Self = Self {
        panel: Color::from_rgb(250, 251, 252),
        well: Color::from_rgb(224, 228, 231),
        field: Color::from_rgb(236, 239, 241),
        highlight: Color::from_rgb(214, 232, 241),
        text: Color::from_rgb(24, 30, 37),
        dim: Color::from_rgb(75, 88, 103),
        accent: Color::from_rgb(0, 98, 165),
    };
}

pub struct Fonts {
    requests: BTreeSet<(String, u16)>,
    pub definitions: FontDefinitions,
}

impl Fonts {
    pub fn for_scenes(
        scenes: &[Arc<Scene>],
        previous: Option<&Arc<Self>>,
    ) -> Result<Arc<Self>, String> {
        let mut names = BTreeSet::new();
        for item in scenes.iter().flat_map(|scene| &scene.items) {
            let Kind::Text {
                family,
                weight,
                ranges,
                ..
            } = &item.layer.kind
            else {
                continue;
            };
            if !family.is_empty() {
                names.insert((family.as_str(), *weight));
            }
            for range in ranges {
                let name = range.style.family.as_deref().unwrap_or(family);
                if !name.is_empty() {
                    names.insert((name, range.style.weight.unwrap_or(*weight)));
                }
            }
        }
        if let Some(old) = previous
            && old
                .requests
                .iter()
                .map(|(f, b)| (f.as_str(), *b))
                .eq(names.iter().copied())
        {
            return Ok(Arc::clone(old));
        }
        let requests = names
            .into_iter()
            .map(|(name, weight)| (name.to_owned(), weight))
            .collect();
        let definitions = fonts(&requests)?;
        Ok(Arc::new(Self {
            requests,
            definitions,
        }))
    }
}

fn fonts(requests: &BTreeSet<(String, u16)>) -> Result<FontDefinitions, String> {
    let db = etch_exchange::fonts::database();
    let load = |names: &[&str], weight| {
        let families: Vec<_> = names.iter().copied().map(Family::Name).collect();
        let id = db.query(&Query {
            families: &families,
            weight,
            ..Query::default()
        })?;
        db.with_face_data(id, |bytes, index| {
            let mut font = FontData::from_owned(bytes.to_vec());
            font.index = index;
            Arc::new(font)
        })
    };
    let sans = [
        "Segoe UI",
        "Arial",
        "Helvetica",
        "DejaVu Sans",
        "Liberation Sans",
        "Noto Sans",
    ];
    let normal =
        load(&sans, Weight::NORMAL).ok_or("Установи системный шрифт с поддержкой кириллицы")?;
    let bold = load(&sans, Weight::BOLD).unwrap_or_else(|| Arc::clone(&normal));
    let mono = load(
        &["Cascadia Mono", "Consolas", "Menlo", "DejaVu Sans Mono"],
        Weight::NORMAL,
    )
    .unwrap_or_else(|| Arc::clone(&normal));
    let mut fonts = FontDefinitions::empty();
    fonts.font_data.insert("ui".into(), normal);
    fonts.font_data.insert("bold".into(), bold);
    fonts.font_data.insert("mono".into(), mono);
    fonts
        .families
        .insert(FontFamily::Proportional, vec!["ui".into()]);
    fonts
        .families
        .insert(FontFamily::Monospace, vec!["mono".into(), "ui".into()]);
    fonts.families.insert(
        FontFamily::Name("strong".into()),
        vec!["bold".into(), "ui".into()],
    );
    for (name, weight) in requests {
        let family = family_id(name, *weight);
        let mut order = vec![if *weight >= 600 {
            "bold".to_owned()
        } else {
            "ui".to_owned()
        }];
        if let Some(face) = load(&[name], Weight(*weight)) {
            fonts.font_data.insert(family.clone(), face);
            order.insert(0, family.clone());
        }
        fonts
            .families
            .insert(FontFamily::Name(family.into()), order);
    }
    if let Some(symbol) = load(
        &["Segoe UI Symbol", "Apple Symbols", "DejaVu Sans"],
        Weight::NORMAL,
    ) {
        fonts.font_data.insert("symbol".into(), symbol);
        for family in fonts.families.values_mut() {
            family.push("symbol".into());
        }
    }
    Ok(fonts)
}

fn family_id(family: &str, weight: u16) -> String {
    format!("document:{weight}:{family}")
}

pub fn text_font(size: f32, weight: u16, family: &str) -> FontId {
    if family.is_empty() {
        font(size, weight >= 600)
    } else {
        FontId::new(size, FontFamily::Name(family_id(family, weight).into()))
    }
}

pub fn text_format(
    style: etch_core::text::Appearance<'_>,
    scale: f32,
    tint: Color,
) -> egui::TextFormat {
    use etch_core::text::Decoration;
    let size = (style.size * scale).clamp(0.1, 512.);
    let mut format = egui::TextFormat::simple(text_font(size, style.weight, style.family), tint);
    format.line_height = Some(size * style.line_height);
    format.extra_letter_spacing = style.tracking * scale;
    format.italics = style.italic;
    let line = Stroke::new((size / 15.).max(0.5), tint);
    match style.decoration {
        Decoration::None => (),
        Decoration::Underline => format.underline = line,
        Decoration::Strikethrough => format.strikethrough = line,
    }
    format
}

pub fn font(size: f32, bold: bool) -> FontId {
    if bold {
        FontId::new(size, FontFamily::Name("strong".into()))
    } else {
        FontId::proportional(size)
    }
}

pub fn theme(ctx: &egui::Context, light: bool) -> Palette {
    let colors = if light { Palette::LIGHT } else { Palette::DARK };
    let mut visuals = if light {
        egui::Visuals::light()
    } else {
        egui::Visuals::dark()
    };
    visuals.panel_fill = colors.panel;
    visuals.window_fill = colors.panel;
    visuals.extreme_bg_color = colors.field;
    visuals.override_text_color = Some(colors.text);
    visuals.selection.bg_fill = colors.highlight;
    visuals.selection.stroke = Stroke::new(1.0, colors.accent);
    visuals.widgets.inactive.weak_bg_fill = colors.field;
    visuals.widgets.hovered.weak_bg_fill = colors.highlight;
    visuals.widgets.active.weak_bg_fill = colors.highlight;
    ctx.set_visuals(visuals);
    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = vec2(8.0, 6.0);
        s.spacing.button_padding = vec2(10.0, 6.0);
        s.spacing.interact_size.y = 28.0;
        s.text_styles
            .insert(egui::TextStyle::Body, FontId::proportional(13.0));
        s.text_styles
            .insert(egui::TextStyle::Button, FontId::proportional(13.0));
    });
    ctx.options_mut(|opt| opt.zoom_with_keyboard = false);
    colors
}

pub fn color(value: &str) -> Color {
    let [r, g, b] = etch_core::document::rgb(value).unwrap_or([255, 0, 180]);
    Color::from_rgb(r, g, b)
}

pub fn hit(
    ui: &Ui,
    rect: Rect,
    id: impl std::hash::Hash + std::fmt::Debug,
    label: &str,
) -> Response {
    let response = ui.interact(rect, ui.make_persistent_id(id), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
    response
}

pub fn row(ui: &mut Ui, height: f32) -> Rect {
    ui.allocate_space(vec2(ui.available_width(), height)).1
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Icon {
    Cursor,
    Board,
    Rect,
    Image,
    Path,
    Line,
    Arrow,
    Pencil,
    Text,
    Circle,
    Comment,
    Hand,
    History,
    Play,
    Search,
    Plus,
    Down,
    Right,
    File,
    Eye,
    Hidden,
    Lock,
    Unlock,
    Close,
    More,
    Undo,
    Redo,
    Copy,
    Bin,
    Layers,
    Link,
    Sun,
    ArrowUp,
    ArrowDown,
}

const COMMENT: &[(f32, f32)] = &[
    (3., 17.),
    (4.5, 13.),
    (3., 10.),
    (3.5, 6.),
    (6., 3.5),
    (10., 2.5),
    (14., 3.5),
    (17., 6.),
    (17.5, 10.),
    (16., 13.5),
    (13., 15.5),
    (8., 16.),
    (6., 15.5),
    (3., 17.),
];

const HAND: &[(f32, f32)] = &[
    (7., 17.),
    (2., 10.),
    (3., 9.),
    (6., 11.),
    (6., 4.),
    (8., 4.),
    (8., 9.),
    (9., 2.),
    (11., 2.),
    (11., 9.),
    (12., 3.),
    (14., 4.),
    (14., 10.),
    (16., 6.),
    (17., 7.),
    (16., 15.),
    (13., 18.),
    (7., 17.),
];

const FILE: &[(f32, f32)] = &[
    (5., 2.),
    (12., 2.),
    (16., 6.),
    (16., 18.),
    (5., 18.),
    (5., 2.),
];

const EYE: &[(f32, f32)] = &[
    (1., 10.),
    (4., 6.5),
    (7., 5.),
    (13., 5.),
    (16., 6.5),
    (19., 10.),
    (16., 13.5),
    (13., 15.),
    (7., 15.),
    (4., 13.5),
    (1., 10.),
];

const LINK_LEFT: &[(f32, f32)] = &[
    (6., 9.),
    (2., 13.),
    (2., 16.),
    (4., 18.),
    (7., 18.),
    (11., 14.),
];

const LINK_RIGHT: &[(f32, f32)] = &[
    (9., 6.),
    (13., 2.),
    (16., 2.),
    (18., 4.),
    (18., 7.),
    (14., 11.),
];

struct Pen<'a> {
    painter: &'a egui::Painter,
    center: egui::Pos2,
    stroke: Stroke,
    scale: f32,
}

impl Pen<'_> {
    fn image(&self) {
        self.rect(2., 3., 18., 17., 2);
        self.circle(13., 7., 1.5);
        self.path(&[(2., 14.), (7., 9.), (12., 14.), (15., 11.), (18., 14.)]);
    }

    fn curve(&self) {
        self.path(&[
            (3., 15.),
            (4., 11.),
            (6., 8.),
            (9., 6.),
            (13., 5.),
            (17., 5.),
        ]);
        self.rect(1., 13., 5., 17., 0);
        self.rect(15., 3., 19., 7., 0);
    }

    fn point(&self, x: f32, y: f32) -> egui::Pos2 {
        self.center + vec2(x - 10., y - 10.) * self.scale
    }

    fn path(&self, points: &[(f32, f32)]) {
        self.painter.add(egui::Shape::line(
            points.iter().map(|(x, y)| self.point(*x, *y)).collect(),
            self.stroke,
        ));
    }

    fn line(&self, x: f32, y: f32, x2: f32, y2: f32) {
        self.painter
            .line_segment([self.point(x, y), self.point(x2, y2)], self.stroke);
    }

    fn rect(&self, x: f32, y: f32, x2: f32, y2: f32, radius: u8) {
        self.painter.rect_stroke(
            Rect::from_min_max(self.point(x, y), self.point(x2, y2)),
            radius,
            self.stroke,
            StrokeKind::Middle,
        );
    }

    fn circle(&self, x: f32, y: f32, radius: f32) {
        self.painter
            .circle_stroke(self.point(x, y), radius * self.scale, self.stroke);
    }

    fn lock(&self, locked: bool) {
        self.rect(4., 9., 16., 17., 2);
        self.path(&[
            (6., 9.),
            (6., 5.),
            (8., 3.),
            (12., 3.),
            (14., 5.),
            (14., if locked { 9. } else { 6. }),
        ]);
        self.line(10., 12., 10., 14.);
    }

    fn undo(&self, undo: bool) {
        let x = |x| if undo { x } else { 20. - x };
        self.path(&[(x(8.), 3.), (x(3.), 8.), (x(8.), 13.)]);
        self.path(&[
            (x(3.), 8.),
            (x(13.), 8.),
            (x(16.), 10.),
            (x(17.), 14.),
            (x(17.), 16.),
        ]);
    }

    fn arrow(&self) {
        self.line(3., 17., 17., 3.);
        self.path(&[(8., 3.), (17., 3.), (17., 12.)]);
    }

    fn pencil(&self) {
        self.path(&[
            (3., 17.),
            (4., 12.),
            (14., 2.),
            (18., 6.),
            (8., 16.),
            (3., 17.),
        ]);
        self.line(12., 4., 16., 8.);
        self.line(4., 12., 8., 16.);
    }

    fn sun(&self) {
        self.circle(10., 10., 4.);
        for step in 0_u8..8 {
            let dir = Vec2::angled(f32::from(step) * std::f32::consts::FRAC_PI_4) * self.scale;
            self.painter.line_segment(
                [self.center + dir * 6., self.center + dir * 9.],
                self.stroke,
            );
        }
    }
}

impl Icon {
    pub fn draw(self, painter: &egui::Painter, area: Rect, color: Color) {
        let scale = area.width().min(area.height()) / 20.;
        let pen = Pen {
            painter,
            center: area.center(),
            scale,
            stroke: Stroke::new((1.45 * scale).max(1.05), color),
        };
        match self {
            Self::Cursor => pen.path(&[(3., 2.), (17., 8.), (11., 10.), (9., 17.), (3., 2.)]),
            Self::Board => {
                for v in [5., 15.] {
                    pen.line(v, 1., v, 19.);
                    pen.line(1., v, 19., v);
                }
            }
            Self::Rect => pen.rect(3., 3., 17., 17., 1),
            Self::Image => pen.image(),
            Self::Path => pen.curve(),
            Self::Line => pen.line(3., 17., 17., 3.),
            Self::Arrow => pen.arrow(),
            Self::Pencil => pen.pencil(),
            Self::Text => {
                pen.path(&[(3., 7.), (3., 4.), (17., 4.), (17., 7.)]);
                pen.line(10., 4., 10., 17.);
                pen.line(7., 17., 13., 17.);
            }
            Self::Circle => pen.circle(10., 10., 7.),
            Self::Comment => pen.path(COMMENT),
            Self::Hand => pen.path(HAND),
            Self::History => {
                pen.circle(10., 10., 7.);
                pen.path(&[(10., 5.5), (10., 10.), (13.5, 12.)]);
                pen.path(&[(1., 3.), (1., 8.), (5., 8.)]);
            }
            Self::Play => pen.path(&[(5., 2.5), (17., 10.), (5., 17.5), (5., 2.5)]),
            Self::Search => {
                pen.circle(8.5, 8.5, 6.);
                pen.line(13., 13., 18., 18.);
            }
            Self::Plus => {
                pen.line(3., 10., 17., 10.);
                pen.line(10., 3., 10., 17.);
            }
            Self::Down => pen.path(&[(4., 7.), (10., 13.), (16., 7.)]),
            Self::Right => pen.path(&[(7., 4.), (13., 10.), (7., 16.)]),
            Self::File => {
                pen.path(FILE);
                pen.path(&[(12., 2.), (12., 6.), (16., 6.)]);
            }
            Self::Eye | Self::Hidden => {
                pen.path(EYE);
                pen.circle(10., 10., 2.5);
                if self == Self::Hidden {
                    pen.line(3., 2., 17., 18.);
                }
            }
            Self::Lock | Self::Unlock => pen.lock(self == Self::Lock),
            Self::Close => {
                pen.line(4., 4., 16., 16.);
                pen.line(16., 4., 4., 16.);
            }
            Self::More => {
                for y in [4., 10., 16.] {
                    painter.circle_filled(pen.point(10., y), 1.2 * scale, color);
                }
            }
            Self::Undo | Self::Redo => pen.undo(self == Self::Undo),
            Self::Copy => {
                pen.rect(7., 7., 17., 18., 2);
                pen.path(&[(13., 5.), (13., 2.), (3., 2.), (3., 13.), (5., 13.)]);
            }
            Self::Bin => {
                pen.line(2., 5., 18., 5.);
                pen.line(8., 2., 12., 2.);
                pen.path(&[(4., 5.), (5., 18.), (15., 18.), (16., 5.)]);
                pen.line(8., 8., 8., 15.);
                pen.line(12., 8., 12., 15.);
            }
            Self::Layers => {
                pen.path(&[(2., 7.), (10., 3.), (18., 7.), (10., 11.), (2., 7.)]);
                for y in [11., 14.] {
                    pen.path(&[(2., y), (10., y + 4.), (18., y)]);
                }
            }
            Self::Link => {
                pen.path(LINK_LEFT);
                pen.path(LINK_RIGHT);
                pen.line(6., 14., 14., 6.);
            }
            Self::Sun => pen.sun(),
            Self::ArrowUp => {
                pen.line(10., 3., 10., 17.);
                pen.path(&[(4., 9.), (10., 3.), (16., 9.)]);
            }
            Self::ArrowDown => {
                pen.line(10., 17., 10., 3.);
                pen.path(&[(4., 11.), (10., 17.), (16., 11.)]);
            }
        }
    }

    pub fn button(
        self,
        ui: &Ui,
        rect: Rect,
        label: &str,
        active: bool,
        colors: Palette,
    ) -> Response {
        let response = hit(ui, rect, (self, label), label);
        if active || response.hovered() || response.has_focus() {
            ui.painter().rect_filled(rect, 7, colors.highlight);
        }
        self.draw(
            ui.painter(),
            Rect::from_center_size(rect.center(), vec2(16.0, 16.0)),
            if active {
                colors.accent
            } else if response.hovered() {
                colors.text
            } else {
                colors.dim
            },
        );
        response.on_hover_text(label)
    }
}

pub fn slot(area: Rect, x: f32, y: f32, width: f32, height: f32) -> Rect {
    Rect::from_min_size(pos2(area.left() + x, area.top() + y), vec2(width, height))
}
