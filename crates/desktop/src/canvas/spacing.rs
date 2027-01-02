//! Один жест отступа меняет одну сторону, пару либо все стороны Flex.
use super::preview::FlowPreview;
use eframe::egui::{CursorIcon, Modifiers, Pos2};
use etch_core::{
    document::{Bounds, Layer},
    layout::{Edges, Sizing},
    scene::{Item, Scene},
    tokens::Slot,
};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Top,
    Right,
    Bottom,
    Left,
}

impl Side {
    pub const ALL: [Self; 4] = [Self::Top, Self::Right, Self::Bottom, Self::Left];

    /// Возвращает число для выбранной стороны внутренних или внешних отступов.
    const fn get(self, edges: &mut Edges) -> &mut f32 {
        match self {
            Self::Left => &mut edges.left,
            Self::Top => &mut edges.top,
            Self::Right => &mut edges.right,
            Self::Bottom => &mut edges.bottom,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Padding(Side),
    Margin(Side),
    ColumnGap,
    RowGap,
}

impl Field {
    /// Каждая пара противоположных сторон меняется вдоль одной оси.
    pub const fn horizontal(self) -> bool {
        matches!(
            self,
            Self::Padding(Side::Right | Side::Left)
                | Self::Margin(Side::Right | Side::Left)
                | Self::ColumnGap
        )
    }

    /// Показывает направление движения над узкой ручкой либо внешним полем.
    pub const fn cursor(self) -> CursorIcon {
        if self.horizontal() {
            CursorIcon::ResizeHorizontal
        } else {
            CursorIcon::ResizeVertical
        }
    }

    /// Привязка может быть у промежутка либо внутреннего отступа.
    const fn slot(self) -> Option<Slot> {
        match self {
            Self::Margin(_) => None,
            Self::Padding(Side::Top) => Some(Slot::PaddingTop),
            Self::Padding(Side::Right) => Some(Slot::PaddingRight),
            Self::Padding(Side::Bottom) => Some(Slot::PaddingBottom),
            Self::Padding(Side::Left) => Some(Slot::PaddingLeft),
            Self::ColumnGap => Some(Slot::ColumnGap),
            Self::RowGap => Some(Slot::RowGap),
        }
    }

    /// Число под указателем берётся из проекции, где уже применены токены.
    pub fn value(self, layer: &Layer) -> Option<f32> {
        if let Self::Margin(side) = self {
            let mut margin = layer.item.margin;
            return Some(*side.get(&mut margin));
        }
        let mut settings = *layer.layout.settings()?;
        self.slot()?.spacing(&mut settings).copied()
    }

    /// Отдельный промежуток всегда изменяется только по своей оси.
    pub fn selected(self, keys: Modifiers) -> Vec<Self> {
        let field: fn(Side) -> Self = match self {
            Self::Margin(_) => Self::Margin,
            Self::Padding(_) => Self::Padding,
            Self::ColumnGap | Self::RowGap => return vec![self],
        };
        Side::ALL
            .into_iter()
            .map(field)
            .filter(|other| {
                keys.alt
                    || *other == self
                    || (keys.shift && other.horizontal() == self.horizontal())
            })
            .collect()
    }

    /// У растущего по содержимому контейнера правое и нижнее поля увеличиваются наружу.
    fn change(self, layer: &Layer, (x, y): (f32, f32)) -> f32 {
        match self {
            Self::Padding(Side::Right) if layer.item.width != Sizing::Hug => -x,
            Self::Padding(Side::Bottom) if layer.item.height != Sizing::Hug => -y,
            _ if self.horizontal() => x,
            _ => y,
        }
    }
}

pub struct Spacing {
    pub base: u64,
    pub target: Field,
    pub next: Arc<Layer>,
    pub edited: Vec<Slot>,
    start: Pos2,
    initial: f32,
    last: Option<(u32, bool, bool)>,
    pub(super) flow: FlowPreview,
}

impl Spacing {
    /// Запоминает величину до первого движения, чтобы каждый кадр считался от одной точки.
    pub fn begin(item: &Item, target: Field, start: Pos2, base: u64) -> Option<Self> {
        Some(Self {
            base,
            target,
            next: Arc::clone(&item.layer),
            edited: Vec::new(),
            start,
            initial: target.value(&item.layer)?,
            last: None,
            flow: FlowPreview::default(),
        })
    }

    /// Во время жеста и до подтверждения записи соседи остаются на рассчитанных местах.
    pub fn bounds(&self, item: &Item) -> Bounds {
        self.flow.bounds(item).unwrap_or(item.bounds)
    }

    /// Пересчитывает ветвь только при смене числа либо состава затронутых сторон.
    pub fn motion(
        &mut self,
        scene: &Scene,
        point: Pos2,
        zoom: f32,
        keys: Modifiers,
    ) -> Result<(), String> {
        let item = scene.get(&self.next.id).ok_or("Слой уже удалён")?;
        let delta = (point - self.start) / zoom;
        let local = item.transform.inverse().vector((delta.x, delta.y));
        let amount = self.target.change(&item.layer, local);
        let value = if amount == 0. {
            self.initial
        } else {
            (self.initial + amount).clamp(0., 100_000.).trunc()
        };
        let state = Some((value.to_bits(), keys.alt, keys.shift));
        if self.last == state {
            return Ok(());
        }
        self.last = state;
        self.flow.clear();
        self.edited.clear();
        self.next = Arc::clone(&item.layer);
        if value.to_bits() == self.initial.to_bits() {
            return Ok(());
        }
        let mut layer = (*item.layer).clone();
        for field in self.target.selected(keys) {
            if let Field::Margin(side) = field {
                *side.get(&mut layer.item.margin) = value;
            } else if let Some(slot) = field.slot()
                && let Some(number) = layer.layout.settings_mut().and_then(|s| slot.spacing(s))
                && number.to_bits() != value.to_bits()
            {
                *number = value;
                self.edited.push(slot);
            }
        }
        if !self.edited.is_empty() {
            layer = layer.preview_layout()?;
        }
        self.next = self.flow.arrange(scene, item, layer)?;
        Ok(())
    }
}
