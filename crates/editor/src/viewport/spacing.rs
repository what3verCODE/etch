//! Ручки внутренних отступов, промежутков и полей выбранного ребёнка Flex.
use crate::{
    After, Editor,
    canvas::{
        Frame, Gesture,
        spacing::{Field, Side, Spacing},
    },
    panels::decimal,
};
use eframe::egui::{self, Align2, Color32, CursorIcon, FontId, Pos2, Rect, Ui, vec2};
use etch_core::{
    document::{Bounds, Layer},
    edit::{Operation, Properties},
    layout::{Direction, Layout},
    scene::{Item, Scene},
    transform::Transform,
};

const DISTANCE: Color32 = Color32::from_rgb(255, 111, 224);
const MARGIN: Color32 = Color32::from_rgb(245, 169, 27);

struct Band {
    target: Field,
    rect: Rect,
}

impl Band {
    /// Размер ручки в экранных пикселях не зависит от масштаба камеры.
    fn handle(&self) -> Rect {
        let size = if self.target.horizontal() {
            vec2(2., (self.rect.height() * 0.5).min(30.))
        } else {
            vec2((self.rect.width() * 0.5).min(20.), 2.)
        };
        Rect::from_center_size(self.rect.center(), size)
    }

    /// Внешнее поле целиком доступно для изменения. Внутри доски можно двигать саму доску.
    fn hit(&self, pos: Pos2) -> bool {
        self.rect.contains(pos)
            && (matches!(self.target, Field::Margin(_)) || self.handle().contains(pos))
    }
}

/// Отступы лежат внутри контейнера, поля ребёнка выходят за соответствующую сторону.
fn edges(layer: &Layer, margin: bool, add: &mut impl FnMut(Field, Bounds)) {
    let (w, h) = (layer.bounds.width, layer.bounds.height);
    for side in Side::ALL {
        let target = if margin {
            Field::Margin(side)
        } else {
            Field::Padding(side)
        };
        let Some(n) = target.value(layer) else {
            continue;
        };
        let start = if margin { -n } else { 0. };
        let end = if margin { 0. } else { n };
        let rect = match side {
            Side::Left => Bounds::new(start, 0., n, h),
            Side::Right => Bounds::new(w - end, 0., n, h),
            Side::Top => Bounds::new(0., start, w, n),
            Side::Bottom => Bounds::new(0., h - end, w, n),
        };
        add(target, rect);
    }
}

/// Формирует полосы вдоль строк и между ними в локальных осях контейнера.
fn gaps(layer: &Layer, direction: Direction, wrap: bool, add: &mut impl FnMut(Field, Bounds)) {
    let Some(settings) = layer.layout.settings() else {
        return;
    };
    let row = direction.horizontal();
    let axes = |b: Bounds| {
        if row {
            b
        } else {
            Bounds::new(b.y, b.x, b.height, b.width)
        }
    };
    let pad = settings.padding;
    let interior = axes(Bounds::new(
        pad.left,
        pad.top,
        layer.bounds.width - pad.left - pad.right,
        layer.bounds.height - pad.top - pad.bottom,
    ));
    let (along, across) = if row {
        (Field::ColumnGap, Field::RowGap)
    } else {
        (Field::RowGap, Field::ColumnGap)
    };
    let mut children: Vec<_> = layer
        .children()
        .iter()
        .filter(|item| !item.hidden && !item.item.absolute)
        .map(|child| {
            let b = child.transform.extent(child.bounds);
            let margin = child.item.margin;
            axes(Bounds::new(
                b.x - margin.left,
                b.y - margin.top,
                b.width + margin.left + margin.right,
                b.height + margin.top + margin.bottom,
            ))
        })
        .collect();
    if !direction.reverse() {
        children.reverse();
    }
    let mut lines = children.chunk_by(|a, b| !wrap || b.x > a.x).peekable();
    while let Some(line) = lines.next() {
        let Some(bounds) = line.iter().copied().reduce(Bounds::union) else {
            continue;
        };
        let gap = along.value(layer).unwrap_or_default();
        for pair in line.windows(2) {
            let child = pair[0];
            add(
                along,
                axes(Bounds::new(
                    child.x + child.width,
                    bounds.y,
                    gap,
                    bounds.height,
                )),
            );
        }
        if lines.peek().is_some() {
            let gap = across.value(layer).unwrap_or_default();
            add(
                across,
                axes(Bounds::new(
                    interior.x,
                    bounds.y + bounds.height,
                    interior.width,
                    gap,
                )),
            );
        }
    }
}

