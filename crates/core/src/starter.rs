//! Editable example for the first local profile.
use crate::document::{Bounds, Click, Document, Kind, Layer, Page};
use crate::tokens::{Binding, Library, Slot, Theme, Token, TokenSet};
use std::sync::Arc;

type Layers = Vec<Arc<Layer>>;
const INK: &str = "#141416";
const PAPER: &str = "#FAF9F6";
const LIME: &str = "#DEFA70";
const VIOLET: &str = "#B4A2FF";

fn block(id: &str, rect: [f32; 4], fill: &str, radius: f32) -> Arc<Layer> {
    let [x, y, w, h] = rect;
    let mut layer = Layer::new(id, id, Kind::Rectangle, Bounds::new(x, y, w, h), fill);
    layer.radius = radius;
    Arc::new(layer)
}

fn disc(id: &str, x: f32, y: f32, size: f32, fill: &str) -> Arc<Layer> {
    Arc::new(Layer::new(
        id,
        id,
        Kind::Ellipse,
        Bounds::new(x, y, size, size),
        fill,
    ))
}

fn text(id: &str, label: &str, point: [f32; 2], size: f32, bold: bool, fill: &str) -> Arc<Layer> {
    let [x, y] = point;
    let count = u16::try_from(label.chars().count()).unwrap_or_default();
    let advance = if bold && count <= 6 {
        0.92
    } else if bold {
        0.78
    } else {
        0.68
    };
    let bounds = Bounds::new(
        x,
        y,
        ((f32::from(count) * size).mul_add(advance, 6.0)).min(360.0 - x),
        size * 1.45,
    );
    Arc::new(Layer::new(
        id,
        label,
        Kind::Text {
            ranges: Vec::new(),
            options: crate::text::TextOptions::default(),
            text: label.into(),
            size,
            weight: if bold { 700 } else { 400 },
            line_height: 1.25,
            tracking: 0.,
            family: String::new(),
        },
        bounds,
        fill,
    ))
}

fn board(id: &str, name: &str, rect: [f32; 4], fill: &str, children: Layers) -> Arc<Layer> {
    let [x, y, w, h] = rect;
    Arc::new(Layer::new(
        id,
        name,
        Kind::Board { children },
        Bounds::new(x, y, w, h),
        fill,
    ))
}

fn action(mut layer: Arc<Layer>, click: Click) -> Arc<Layer> {
    Arc::make_mut(&mut layer).click = click;
    layer
}

fn rings(prefix: &str, x: f32, y: f32, size: f32, color: &str, background: &str) -> Layers {
    let mut layers = Vec::new();
    for i in 0_u16..16 {
        let inset = f32::from(i) * size / 38.0;
        layers.push(disc(
            &format!("{prefix}-{i}"),
            x + inset,
            y + inset,
            inset.mul_add(-2.0, size),
            if i % 2 == 0 { color } else { background },
        ));
    }
    layers
}

fn listing() -> Arc<Layer> {
    let mut cover = rings("echo", 127.0, -52.0, 268.0, INK, LIME);
    cover.extend([
        disc("echo-dot", 224.0, 45.0, 74.0, VIOLET),
        text("print-a", "ФОРМА", [15.0, 14.0], 25.0, true, INK),
        text("print-b", "ЗВУКА", [15.0, 40.0], 25.0, true, INK),
        text("print-date", "12.09", [16.0, 138.0], 16.0, true, INK),
    ]);
    let mut second = vec![disc("solar", 154.0, -44.0, 260.0, "#FF785A")];
    for i in 0_u16..9 {
        let n = f32::from(i);
        second.push(block(
            &format!("wave-{i}"),
            [n.mul_add(23.0, 132.0), n.mul_add(-9.0, 94.0), 14.0, 190.0],
            INK,
            7.0,
        ));
    }
    second.extend([
        text("wave-title", "НОВАЯ", [15.0, 14.0], 25.0, true, INK),
        text("wave-sub", "ВОЛНА", [15.0, 40.0], 25.0, true, INK),
        text("wave-date", "19.09", [16.0, 138.0], 16.0, true, INK),
    ]);
    let layers = vec![
        disc("logo", 20.0, 23.0, 18.0, INK),
        disc("logo-hole", 26.0, 29.0, 6.0, PAPER),
        text("brand", "FORMA", [45.0, 19.0], 17.0, true, INK),
        block("menu-top", [317.0, 27.0, 22.0, 2.0], INK, 1.0),
        block("menu-low", [317.0, 34.0, 22.0, 2.0], INK, 1.0),
        text("headline", "Афиша", [20.0, 61.0], 34.0, true, INK),
        text("city", "Петербург", [253.0, 80.0], 14.0, false, "#69696B"),
        action(
            board(
                "cover",
                "Постер • Форма звука",
                [20.0, 126.0, 320.0, 174.0],
                LIME,
                cover,
            ),
            Click::Navigate {
                target: Some("event".into()),
                page: None,
                preserve_scroll: false,
                animation: None,
            },
        ),
        action(
            text("event1", "Форма звука", [20.0, 310.0], 20.0, true, INK),
            Click::Navigate {
                target: Some("event".into()),
                page: None,
                preserve_scroll: false,
                animation: None,
            },
        ),
        text(
            "venue1",
            "Севкабель Порт  ·  19:00",
            [20.0, 340.0],
            14.0,
            false,
            "#646467",
        ),
        text("price1", "1 200 ₽", [278.0, 314.0], 16.0, true, INK),
        board(
            "cover2",
            "Постер • Новая волна",
            [20.0, 382.0, 320.0, 174.0],
            VIOLET,
            second,
        ),
        text("event2", "Новая волна", [20.0, 566.0], 20.0, true, INK),
        text(
            "venue2",
            "Левашовский  ·  20:30",
            [20.0, 596.0],
            14.0,
            false,
            "#646467",
        ),
        text("price2", "900 ₽", [293.0, 570.0], 16.0, true, INK),
        block("nav-line", [20.0, 642.0, 320.0, 1.0], "#DDDDDB", 0.0),
        text("tab1", "Афиша", [22.0, 663.0], 14.0, true, INK),
        text("tab2", "Билеты", [150.0, 663.0], 14.0, false, "#7F7F85"),
        text("tab3", "Профиль", [275.0, 663.0], 14.0, false, "#7F7F85"),
    ];
    board(
        "listing",
        "01  /  Афиша",
        [0.0, 0.0, 360.0, 708.0],
        PAPER,
        layers,
    )
}

