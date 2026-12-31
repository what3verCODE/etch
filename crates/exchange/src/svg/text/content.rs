//! Collapse XML whitespace across node boundaries while retaining the style of a pending space.
use super::{Element, Face, Import, InlineStyle, Space, Style, XML, paint};
use etch_core::text::TextRange;

#[derive(Default)]
pub(super) struct Content {
    pub text: String,
    pub ranges: Vec<TextRange>,
    pub origin: (f64, f64),
    count: usize,
    bytes: usize,
    space: Option<InlineStyle>,
}

impl Content {
    fn push(&mut self, value: &str, style: &InlineStyle) {
        let start = self.count;
        self.count += value.chars().count();
        self.text.push_str(value);
        if *style == InlineStyle::default() {
            return;
        }
        if let Some(last) = self.ranges.last_mut()
            && last.end == start
            && last.style == *style
        {
            last.end = self.count;
        } else {
            self.ranges.push(TextRange {
                start,
                end: self.count,
                style: style.clone(),
            });
        }
    }

    fn word(&mut self, value: &str, style: &InlineStyle) {
        if let Some(space) = self.space.take() {
            self.push(" ", &space);
        }
        self.push(value, style);
    }

    fn append(&mut self, value: &str, style: &InlineStyle, preserve: bool) -> Result<(), String> {
        self.bytes += value.len();
        if self.bytes > 65_536 {
            return Err("Текст SVG превышает 64 КиБ".into());
        }
        if preserve {
            self.word(value, style);
        } else {
            let separators = [' ', '\n', '\r', '\t'];
            for token in value.split_inclusive(separators) {
                let word = token.trim_end_matches(separators);
                if !word.is_empty() {
                    self.word(word, style);
                }
                if token != word
                    && !self.text.is_empty()
                    && !self.text.ends_with('\n')
                    && self.space.is_none()
                {
                    self.space = Some(style.clone());
                }
            }
        }
        Ok(())
    }
}

struct Context<'a, 'b> {
    space: Space,
    origin: (f64, f64),
    style: &'b Style<'a>,
    face: Face<'a>,
    opacity: f32,
}

impl<'a> Import<'a> {
    pub(super) fn content(
        &mut self,
        node: Element<'a>,
        space: Space,
        style: &Style<'a>,
        base: Face<'a>,
    ) -> Result<Content, String> {
        let mut content = Content::default();
        let origin = self.report.origin(node, style, space, (0., 0.))?;
        self.append_text(
            node,
            base,
            &Context {
                space,
                origin,
                style,
                face: base,
                opacity: 1.,
            },
            &mut content,
        )?;
        if crate::fragments::align_graphemes(&content.text, &mut content.ranges) {
            self.report.warn(
                node,
                "Стили tspan внутри одной графемы различались, применён стиль первого символа",
            );
        }
        Ok(content)
    }

    fn append_text(
        &mut self,
        node: Element<'a>,
        base: Face<'a>,
        current: &Context<'a, '_>,
        content: &mut Content,
    ) -> Result<(), String> {
        let local = current.face.difference(base);
        let preserve =
            node.ancestors().find_map(|p| p.attribute((XML, "space"))) == Some("preserve");
        for child in node.children() {
            let first = content.text.is_empty();
            if child.is_text() {
                content.append(child.text().unwrap_or_default(), &local, preserve)?;
                if first {
                    content.origin = current.origin;
                }
                continue;
            }
            if !self.report.text_child(child) {
                continue;
            }
            let style = self.css.resolve(child, current.style)?;
            self.report
                .span_attributes(child, &style, current.style, first);
            if style.get("display") == Some("none") {
                continue;
            }
            let space = current.space.typography(&style)?;
            let origin = if first {
                self.report.origin(child, &style, space, current.origin)?
            } else {
                current.origin
            };
            if (child.has_attribute("y") || child.has_attribute("dy") && child.has_attribute("x"))
                && !content.text.is_empty()
            {
                content.space = None;
                content.append("\n", &InlineStyle::default(), true)?;
            }
            let opacity = current.opacity * paint::opacity(style.get("opacity"))?;
            let mut face = Face::resolve(&style, space, opacity)?;
            self.check_family(child, face.family);
            if face.color.is_none() && style.get("fill").is_some_and(|paint| paint != "none") {
                self.report
                    .warn(child, "Заливка tspan (fill) заменена родительской");
                face.color = current.face.color;
                face.alpha = current.face.alpha;
            }
            if matches!(style.get("visibility"), Some("hidden" | "collapse")) {
                face.alpha = 0.;
            }
            self.append_text(
                child,
                base,
                &Context {
                    space,
                    origin,
                    style: &style,
                    face,
                    opacity,
                },
                content,
            )?;
        }
        Ok(())
    }
}