impl Editor {
    /// В Penpot ручки появляются при одиночном выборе без поворота и без другого жеста.
    fn spacing_bands<'a, 'b>(
        &'a self,
        scene: &'b Scene,
        area: Rect,
    ) -> Option<(&'b Item, &'a Layer, Vec<Band>)>
    where
        'b: 'a,
    {
        if self.canvas.pending.is_some() || self.inline.is_some() || self.assets.drag.is_some() {
            return None;
        }
        let item = self.selected(scene)?;
        let frame = self.selection_frame(scene)?;
        if frame.transform.rotation != 0. {
            return None;
        }
        let layer = match &self.canvas.gesture {
            Some(Gesture::Spacing(drag)) if drag.next.id == item.layer.id => &drag.next,
            None => &item.layer,
            _ => return None,
        };
        let mut bands = Vec::new();
        let mut add = |target, bounds: Bounds| {
            if bounds.width > 0. && bounds.height > 0. {
                let world = frame.child(Frame {
                    bounds,
                    transform: Transform::default(),
                });
                let rect = self.canvas.screen(area, world.bounds);
                if area.intersects(rect) {
                    bands.push(Band { target, rect });
                }
            }
        };
        if let Layout::Flex {
            direction, wrap, ..
        } = layer.layout
        {
            edges(layer, false, &mut add);
            gaps(layer, direction, wrap, &mut add);
        }
        if item.managed(scene)
            && item
                .parent
                .is_some_and(|p| matches!(scene.items[p].layer.layout, Layout::Flex { .. }))
        {
            edges(layer, true, &mut add);
        }
        Some((item, layer, bands))
    }

    /// Между ручками сохраняется обычный выбор и перенос слоёв.
    fn spacing_at<'a>(&self, scene: &'a Scene, area: Rect, pos: Pos2) -> Option<(&'a Item, Field)> {
        let (item, _, bands) = self.spacing_bands(scene, area)?;
        let hit = bands.into_iter().rev().find(|b| b.hit(pos))?;
        Some((item, hit.target))
    }

    /// Применяет курсор только к самой ручке.
    pub(super) fn spacing_cursor(&self, scene: &Scene, area: Rect, pos: Pos2) -> CursorIcon {
        self.spacing_at(scene, area, pos)
            .map_or(CursorIcon::Default, |(_, field)| field.cursor())
    }

    /// Нажатие сохраняет начальную проекцию и ревизию, без записи в документ.
    pub(super) fn begin_spacing(&mut self, scene: &Scene, area: Rect, pos: Pos2) -> bool {
        let Some((item, target)) = self.spacing_at(scene, area, pos) else {
            return false;
        };
        let Some(drag) = Spacing::begin(item, target, pos, self.view.state.revision) else {
            return false;
        };
        self.canvas.gesture = Some(Gesture::Spacing(Box::new(drag)));
        true
    }

    /// Записывает все затронутые стороны одной операцией и сохраняет остальные привязки.
    pub(super) fn finish_spacing(&mut self, scene: &Scene) {
        let Some(Gesture::Spacing(drag)) = self.canvas.gesture.take() else {
            return;
        };
        let Some(old) = scene.get(&drag.next.id) else {
            return;
        };
        let operation = if !drag.edited.is_empty() {
            self.spacing_edit(&old.layer, drag.next.layout.clone(), &drag.edited)
        } else if old.layer.item.margin != drag.next.item.margin {
            Operation::set(
                drag.next.id.clone(),
                Properties {
                    item: Some(drag.next.item),
                    ..Properties::default()
                },
            )
        } else {
            return;
        };
        let base = drag.base;
        self.canvas.pending = Some(Gesture::Spacing(drag));
        self.edit_at(base, "Изменить отступ", vec![operation], After::Stay);
    }

    /// Стороны с общей величиной подсвечиваются вместе, число следует за указателем.
    pub(super) fn paint_spacing(&self, ui: &Ui, scene: &Scene) {
        if egui::Popup::is_any_open(ui.ctx()) {
            return;
        }
        let Some((pos, keys)) =
            ui.input(|input| Some((input.pointer.hover_pos()?, input.modifiers)))
        else {
            return;
        };
        let area = ui.max_rect();
        let Some((_, layer, bands)) = self.spacing_bands(scene, area) else {
            return;
        };
        let target = match &self.canvas.gesture {
            Some(Gesture::Spacing(drag)) => drag.target,
            _ if area.contains(pos) => {
                let Some(band) = bands.iter().rev().find(|b| b.rect.contains(pos)) else {
                    return;
                };
                band.target
            }
            _ => return,
        };
        let Some(value) = target.value(layer) else {
            return;
        };
        let color = if matches!(target, Field::Margin(_)) {
            MARGIN
        } else {
            DISTANCE
        };
        let selected = target.selected(keys);
        for band in bands.iter().filter(|b| selected.contains(&b.target)) {
            ui.painter()
                .rect_filled(band.rect, 0, color.gamma_multiply(0.25));
            if !matches!(target, Field::Margin(_)) {
                ui.painter().rect_filled(band.handle(), 0, color);
            }
        }
        let label = Rect::from_min_size(pos - vec2(0., 40.), vec2(40., 20.));
        ui.painter().rect_filled(label, 4, color);
        ui.painter().text(
            label.center(),
            Align2::CENTER_CENTER,
            decimal(value),
            FontId::proportional(11.),
            Color32::WHITE,
        );
    }
}
