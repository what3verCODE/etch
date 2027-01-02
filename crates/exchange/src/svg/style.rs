//! Presentation attributes, local stylesheets, inline declarations and inheritance.
use super::{Element, Report};
use simplecss::{AttributeOperator, DeclarationTokenizer, PseudoClass, StyleSheet};
use std::{
    cell::Cell,
    collections::{BTreeMap, HashSet},
};

pub(super) struct Cascade<'a> {
    sheet: StyleSheet<'a>,
    steps: Cell<Option<usize>>,
}

#[derive(Clone, Copy)]
struct Match<'a, 'b> {
    node: Element<'a>,
    css: &'b Cascade<'a>,
}

impl simplecss::Element for Match<'_, '_> {
    fn parent_element(&self) -> Option<Self> {
        self.css.spend(1).ok()?;
        Some(Self {
            node: self.node.parent_element()?,
            ..*self
        })
    }

    fn prev_sibling_element(&self) -> Option<Self> {
        self.css.spend(1).ok()?;
        Some(Self {
            node: self.node.prev_sibling_element()?,
            ..*self
        })
    }

    fn has_local_name(&self, name: &str) -> bool {
        self.node.tag_name().name() == name
    }

    fn attribute_matches(&self, name: &str, operator: AttributeOperator<'_>) -> bool {
        self.node
            .attribute(name)
            .is_some_and(|value| operator.matches(value))
    }

    fn pseudo_class_matches(&self, class: PseudoClass<'_>) -> bool {
        class == PseudoClass::FirstChild && self.node.prev_sibling_element().is_none()
    }
}

fn inherited(name: &str) -> bool {
    matches!(
        name,
        "color"
            | "fill"
            | "fill-opacity"
            | "fill-rule"
            | "stroke"
            | "stroke-opacity"
            | "stroke-width"
            | "stroke-linecap"
            | "stroke-linejoin"
            | "stroke-dasharray"
            | "stroke-dashoffset"
            | "font-family"
            | "font-weight"
            | "font-style"
            | "direction"
            | "text-anchor"
            | "text-decoration"
            | "visibility"
    )
}

#[derive(Default)]
pub(super) struct Style<'a>(BTreeMap<&'a str, &'a str>);

impl<'a> Style<'a> {
    pub fn keys(&self) -> impl Iterator<Item = &'a str> + '_ {
        self.0.keys().copied()
    }

    pub fn get(&self, name: &str) -> Option<&'a str> {
        self.0.get(name).copied()
    }
}

impl<'a> Cascade<'a> {
    pub fn new(root: Element<'a>, report: &mut Report) -> Result<Self, String> {
        let mut sheet = StyleSheet::new();
        let mut total = 0;
        for node in root
            .descendants()
            .filter(|n| n.tag_name().name() == "style")
        {
            let raw = node.text().unwrap_or_default();
            total += raw.len();
            if total > 65_536
                || raw
                    .split('}')
                    .filter_map(|s| s.split_once('{'))
                    .any(|(s, _)| s.len() > 512)
                || raw.matches(',').count() > 512
            {
                return Err("Слишком сложная таблица стилей SVG".into());
            }
            if raw.contains('@') {
                report.warn(node, "Директивы CSS и внешние шрифты не загружаются");
            }
            sheet.parse_more(raw);
            if sheet.rules.len() > 512 {
                return Err("Слишком много правил CSS в SVG".into());
            }
        }
        Ok(Self {
            sheet,
            steps: Cell::new(Some(4_000_000)),
        })
    }

    fn spend(&self, count: usize) -> Result<(), &'static str> {
        self.steps
            .set(self.steps.get().and_then(|n| n.checked_sub(count)));
        self.check_limit()
    }

    pub fn check_limit(&self) -> Result<(), &'static str> {
        self.steps
            .get()
            .map(|_| ())
            .ok_or("Слишком много сопоставлений CSS в SVG")
    }

    pub fn resolve(&self, node: Element<'a>, parent: &Style<'a>) -> Result<Style<'a>, String> {
        let mut values = BTreeMap::new();
        for (&key, &value) in &parent.0 {
            if inherited(key) {
                values.insert(key, value);
            }
        }
        for attr in node.attributes() {
            if attr.value() != "inherit" {
                values.insert(attr.name(), attr.value().trim());
            }
        }
        let mut important = HashSet::new();
        let mut assign = |name: &'a str, value: &'a str, priority: bool| {
            if priority {
                important.insert(name);
            } else if important.contains(name) {
                return;
            }
            if value == "inherit" {
                if let Some(inherited) = parent.get(name)
                    && !matches!(name, "font-size" | "letter-spacing")
                {
                    values.insert(name, inherited);
                } else {
                    values.remove(name);
                }
            } else {
                values.insert(name, value.trim());
            }
        };
        let element = Match { node, css: self };
        for rule in &self.sheet.rules {
            self.spend(1)?;
            if rule.selector.matches(&element) {
                self.spend(rule.declarations.len())?;
                for decl in &rule.declarations {
                    assign(decl.name, decl.value, decl.important);
                }
            }
        }
        if let Some(inline) = node.attribute("style") {
            if inline.len() > 65_536 {
                return Err("Слишком длинный стиль SVG".into());
            }
            for decl in DeclarationTokenizer::from(inline) {
                self.spend(1)?;
                assign(decl.name, decl.value, decl.important);
            }
        }
        Ok(Style(values))
    }
}