fn details() -> Arc<Layer> {
    let mut art = rings("record", 24.0, 16.0, 312.0, INK, VIOLET);
    art.extend([
        disc("label", 140.0, 132.0, 80.0, LIME),
        disc("spindle", 174.0, 166.0, 12.0, INK),
        action(disc("back", 19.0, 18.0, 34.0, PAPER), Click::Back),
        text("arrow", "←", [25.0, 19.0], 21.0, true, INK),
        text("serial", "F / 012", [290.0, 24.0], 13.0, true, INK),
    ]);
    let layers = vec![
        board(
            "hero",
            "Афиша концерта",
            [0.0, 0.0, 360.0, 344.0],
            VIOLET,
            art,
        ),
        text(
            "type",
            "КОНЦЕРТ    /    18+",
            [22.0, 367.0],
            12.0,
            true,
            LIME,
        ),
        text("title", "Форма звука", [20.0, 391.0], 33.0, true, PAPER),
        text(
            "date",
            "12 сентября  ·  Суббота  ·  19:00",
            [22.0, 452.0],
            16.0,
            false,
            PAPER,
        ),
        text("venue", "Севкабель Порт", [22.0, 480.0], 16.0, false, PAPER),
        block("divider", [22.0, 525.0, 316.0, 1.0], "#39393D", 0.0),
        text(
            "description-a",
            "Вечер электронной музыки и света",
            [22.0, 548.0],
            15.0,
            false,
            "#BBBBBF",
        ),
        text(
            "description-b",
            "на берегу Финского залива.",
            [22.0, 570.0],
            15.0,
            false,
            "#BBBBBF",
        ),
        block("buy", [20.0, 625.0, 320.0, 58.0], LIME, 29.0),
        text("action", "Купить билет", [44.0, 642.0], 16.0, true, INK),
        text("price", "1 200 ₽", [255.0, 642.0], 16.0, true, INK),
    ];
    board(
        "event",
        "02  /  Событие",
        [412.0, 0.0, 360.0, 708.0],
        INK,
        layers,
    )
}

fn palette(layers: &mut [Arc<Layer>]) {
    for layer in layers {
        let current = Arc::make_mut(layer);
        let token = match current.fill.as_str() {
            LIME => Some("Акцент"),
            VIOLET => Some("Плакат"),
            _ => None,
        };
        if let Some(name) = token {
            current
                .bindings
                .insert(Slot::Fill, Binding::Token(name.into()));
        }
        if let Kind::Board { children } = &mut current.kind {
            palette(children);
        }
    }
}

fn themes() -> Library {
    let set = |name: &str, accent: &str, poster: &str| TokenSet {
        name: name.into(),
        tokens: [
            (
                "Акцент".into(),
                Token::Color {
                    value: accent.into(),
                },
            ),
            (
                "Плакат".into(),
                Token::Color {
                    value: poster.into(),
                },
            ),
        ]
        .into(),
    };
    let theme = |name: &str| Theme {
        group: String::new(),
        name: name.into(),
        sets: vec![name.into()],
    };
    Library {
        sets: vec![
            set("Ультрафиолет", LIME, VIOLET),
            set("Коралл", "#FFB689", "#FF8D92"),
        ],
        themes: vec![theme("Ультрафиолет"), theme("Коралл")],
        active: "Ультрафиолет".into(),
        ..Library::default()
    }
}

impl Document {
    #[must_use]
    pub fn starter() -> Self {
        let mut posters = Page::new("posters", "Афиша");
        posters.layers = vec![listing(), details()];
        palette(&mut posters.layers);
        let mut sample = Page::new("sample", "Два прямоугольника");
        sample.layers.push(board(
            "board",
            "Board",
            [0.0, 0.0, 640.0, 360.0],
            "#FFFFFF",
            vec![
                block("a", [80.0, 90.0, 200.0, 180.0], VIOLET, 0.0),
                block("b", [360.0, 90.0, 200.0, 180.0], LIME, 0.0),
            ],
        ));
        let mut document = Self::new("studio", "Forma · Афиша", vec![posters, sample]);
        document.tokens = Arc::new(themes());
        document
    }
}
