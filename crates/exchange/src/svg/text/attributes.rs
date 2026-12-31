//! SVG can place individual glyphs. Etch keeps a single origin for each editable line.
use super::{Element, Space, Style, length};
use crate::svg::{Report, SVG_NS, label};

impl Report {
    pub(super) fn text_child(&mut self, node: Element<'_>) -> bool {
        if !node.is_element() {
            return false;
        }
        if node.tag_name().namespace().is_some_and(|ns| ns != SVG_NS) {
            self.warn(node, "Элемент другого пространства имён пропущен");
            return false;
        }
        match node.tag_name().name() {
            "tspan" | "textPath" | "a" => true,
            "title" | "desc" | "metadata" => false,
            name => {
                self.warn(
                    node,
                    &format!("Элемент <{}> внутри текста пропущен", label(name, "?")),
                );
                false
            }
        }
    }

    pub(super) fn text_attributes(&mut self, node: Element<'_>, style: &Style<'_>) {
        if node.tag_name().name() == "text" {
            for name in [
                "rotate",
                "baseline-shift",
                "alignment-baseline",
                "writing-mode",
                "word-spacing",
            ] {
                if style.get(name).is_some() {
                    self.warn(node, &format!("Свойство text {name} пропущено"));
                }
            }
        }
        if style
            .get("font-style")
            .is_some_and(|s| !matches!(s, "italic" | "oblique" | "normal"))
        {
            self.warn(node, "Неизвестный font-style заменён прямым начертанием");
        }
        if style
            .get("font-weight")
            .is_some_and(|s| super::font_weight(s).is_none())
        {
            self.warn(node, "Неизвестный font-weight заменён обычным начертанием");
        }
        if style
            .get("text-decoration")
            .is_some_and(|s| !matches!(s, "underline" | "line-through" | "none"))
        {
            self.warn(node, "Значение text-decoration не поддерживается");
        }
    }

    pub(super) fn origin(
        &mut self,
        node: Element<'_>,
        style: &Style<'_>,
        space: Space,
        parent: (f64, f64),
    ) -> Result<(f64, f64), String> {
        let mut coordinate = |name, reference, fallback| {
            let Some(value) = style.get(name) else {
                return Ok(fallback);
            };
            let mut list = value
                .split(|c: char| c == ',' || c.is_ascii_whitespace())
                .filter(|s| !s.is_empty());
            let first = list.next().unwrap_or(value);
            if list.next().is_some() {
                self.warn(
                    node,
                    &format!("В списке {name} использована первая координата"),
                );
            }
            length(first, reference, space.em)
        };
        let x = coordinate("x", space.width, parent.0)? + coordinate("dx", space.width, 0.)?;
        let y = coordinate("y", space.height, parent.1)? + coordinate("dy", space.height, 0.)?;
        Ok((x, y))
    }

    pub(super) fn span_attributes(
        &mut self,
        node: Element<'_>,
        style: &Style<'_>,
        parent: &Style<'_>,
        first: bool,
    ) {
        self.inspect(node, style);
        self.text_attributes(node, style);
        if node.tag_name().name() == "textPath" {
            self.warn(
                node,
                "Элемент textPath перенесён без расположения по кривой",
            );
        }
        for name in style.keys() {
            if matches!(name, "x" | "y" | "dx" | "dy") {
                if !first {
                    self.warn(
                        node,
                        &format!("Позиция tspan ({name}) заменена размещением в строке"),
                    );
                }
                continue;
            }
            if matches!(
                name,
                "font-family"
                    | "font-weight"
                    | "font-style"
                    | "font-size"
                    | "letter-spacing"
                    | "text-decoration"
                    | "color"
                    | "opacity"
                    | "fill"
                    | "fill-opacity"
                    | "display"
                    | "visibility"
                    | "space"
                    | "id"
                    | "class"
                    | "style"
                    | "href"
                    | "lang"
                    | "role"
            ) || name.starts_with("aria-")
                || name.starts_with("data-")
                || style.get(name) == parent.get(name)
            {
                continue;
            }
            let name = label(name, "атрибут");
            self.warn(node, &format!("Свойство tspan {name} пропущено"));
        }
    }
}
