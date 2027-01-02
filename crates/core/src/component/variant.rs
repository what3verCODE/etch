use super::{
    Component, Components, Definition, Kind, Layer, Operation, Properties, copy_template, new_id,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    mem::Discriminant,
    sync::Arc,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Link {
    Switch,
    Child,
    Reset,
}

impl Definition {
    /// В старых документах порядок определялся сортировкой ключей.
    pub fn ordered_properties(&self) -> impl Iterator<Item = (&String, &String)> {
        self.property_order
            .iter()
            .filter_map(|key| self.properties.get_key_value(key))
            .chain(
                self.properties
                    .iter()
                    .filter(|_| self.property_order.is_empty()),
            )
    }

    pub(super) fn valid_order(&self) -> bool {
        self.property_order.is_empty()
            || (self.property_order.len() == self.properties.len()
                && self
                    .property_order
                    .iter()
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .eq(self.properties.keys()))
    }
}

impl Components {
    /// Picks one component per value from the same variant group and library.
    /// При неполном совпадении первыми учитываются свойства в порядке автора.
    #[must_use]
    pub fn variant_options<'a>(
        &'a self,
        current: &Definition,
        property: &str,
    ) -> BTreeMap<&'a str, &'a Definition> {
        let mut choices = BTreeMap::<&str, &Definition>::new();
        let Some(group) = &current.variant_group else {
            return choices;
        };
        for main in self.mains.values() {
            let Some(other) = main.component.definition() else {
                continue;
            };
            if other.variant_group.as_ref() != Some(group) || other.library != current.library {
                continue;
            }
            let Some(value) = other.properties.get(property) else {
                continue;
            };
            let chosen = choices.entry(value).or_insert(other);
            if other.id == current.id || closer(current, property, other, chosen) {
                *chosen = other;
            }
        }
        choices
    }

    fn key(&self, source: &Arc<Layer>) -> Result<(Discriminant<Kind>, String), String> {
        let original = self.inherit(source)?;
        Ok((original.kind.shape_type(), original.name.clone()))
    }

    // Match each level by the original names, never by a locally renamed label.
    // Equal names and types are disambiguated by occurrence within that parent.
    fn matched_children<'a>(
        &self,
        layer: &'a Layer,
        target: &Layer,
    ) -> Result<Vec<Option<&'a Layer>>, String> {
        let parent = layer
            .component
            .source()
            .and_then(|id| self.source(id))
            .ok_or("missing source of variant")?;
        let mut copies = HashMap::<_, VecDeque<_>>::new();
        for child in layer.children() {
            if let Some(id) = child.component.member() {
                copies.entry(id).or_default().push_back(child.as_ref());
            }
        }
        let mut available = HashMap::<_, VecDeque<_>>::new();
        for original in parent.children() {
            let mut reference = Some(original);
            let mut previous = None;
            // Some imported copies refer to the remote layer inside a nested component.
            while let Some(node) = reference {
                previous = copies
                    .get_mut(node.id.as_str())
                    .and_then(VecDeque::pop_front);
                if previous.is_some() {
                    break;
                }
                reference = node.component.source().and_then(|id| self.source(id));
            }
            available
                .entry(self.key(original)?)
                .or_default()
                .push_back(previous);
        }
        target
            .children()
            .iter()
            .map(|child| {
                Ok(available
                    .get_mut(&self.key(child)?)
                    .and_then(VecDeque::pop_front)
                    .flatten())
            })
            .collect()
    }

    /// Проверяет цель до перестройки экземпляра и его потомков.
    pub(super) fn plan_swap(
        &self,
        root: &Layer,
        component: &str,
        operations: &mut Vec<Operation>,
    ) -> Result<(), String> {
        let target = self.main(component)?;
        if self.definition_for(root).is_none() {
            return Err(format!("not an instance root {}", root.id));
        }
        self.relink(root, target, Link::Switch, operations)
    }

    pub(super) fn relink(
        &self,
        layer: &Layer,
        target: &Layer,
        link: Link,
        out: &mut Vec<Operation>,
    ) -> Result<(), String> {
        let Component::Instance {
            source,
            overrides,
            swap_slot,
        } = &layer.component
        else {
            return Err(format!("detached child {}", layer.id));
        };
        if layer.kind.shape_type() != target.kind.shape_type() {
            return Err(format!("incompatible component type on {}", layer.id));
        }
        let retain =
            link == Link::Child && swap_slot.is_some() && self.definition_for(target).is_some();
        let component = Component::Instance {
            source: if retain {
                source.clone()
            } else {
                target.id.clone()
            },
            swap_slot: match link {
                Link::Switch => layer
                    .component
                    .member()
                    .and_then(|id| self.source(id))
                    .filter(|original| original.component.source().is_some())
                    .map(|original| original.id.clone()),
                Link::Child if retain => Some(target.id.clone()),
                _ => None,
            },
            overrides: if link == Link::Reset {
                BTreeSet::new()
            } else {
                overrides.clone()
            },
        };
        out.push(Operation::set(
            layer.id.clone(),
            Properties {
                component: Some(component),
                ..Properties::default()
            },
        ));
        if retain || (layer.children().is_empty() && target.children().is_empty()) {
            return Ok(());
        }
        let matches = self.matched_children(layer, target)?;
        let keep: HashSet<_> = matches.iter().flatten().map(|child| &child.id).collect();
        let mut current = VecDeque::new();
        for child in layer.children() {
            if keep.contains(&child.id) || child.component.source().is_none() {
                current.push_back(&child.id);
            } else {
                out.push(Operation::Delete {
                    id: child.id.clone(),
                });
            }
        }
        for (index, (source, previous)) in target.children().iter().zip(matches).enumerate() {
            if let Some(child) = previous {
                let old = current
                    .iter()
                    .position(|&id| id == &child.id)
                    .ok_or("missing variant child")?;
                current.remove(old);
                if old != 0 {
                    out.push(Operation::Reorder {
                        id: child.id.clone(),
                        index,
                    });
                }
                let nested = if link == Link::Reset {
                    Link::Reset
                } else {
                    Link::Child
                };
                self.relink(child, source, nested, out)?;
            } else {
                out.push(Operation::Insert {
                    parent: layer.id.clone(),
                    index: Some(index),
                    layer: copy_template(source, new_id()),
                });
            }
        }
        Ok(())
    }
}

fn closer(
    current: &Definition,
    property: &str,
    candidate: &Definition,
    previous: &Definition,
) -> bool {
    current
        .ordered_properties()
        .find_map(|(key, value)| {
            let a = candidate.properties.get(key) == Some(value);
            let b = previous.properties.get(key) == Some(value);
            (key != property && a != b).then_some(a)
        })
        .unwrap_or(false)
}
