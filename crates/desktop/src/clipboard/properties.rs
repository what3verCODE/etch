//! Only visual and layout preferences may leave a layer through this clipboard format.
use super::{Prepared, Read};
use crate::{Editor, worker::View};
use eframe::egui::{self, Context};
use etch_core::{
    component::Attribute,
    constraints::{Horizontal, Vertical},
    document::{Kind, Layer, Stroke, valid_id},
    edit::{Operation, Properties},
    effects::Effects,
    gradient::Fill,
    layout::{ItemLayout, Layout},
    scene::Scene,
    text::{Growth, InlineStyle, TextOptions, format_range},
    tokens::{Bindings, Slot},
};
use serde::{Deserialize, Serialize};

pub(super) const MARKER: &str = "ETCH-PROPERTIES/";
const PREFIX: &str = "ETCH-PROPERTIES/1\n";
const LIMIT: usize = 256 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Style {
    document: String,
    bindings: Bindings,
    opacity: f32,
    effects: Effects,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    fill_color_ref: String,
    fill: Option<Fill>,
    #[serde(
        default,
        skip_serializing_if = "etch_core::gradient::FillHit::is_visible"
    )]
    fill_hit: etch_core::gradient::FillHit,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    additional_fills: Vec<Fill>,
    stroke: Option<Stroke>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    additional_strokes: Vec<Stroke>,
    text: Option<Text>,
    corners: Option<Corners>,
    constraints_h: Horizontal,
    constraints_v: Vertical,
    layout: Option<Layout>,
    item: Option<ItemLayout>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Corners {
    radius: f32,
    radii: Option<[f32; 4]>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Text {
    family: String,
    size: f32,
    weight: u16,
    tracking: f32,
    line_height: f32,
    options: TextOptions,
}

impl Text {
    /// Для нового текста используются выравнивание и направление первого абзаца, оформление берётся с первого фрагмента.
    fn capture(layer: &Layer, fill: &mut Option<Fill>) -> Option<Self> {
        let Kind::Text { options, .. } = &layer.kind else {
            return None;
        };
        let first = first_run(layer);
        let paragraph = options.paragraphs.at(0);
        let style = layer.text_style()?.with(first);
        if let Some(fill) = fill {
            style.fill.clone_into(&mut fill.color);
            fill.gradient.clone_from(style.gradient);
            fill.opacity = style.fill_opacity;
        }
        let link = match first {
            Some(local)
                if changes_metrics(local) || local.case.is_some() || local.italic.is_some() =>
            {
                local.typography.clone()
            }
            _ => options.style.clone(),
        };
        Some(Self {
            family: style.family.to_owned(),
            size: style.size,
            weight: style.weight,
            tracking: style.tracking,
            line_height: style.line_height,
            options: TextOptions {
                style: link,
                align: paragraph.align.unwrap_or(options.align),
                direction: paragraph.direction.unwrap_or(options.direction),
                vertical_align: options.vertical_align,
                italic: style.italic,
                case: style.case,
                decoration: style.decoration,
                ..TextOptions::default()
            },
        })
    }

    fn apply(&self, fields: &mut Properties, growth: Growth, view: &View, same: bool) -> bool {
        let mut next = self.options.clone();
        next.growth = growth;
        let reference = next
            .style
            .as_ref()
            .filter(|_| same)
            .and_then(|id| view.state.document.typographies.get(id));
        if let Some(style) = reference {
            next.italic = style.italic;
            next.case = style.case;
        } else {
            next.style = None;
            fields.family = Some(self.family.clone());
            fields.size = Some(self.size);
            fields.weight = Some(self.weight);
            fields.tracking = Some(self.tracking);
            fields.line_height = Some(self.line_height);
        }
        fields.text_options = Some(next);
        fields.ranges = Some(Vec::new());
        self.options.style.is_some() && reference.is_none()
    }
}

const fn changes_metrics(style: &InlineStyle) -> bool {
    style.typography.is_some()
        || style.family.is_some()
        || style.size.is_some()
        || style.weight.is_some()
        || style.tracking.is_some()
        || style.line_height.is_some()
}

fn first_run(layer: &Layer) -> Option<&InlineStyle> {
    let Kind::Text { ranges, .. } = &layer.kind else {
        return None;
    };
    ranges.first().filter(|r| r.start == 0).map(|r| &r.style)
}

const fn overridden(slot: Slot, style: &InlineStyle) -> bool {
    match slot {
        Slot::Fill => style.fill.is_some() || !style.gradient.is_none(),
        Slot::FontSize => style.size.is_some(),
        Slot::FontWeight => style.weight.is_some(),
        Slot::FontFamily => style.family.is_some(),
        Slot::LineHeight => style.line_height.is_some(),
        Slot::Tracking => style.tracking.is_some(),
        Slot::Typography => changes_metrics(style),
        _ => false,
    }
}

const fn applies(fields: &Properties, slot: Slot) -> bool {
    match Attribute::for_slot(slot) {
        Attribute::Fill => fields.fill.is_some(),
        Attribute::Stroke => fields.stroke.is_some(),
        Attribute::Radius => fields.radius.is_some(),
        Attribute::Typography => fields.text_options.is_some(),
        Attribute::LayoutPadding | Attribute::LayoutGap => fields.layout.is_some(),
        Attribute::Opacity => fields.opacity.is_some(),
        _ => false,
    }
}

fn clear_inline_fill(fields: &mut Properties, layer: &Layer) -> Result<(), String> {
    if fields.fill.is_some()
        && let Kind::Text { text, ranges, .. } = &layer.kind
        && ranges.iter().any(|r| {
            r.style.fill.is_some() || r.style.fill_opacity.is_some() || !r.style.gradient.is_none()
        })
    {
        fields.ranges = Some(format_range(
            text,
            ranges,
            0..text.chars().count(),
            |style| {
                style.fill = None;
                style.gradient = etch_core::gradient::Gradient::None;
                style.fill_opacity = None;
            },
        )?);
    }
    Ok(())
}

const fn has_shape(layer: &Layer) -> bool {
    layer.combination.is_boolean()
        || !matches!(layer.kind, Kind::Group { .. } | Kind::SvgDefinitions { .. })
}

const fn has_stroke(layer: &Layer) -> bool {
    has_shape(layer) && layer.supports_additional_strokes()
}

impl Style {
    fn capture(view: &View, layer: &Layer, managed: bool) -> Result<String, String> {
        if matches!(layer.kind, Kind::SvgDefinitions { .. }) {
            return Err("У этого слоя нет оформления".into());
        }
        let mut fill = has_shape(layer).then(|| layer.primary_fill());
        let mut bindings = layer.bindings.clone();
        bindings.retain(|slot, _| {
            let applicable = match Attribute::for_slot(*slot) {
                Attribute::Opacity => true,
                Attribute::LayoutPadding | Attribute::LayoutGap => !layer.layout.is_free(),
                Attribute::Fill => has_shape(layer),
                Attribute::Stroke => has_stroke(layer),
                Attribute::Radius => layer.supports_corners(),
                Attribute::Typography => matches!(layer.kind, Kind::Text { .. }),
                _ => false,
            };
            applicable && !first_run(layer).is_some_and(|style| overridden(*slot, style))
        });
        // Grid placement and per-cell alignment belong to the destination.
        let item = ItemLayout {
            cell: None,
            align: None,
            justify: None,
            ..layer.item
        };
        let style = Self {
            bindings,
            item: (managed || !item.is_default()).then_some(item),
            layout: (!layer.layout.is_free()).then(|| layer.layout.clone()),
            document: view.state.document.id.clone(),
            opacity: layer.opacity,
            effects: layer.effects.clone(),
            fill_color_ref: layer.fill_color_ref.clone(),
            fill_hit: layer.fill_hit,
            text: Text::capture(layer, &mut fill),
            additional_fills: if fill.is_some() {
                layer.additional_fills.clone()
            } else {
                Vec::new()
            },
            fill,
            stroke: has_stroke(layer).then(|| layer.stroke.clone()),
            additional_strokes: if has_stroke(layer) {
                layer.additional_strokes.clone()
            } else {
                Vec::new()
            },
            corners: layer.supports_corners().then_some(Corners {
                radius: layer.radius,
                radii: layer.radii,
            }),
            constraints_h: layer.constraints_h,
            constraints_v: layer.constraints_v,
        };
        let mut data = PREFIX.to_owned();
        data.push_str(&serde_json::to_string(&style).map_err(|why| why.to_string())?);
        if data.len() > LIMIT {
            return Err("Свойства слоя превышают 256 КиБ".into());
        }
        Ok(data)
    }

    fn decode(data: &str) -> Result<Self, String> {
        if data.len() > LIMIT {
            return Err("Свойства слоя превышают 256 КиБ".into());
        }
        let json = data
            .strip_prefix(PREFIX)
            .ok_or("Неизвестный формат свойств Etch")?;
        let style: Self =
            serde_json::from_str(json).map_err(|why| format!("Повреждены свойства Etch: {why}"))?;
        // An invalid ramp must not be mistaken for a paint unsupported by the
        // destination. The remaining fields are validated together by Document::apply.
        if !valid_id(&style.document)
            || style.fill.as_ref().is_some_and(|fill| !fill.valid())
            || (style.fill.is_none() && !style.additional_fills.is_empty())
            || style.additional_fills.len() > Fill::MAX_ADDITIONAL
            || !style.additional_fills.iter().all(Fill::valid)
            || style.stroke.as_ref().is_some_and(|stroke| !stroke.valid())
            || (style.stroke.is_none() && !style.additional_strokes.is_empty())
            || style.additional_strokes.len() > Stroke::MAX_ADDITIONAL
            || !style.additional_strokes.iter().all(Stroke::valid)
            || style.layout.as_ref().is_some_and(Layout::is_free)
            || style.item.is_some_and(|item| {
                item.cell.is_some() || item.align.is_some() || item.justify.is_some()
            })
            || style
                .bindings
                .keys()
                .any(|slot| matches!(slot, Slot::Width | Slot::Height))
        {
            return Err("Повреждены свойства Etch".into());
        }
        Ok(style)
    }

    fn fields(&self, layer: &Layer) -> Properties {
        let mut fields = Properties {
            opacity: Some(self.opacity),
            effects: Some(self.effects.clone()),
            constraints_h: Some(self.constraints_h),
            constraints_v: Some(self.constraints_v),
            ..Properties::default()
        };
        if matches!(layer.kind, Kind::Board { .. }) {
            fields.layout.clone_from(&self.layout);
        }
        if let Some(item) = self.item {
            fields.item = Some(ItemLayout {
                cell: layer.item.cell,
                align: layer.item.align,
                justify: layer.item.justify,
                ..item
            });
        }
        if let Some(fill) = &self.fill
            && has_shape(layer)
            && (fill.image.is_none() || layer.supports_additional_fills())
            && fill.gradient.valid_for(&layer.kind)
        {
            fields.fill = Some(fill.color.clone());
            fields.fill_opacity = Some(fill.opacity);
            fields.fill_hit = Some(self.fill_hit);
            fields.gradient = Some(fill.gradient.clone());
            if layer.supports_additional_fills() {
                // Вставка заменяет весь стек, включая верхний снимок и его кадр.
                if fill.image.is_some() || layer.primary_image().is_some() {
                    fields.fill_image = Some(etch_core::media::ImageChange(fill.image.clone()));
                }
                fields.additional_fills = Some(self.additional_fills.clone());
            }
        }
        if has_stroke(layer) && self.stroke.is_some() {
            let adapt = |mut line: Stroke| {
                line.glyphs = matches!(layer.kind, Kind::Text { .. })
                    && (line.has_width() || line.glyphs || !self.additional_strokes.is_empty());
                if !layer.supports_stroke_sides() {
                    line.sides = None;
                }
                line
            };
            fields.stroke = self.stroke.clone().map(adapt);
            fields.additional_strokes =
                Some(self.additional_strokes.iter().cloned().map(adapt).collect());
        }
        if let Some(corners) = &self.corners
            && layer.supports_corners()
        {
            fields.radius = Some(corners.radius);
            fields.radii = corners.radii;
        }
        fields
    }

    fn links(&self, view: &View, layer: &Layer, fields: &mut Properties) -> bool {
        // Instances may project bindings from the main component. Only patch their
        // locally stored map, otherwise unrelated slots become overrides.
        let raw = if layer.component.source().is_some() {
            view.state.document.layer(&layer.id).unwrap_or(layer)
        } else {
            layer
        };
        let mut next = raw.bindings.clone();
        next.retain(|slot, _| !applies(fields, *slot));
        let mut detached = false;
        if !self.fill_color_ref.is_empty() && fields.fill.is_some() {
            if self.document == view.state.document.id
                && view
                    .state
                    .document
                    .colors
                    .contains_key(&self.fill_color_ref)
            {
                fields.fill_color_ref = Some(self.fill_color_ref.clone());
            } else {
                detached = true;
            }
        }
        if !self.bindings.is_empty() {
            let mut probe = layer.clone();
            if let Some(layout) = &fields.layout {
                probe.layout.clone_from(layout);
            }
            for (&slot, binding) in &self.bindings {
                if applies(fields, slot) {
                    if self.document == view.state.document.id
                        && view.tokens.bind(&mut probe, slot, binding).is_ok()
                    {
                        next.insert(slot, binding.clone());
                    } else {
                        detached = true;
                    }
                }
            }
        }
        fields.bindings = Some(next);
        detached
    }

    fn paste(&self, view: &View, page: usize, selection: &[String]) -> Result<Prepared, String> {
        if selection.len() > 4096 {
            return Err("Можно вставить свойства не более чем в 4096 слоёв".into());
        }
        let mut operations = Vec::with_capacity(selection.len());
        let mut detached = false;
        let same = self.document == view.state.document.id;
        if !same
            && self
                .fill
                .iter()
                .chain(&self.additional_fills)
                .any(|fill| fill.image.is_some())
        {
            return Err("Для переноса фотографии в другой документ скопируй слой целиком".into());
        }
        if !same
            && self
                .stroke
                .iter()
                .chain(&self.additional_strokes)
                .any(|line| line.image.is_some())
        {
            return Err(
                "Для переноса изображения обводки в другой документ скопируй слой целиком".into(),
            );
        }
        for id in selection {
            let item = view.scenes[page]
                .get(id)
                .ok_or("Выделенный слой не найден")?;
            if item.locked || matches!(item.layer.kind, Kind::SvgDefinitions { .. }) {
                return Err("В выделении есть недоступный для правки слой".into());
            }
            let mut fields = self.fields(&item.layer);
            if let (Some(text), Kind::Text { options, .. }) = (&self.text, &item.layer.kind) {
                detached |= text.apply(&mut fields, options.growth, view, same);
            } else {
                clear_inline_fill(&mut fields, &item.layer)?;
            }
            detached |= self.links(view, &item.layer, &mut fields);
            operations.push(Operation::set(id.clone(), fields));
        }
        view.state.document.apply(&operations)?;
        Ok(Prepared::Style {
            operations,
            detached,
        })
    }
}

impl Editor {
    pub(super) fn properties_menu(&mut self, ui: &mut egui::Ui, scene: &Scene) {
        let keys = crate::style::keys(ui, egui::Modifiers::COMMAND.plus(egui::Modifiers::ALT));
        let source = self.canvas.selection.len() == 1
            && self
                .selected(scene)
                .is_some_and(|item| !matches!(item.layer.kind, Kind::SvgDefinitions { .. }));
        if ui
            .add_enabled(
                source,
                egui::Button::new(format!("Копировать свойства    {keys}+C")),
            )
            .on_hover_text("Оформление одного слоя. Для текста берётся первый фрагмент.")
            .clicked()
        {
            self.copy_properties(ui.ctx());
            ui.close();
        }
        if self.can_paste_properties() {
            let editable = self.canvas.selection.iter().all(|id| {
                scene.get(id).is_some_and(|item| {
                    !item.locked && !matches!(item.layer.kind, Kind::SvgDefinitions { .. })
                })
            });
            if ui
                .add_enabled(
                    editable,
                    egui::Button::new(format!("Вставить свойства    {keys}+V")),
                )
                .on_hover_text("Применить совместимые свойства к выделенным слоям")
                .clicked()
            {
                self.request_properties(ui.ctx());
                ui.close();
            }
        }
    }

    pub(crate) fn copy_properties(&mut self, ctx: &Context) {
        let [id] = self.canvas.selection.as_slice() else {
            self.flash("Выбери один слой для копирования свойств");
            return;
        };
        if !self.actor.can_inspect() {
            return;
        }
        let id = id.clone();
        self.prepare_clipboard(ctx, move |view, page| {
            let item = view.scenes[page]
                .get(&id)
                .ok_or("Выделенный слой не найден")?;
            let managed = item
                .parent
                .is_some_and(|parent| !view.scenes[page].items[parent].layer.layout.is_free());
            Style::capture(view, &item.layer, managed).map(Prepared::Copy)
        });
    }

    fn can_paste_properties(&self) -> bool {
        self.actor.can_edit()
            && self.pending.is_none()
            && !self.canvas.selection.is_empty()
            && self.view.state.document.pages[self.page].library.is_none()
    }

    pub(crate) fn request_properties(&mut self, ctx: &Context) {
        if self.can_paste_properties() {
            self.request_clipboard(ctx, Read::Properties);
        }
    }

    pub(super) fn paste_properties(&mut self, ctx: &Context, text: String) {
        if !self.can_paste_properties() {
            return;
        }
        let selection = self.canvas.selection.clone();
        self.prepare_clipboard(ctx, move |view, page| {
            if text.len().saturating_mul(selection.len()) > super::packet::LIMIT {
                return Err("Свойства для выделения превышают 32 МиБ".into());
            }
            Style::decode(&text)?.paste(view, page, &selection)
        });
    }
}
