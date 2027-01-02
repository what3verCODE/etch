//! Collapse XML whitespace across node boundaries while retaining the style of a pending space.
use super::{Element, Face, Import, InlineStyle, Space, Style, XML, paint};
use etch_core::text::TextRange;

#[derive(Clone, Default)]
struct Span<'a> {
    style: InlineStyle,
    gradient: Option<&'a str>,
}

#[derive(Default)]
pub(super) struct Content<'a> {
    pub text: String,
    pub ranges: Vec<TextRange>,
    pub origin: (f64, f64),
    count: usize,
    bytes: usize,
    space: Option<Span<'a>>,
    pub gradients: Vec<(std::ops::Range<usize>, &'a str)>,
}

impl<'a> Content<'a> {
    fn push(&mut self, value: &str, span: &Span<'a>) {
        let start = self.count;
        self.count += value.chars().count();
        self.text.push_str(value);
        if span.style == InlineStyle::default() && span.gradient.is_none() {
            return;
        }
        let previous = self
            .gradients
            .last_mut()
            .filter(|(range, _)| range.end == start);
        if let Some(last) = self.ranges.last_mut()
            && last.end == start
            && last.style == span.style
            && previous.as_ref().map(|(_, key)| *key) == span.gradient
        {
            last.end = self.count;
            if let Some((range, _)) = previous {
                range.end = self.count;
            }
        } else {
            self.ranges.push(TextRange {
                start,
                end: self.count,
                style: span.style.clone(),
            });
            if let Some(key) = span.gradient {
                self.gradients.push((start..self.count, key));
            }
        }
    }

    fn word(&mut self, value: &str, style: &Span<'a>) {
        if let Some(space) = self.space.take() {
            self.push(" ", &space);
        }
        self.push(value, style);
    }

    fn append(&mut self, value: &str, style: &Span<'a>, preserve: bool) -> Result<(), String> {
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
    ) -> Result<Content<'a>, String> {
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
        content: &mut Content<'a>,
    ) -> Result<(), String> {
        let local = Span {
            style: current.face.difference(base),
            gradient: current
                .face
                .gradient
                .filter(|id| Some(*id) != base.gradient),
        };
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
                content.append("\n", &Span::default(), true)?;
            }
            let opacity = current.opacity * paint::opacity(style.get("opacity"))?;
            let mut face = Face::resolve(&style, space, opacity)?;
            self.check_family(child, face.family);
            if face.color.is_none()
                && face.gradient.is_none()
                && style.get("fill").is_some_and(|paint| paint != "none")
            {
                self.report
                    .warn(child, "Заливка tspan (fill) заменена родительской");
                face.color = current.face.color;
                face.gradient = current.face.gradient;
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
