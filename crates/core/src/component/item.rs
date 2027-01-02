//! Свойства элемента раскладки принадлежат месту в родителе, в том числе у заменённого компонента.
use super::{Attribute, Components, Layer};
use crate::layout::ItemLayout;

impl Attribute {
    /// Старые документы хранят одно переопределение сразу для всех свойств элемента.
    pub(super) const fn item_part(self) -> bool {
        matches!(
            self,
            Self::ItemWidth
                | Self::ItemHeight
                | Self::ItemMargin
                | Self::ItemAlign
                | Self::ItemAbsolute
                | Self::ItemZIndex
                | Self::ItemMinWidth
                | Self::ItemMaxWidth
                | Self::ItemMinHeight
                | Self::ItemMaxHeight
                | Self::ItemCell
        )
    }
}

impl ItemLayout {
    /// Свойства ширины, высоты и внешних отступов меняются независимо.
    /// Выравнивание по горизонтали в Grid хранится у самой ячейки.
    pub(super) fn from_groups(get: impl Fn(Attribute) -> Self) -> Self {
        Self {
            width: get(Attribute::ItemWidth).width,
            height: get(Attribute::ItemHeight).height,
            margin: get(Attribute::ItemMargin).margin,
            align: get(Attribute::ItemAlign).align,
            absolute: get(Attribute::ItemAbsolute).absolute,
            z_index: get(Attribute::ItemZIndex).z_index,
            min_width: get(Attribute::ItemMinWidth).min_width,
            max_width: get(Attribute::ItemMaxWidth).max_width,
            min_height: get(Attribute::ItemMinHeight).min_height,
            max_height: get(Attribute::ItemMaxHeight).max_height,
            cell: get(Attribute::ItemCell).cell,
            justify: get(Attribute::ItemCell).justify,
        }
    }

    /// Сравниваем с фактическим размещением, чтобы соседнее поле не становилось локальным.
    pub fn changed_attributes(self, before: Self) -> impl Iterator<Item = Attribute> {
        [
            (Attribute::ItemWidth, self.width != before.width),
            (Attribute::ItemHeight, self.height != before.height),
            (Attribute::ItemMargin, self.margin != before.margin),
            (Attribute::ItemAlign, self.align != before.align),
            (Attribute::ItemAbsolute, self.absolute != before.absolute),
            (Attribute::ItemZIndex, self.z_index != before.z_index),
            (Attribute::ItemMinWidth, self.min_width != before.min_width),
            (Attribute::ItemMaxWidth, self.max_width != before.max_width),
            (
                Attribute::ItemMinHeight,
                self.min_height != before.min_height,
            ),
            (
                Attribute::ItemMaxHeight,
                self.max_height != before.max_height,
            ),
            (
                Attribute::ItemCell,
                self.cell != before.cell || self.justify != before.justify,
            ),
        ]
        .into_iter()
        .filter_map(|(attribute, changed)| changed.then_some(attribute))
    }
}

impl Components {
    /// Собирает текущие параметры размещения из слота и локальных правок до расчёта раскладки.
    #[must_use]
    pub fn item(&self, layer: &Layer) -> ItemLayout {
        ItemLayout::from_groups(|attr| self.origin(layer, attr).item)
    }
}
