//! Передача локальных свойств копии в основной компонент.
use super::{Attribute, Component, Components, Layer, Operation, Properties, inherit_values};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    sync::Arc,
};

impl Components {
    /// Изменяется ближайший основной компонент, а не все источники его вложенных экземпляров.
    pub(crate) fn plan_update(
        &self,
        root: &Layer,
        out: &mut Vec<Operation>,
        replacements: &mut Vec<Operation>,
    ) -> Result<(), String> {
        let Component::Instance {
            source,
            swap_slot: None,
            ..
        } = &root.component
        else {
            return Err("expected a component copy".into());
        };
        let main = self
            .source(source)
            .filter(|main| {
                main.component
                    .definition()
                    .is_some_and(|definition| definition.library.is_none())
            })
            .ok_or("expected an instance of a local component")?;
        let mut plan = Plan {
            library: self,
            edits: out,
            replacements,
        };
        plan.visit(root, main, false)
    }
}

struct Plan<'a> {
    library: &'a Components,
    edits: &'a mut Vec<Operation>,
    replacements: &'a mut Vec<Operation>,
}

impl Plan<'_> {
    /// После замены в оригинале копия и новый слот ссылаются на один исходный компонент.
    fn visit(
        &mut self,
        layer: &Layer,
        target: &Arc<Layer>,
        inside_swap: bool,
    ) -> Result<(), String> {
        let Component::Instance {
            source,
            overrides,
            swap_slot,
        } = &layer.component
        else {
            return Err("missing component link".into());
        };
        if swap_slot.is_some() && target.component.source() != Some(source.as_str()) {
            let info = self
                .library
                .definition_for(layer)
                .ok_or("missing replacement component")?;
            self.replacements.push(Operation::SwapComponent {
                id: target.id.clone(),
                component: info.id.clone(),
            });
            return Ok(());
        }
        let reconnect = inside_swap || swap_slot.is_some();
        let mut attributes = overrides.clone();
        if target.component.definition().is_some() {
            // Координаты копии на её странице не задают положение основного компонента.
            attributes.remove(&Attribute::X);
            attributes.remove(&Attribute::Y);
        }
        if !attributes.is_empty() {
            transfer(layer, target, &attributes, self.edits);
        }
        if reconnect {
            // После переноса локальной замены новые изменения снова приходят через основную карточку.
            self.edits.push(Operation::set(
                layer.id.clone(),
                Properties {
                    component: Some(Component::Instance {
                        source: target.id.clone(),
                        swap_slot: None,
                        overrides: BTreeSet::new(),
                    }),
                    ..Properties::default()
                },
            ));
        } else if !attributes.is_empty() {
            self.edits.push(Operation::set(
                layer.id.clone(),
                Properties {
                    overrides: attributes.iter().map(|&attr| (attr, false)).collect(),
                    ..Properties::default()
                },
            ));
        }
        self.children(layer, target, reconnect)
    }

    /// В обычной ветви ссылки указывают на слои карточки, в заменённой — на слои новой кнопки.
    fn children(&mut self, layer: &Layer, target: &Layer, reconnect: bool) -> Result<(), String> {
        if layer.children().is_empty() {
            return Ok(());
        }
        let mut children = HashMap::new();
        for child in target.children() {
            let id = if reconnect {
                child.component.member().unwrap_or(&child.id)
            } else {
                &child.id
            };
            children.insert(id, child);
        }
        let mut seen = HashSet::new();
        for child in layer.children() {
            let Some(id) = child.component.member() else {
                continue;
            };
            if let Some(original) = children.get(id) {
                if !seen.insert(id) {
                    return Err("multiple layers refer to the same component slot".into());
                }
                self.visit(child, original, reconnect)?;
            } else if reconnect {
                // Неполная перепривязка оставила бы у вложенного слоя чужой источник.
                return Err("missing layer in the replacement slot".into());
            }
        }
        Ok(())
    }
}

/// До подстановки текущей темы переносим переопределённые группы и восстанавливаем наследование.
fn transfer(
    layer: &Layer,
    target: &Arc<Layer>,
    attributes: &BTreeSet<Attribute>,
    out: &mut Vec<Operation>,
) {
    let mut next = Arc::clone(target);
    inherit_values(&mut next, layer, layer, |attr| attr.marked(attributes));
    let mut fields = Properties::frozen(target, &next);
    fields.component = None;
    // Обычное редактирование размера и заливки меняет смежные свойства автоматически.
    if fields.width.is_some() || fields.height.is_some() {
        fields.item = Some(next.item);
    }
    if fields.fill.is_some() {
        fields.gradient = Some(next.gradient.clone());
    }
    if !next.bindings.is_empty() {
        fields.bindings = Some(next.bindings.clone());
    }
    if target.component.source().is_some() {
        // Связь с исходной кнопкой сохраняется, локальные свойства получает вложенная кнопка карточки.
        fields.overrides = attributes.iter().map(|&attr| (attr, true)).collect();
    }
    if fields != Properties::default() {
        out.push(Operation::set(target.id.clone(), fields));
    }
}
