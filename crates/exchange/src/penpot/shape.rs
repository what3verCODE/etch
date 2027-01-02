use super::Tree;
use etch_core::combination::Combination;
use etch_core::document::{Bounds, Kind, Layer};
use etch_core::transform::Transform;
use serde::Deserialize;
use serde_json::Value;

#[derive(Clone, Copy, Default)]
pub(super) struct Frame<'a> {
    group: Option<&'a Value>,
    bounds: Bounds,
    transform: Transform,
}

impl Frame<'_> {
    fn relative(self, parent: Self) -> Self {
        let inverse = parent.transform.inverse();
        let mut bounds = inverse.place(parent.bounds, self.bounds);
        bounds.x -= parent.bounds.x;
        bounds.y -= parent.bounds.y;
        Self {
            bounds,
            transform: inverse.compose(self.transform),
            ..self
        }
    }
}

#[derive(Deserialize)]
struct Geometry {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

impl Geometry {
    fn bounds(&self, path: bool) -> Bounds {
        let axis = |origin: f32, length: f32| {
            if path && (0.0..0.01).contains(&length) {
                (origin - (0.01 - length) / 2., 0.01)
            } else {
                (origin, length)
            }
        };
        let (x, width) = axis(self.x, self.width);
        let (y, height) = axis(self.y, self.height);
        Bounds::new(x, y, width, height)
    }
}

fn is_operand(layer: &Layer) -> bool {
    match &layer.kind {
        Kind::SvgDefinitions { .. } => false,
        Kind::Group { children } if layer.combination.is_plain() => {
            children.iter().all(|l| is_operand(l))
        }
        _ => true,
    }
}

fn empty_definitions(source: &Value) -> bool {
    source["content"]["tag"] == "defs"
        && source["content"]["content"]
            .as_array()
            .is_some_and(Vec::is_empty)
        && source["content"]["attrs"]
            .as_object()
            .is_some_and(serde_json::Map::is_empty)
        && source["svgDefs"]
            .as_object()
            .is_none_or(serde_json::Map::is_empty)
}

impl<R: std::io::Read + std::io::Seek> Tree<'_, R> {
    pub(super) fn layer(
        &mut self,
        source: &Value,
        id: &str,
        parent: Frame<'_>,
        depth: u8,
    ) -> Result<Layer, String> {
        let name = source["name"].as_str().ok_or("missing layer name")?;
        let geometry = Geometry::deserialize(source)
            .or_else(|_| Geometry::deserialize(&source["selrect"]))
            .map_err(|_| format!("invalid geometry for {id}"))?;
        let frame = Frame {
            group: (source["type"] == "group").then_some(source),
            bounds: geometry.bounds(source["type"] == "path"),
            transform: self.orientation(id, source)?,
        };
        let Frame {
            bounds, transform, ..
        } = frame.relative(parent);
        let children = self.children(source, frame, depth)?;
        let base = super::svg::paint(source, parent.group);
        let mut paint = base;
        let mut mixed_colors = false;
        let (mut fill, mut fill_opacity) = self.primary_color(id, base);
        let mut lines = None;
        let kind = match source["type"].as_str().ok_or("missing shape type")? {
            "frame" => Kind::Board { children },
            "group" | "bool" => Kind::Group { children },
            "svg-raw"
                if !children.is_empty()
                    && matches!(source["content"]["tag"].as_str(), Some("defs" | "style")) =>
            {
                Kind::Group { children }
            }
            _ if !children.is_empty() => return Err(format!("invalid children of {id}")),
            "rect" | "image" => self.picture(id, source),
            "svg-raw" if empty_definitions(source) => {
                self.report.svg_definitions += 1;
                Kind::SvgDefinitions { stylesheet: None }
            }
            "svg-raw" if source["content"].is_string() => {
                self.issue(
                    id,
                    "Исходный CSS сохранён без выполнения. Проверьте заливки и обводки SVG",
                );
                self.report.svg_definitions += 1;
                Kind::SvgDefinitions {
                    stylesheet: source["content"].as_str().map(Into::into),
                }
            }
            "path" => self.path(id, source, frame),
            "circle" => Kind::Ellipse,
            "text" => {
                let label = self.text(id, source, frame.bounds)?;
                paint = label.paint;
                mixed_colors = label.mixed_colors;
                fill = first_fill(paint).map(hex_color).or(fill);
                fill_opacity =
                    number(&label.paint["fills"][0]["fillOpacity"]).unwrap_or(fill_opacity);
                lines = label.lines;
                label.kind
            }
            shape => {
                self.issue(id, &format!("Тип {shape} заменён прямоугольником"));
                Kind::Rectangle
            }
        };
        let combination = self.combination(id, source, &kind);
        let fill_image = self.figure_photo(id, source, &kind, combination.is_boolean());
        if fill_image.is_some()
            || matches!(kind, Kind::Image { .. })
            || (matches!(kind, Kind::Group { .. }) && !combination.is_boolean())
        {
            fill.get_or_insert_with(|| "#FFFFFF".to_owned());
        }
        let gradient = self.primary_gradient(paint, &kind, id, fill_image.is_some());
        if fill.is_none() && gradient.is_none() {
            fill_opacity = 0.;
        }
        let mut layer = Layer::new(id, name, kind, bounds, fill.as_deref().unwrap_or("#000000"));
        layer.combination = combination;
        if let Some(lines) = lines {
            layer.remember_lines(lines);
        }
        if layer.measured.is_none() && matches!(layer.kind, Kind::Text { .. }) {
            self.typesetter.measure_within(&mut layer)?;
        }
        layer.transform = transform;
        layer.gradient = gradient;
        layer.fill_image = fill_image;
        self.color_reference(&mut layer, paint, mixed_colors);
        self.additional_fills(&mut layer, base);
        layer.effects = self.effects(id, source);
        layer.fill_opacity = fill_opacity;
        resolve_fill_hit(&mut layer, fill.is_some());
        layer.opacity = number(&source["opacity"]).unwrap_or(1.);
        self.strokes(&mut layer, &source["strokes"]);
        self.corners(&mut layer, source);
        self.visibility(&mut layer, source);
        self.grids(&mut layer, &source["grids"]);
        self.exports(&mut layer, &source["exports"]);
        self.constraints(&mut layer, source);
        self.layout(&mut layer, source);
        self.bind_tokens(&mut layer, &source["appliedTokens"]);
        self.component(&mut layer, source);
        Ok(layer)
    }

    fn color_reference(&mut self, layer: &mut Layer, paint: &Value, mixed: bool) {
        let primary = &paint["fills"][0];
        if !mixed && !primary["fillColorRefId"].is_null() {
            let file = primary["fillColorRefFile"].as_str().unwrap_or(self.file);
            let owner = self
                .report
                .library_links
                .get(file)
                .map_or(file, String::as_str);
            if let Some(id) = primary["fillColorRefId"].as_str()
                && let Some(key) = self.colors.get(owner).and_then(|keys| keys.get(id))
                && layer.gradient.is_none()
                && layer.primary_image().is_none()
            {
                layer.fill_color_ref.clone_from(key);
            } else {
                self.issue(&layer.id, "Не найдена одноцветная заливка образца");
            }
        }
        if paint["fills"]
            .as_array()
            .is_some_and(|fills| fills.iter().skip(1).any(|p| !p["fillColorRefId"].is_null()))
            || paint["strokes"]
                .as_array()
                .is_some_and(|lines| lines.iter().any(|line| !line["strokeColorRefId"].is_null()))
        {
            self.issue(
                &layer.id,
                "Для дополнительных заливок и обводок сохранено значение без связи с образцом",
            );
        }
    }

    /// Координаты пути в экспорте заданы до перехода в систему координат родителя.
    fn path(&mut self, id: &str, source: &Value, frame: Frame<'_>) -> Kind {
        let view_box = frame.bounds;
        let even_odd = source["svgAttrs"]["fillRule"] == "evenodd"
            || source["svgAttrs"]["fill-rule"] == "evenodd";
        let data = source["content"].as_str().unwrap_or_default();
        match etch_core::vector::Vector::from_geometry(data.to_owned(), view_box, even_odd)
            .and_then(|path| path.unrotate(frame.transform))
        {
            Ok(path) => Kind::Path {
                path: std::sync::Arc::new(path),
            },
            Err(reason) => {
                self.issue(id, &format!("Путь заменён прямоугольником. {reason}"));
                Kind::Rectangle
            }
        }
    }

    /// У текста основную краску задаёт первый фрагмент, у фигур — первый элемент fills.
    fn primary_gradient(
        &mut self,
        paint: &Value,
        kind: &Kind,
        id: &str,
        has_photo: bool,
    ) -> etch_core::gradient::Gradient {
        let gradient = super::gradient::import(paint)
            .filter(|g| g.valid_for(kind))
            .unwrap_or_else(|| {
                // Ошибку заливки текста уже содержит отчёт конкретного диапазона.
                if !matches!(kind, Kind::Text { .. }) {
                    self.issue(id, "Градиент не удалось перенести");
                }
                etch_core::gradient::Gradient::None
            });
        if !gradient.is_none() && (has_photo || matches!(kind, Kind::Image { .. })) {
            self.issue(
                id,
                "В одной заливке заданы и градиент, и изображение. Сохранено изображение",
            );
            return etch_core::gradient::Gradient::None;
        }
        self.report.gradients += usize::from(!gradient.is_none());
        gradient
    }

    fn visibility(&mut self, layer: &mut Layer, source: &Value) {
        layer.hidden = source["hidden"] == true;
        layer.locked = source["blocked"] == true;
        if matches!(layer.kind, Kind::Board { .. }) {
            layer.show_content = source["showContent"] == true;
            if let Some(flag) = source.get("hideFillOnExport") {
                if flag.is_boolean() {
                    layer.export.hide_fill = flag == true;
                } else {
                    self.issue(
                        &layer.id,
                        "Некорректное значение hideFillOnExport, заливка сохранена",
                    );
                }
            }
            let hidden = &source["hideInViewer"];
            if !hidden.is_null() && !hidden.is_boolean() {
                self.issue(
                    &layer.id,
                    "Некорректное значение hideInViewer, доска включена в просмотр",
                );
            }
            layer.hide_in_viewer = Some(hidden == true);
        }
    }

    /// Из старой формы image и заливки прямоугольника получается один и тот же кадр.
    fn picture(&mut self, id: &str, source: &Value) -> Kind {
        let fill = &source["fills"][0]["fillImage"];
        let picture = [fill, &source["fillImage"], &source["metadata"]]
            .into_iter()
            .find(|raw| raw["id"].is_string());
        if let Some(raw) = picture {
            match self.photo_paint(id, source, raw) {
                Ok(photo) => {
                    return Kind::Image {
                        asset: photo.asset,
                        fit: photo.fit,
                    };
                }
                Err(error) => self.issue(id, &error),
            }
        } else if source["type"] == "image" || !fill.is_null() || !source["fillImage"].is_null() {
            self.issue(id, "У изображения нет идентификатора");
        }
        Kind::Rectangle
    }

    /// Разбирает те же координаты и ресурс независимо от силуэта и места фотографии в списке.
    pub(super) fn photo_paint(
        &mut self,
        id: &str,
        source: &Value,
        picture: &Value,
    ) -> Result<Box<etch_core::media::Image>, String> {
        use etch_core::media::Fit;
        let asset = picture["id"]
            .as_str()
            .ok_or("У изображения нет идентификатора")?;
        if !self.images.contains_key(asset) {
            return Err(format!("Отсутствует изображение {asset}"));
        }
        // В Penpot 2.19.6 обрезка по центру включается только при явном keepAspectRatio.
        let fit = match &picture["keepAspectRatio"] {
            Value::Bool(true) => Fit::Cover,
            Value::Null | Value::Bool(false) => Fit::Stretch,
            _ => {
                self.issue(
                    id,
                    "Некорректный флаг пропорций. Изображение растянуто по размеру слоя",
                );
                Fit::Stretch
            }
        };
        let transform = &picture["transform"];
        let placement = Bounds::deserialize(transform)
            .ok()
            .and_then(|bounds| Fit::window(bounds, fit == Fit::Cover).ok());
        if (!transform.is_null() && placement.is_none())
            || [
                &picture["crop"],
                &source["imageTransform"],
                &source["imageCrop"],
            ]
            .iter()
            .any(|field| !field.is_null())
        {
            self.issue(
                id,
                if fit == Fit::Cover {
                    "Кадрирование заменено заполнением по центру"
                } else {
                    "Кадрирование заменено растяжением по размеру слоя"
                },
            );
        }
        Ok(Box::new(etch_core::media::Image {
            asset: asset.into(),
            fit: placement.unwrap_or(fit),
        }))
    }

    pub(super) fn issue(&mut self, id: &str, reason: &str) {
        self.report.warn(Some(self.page), Some(id), reason);
    }

    fn orientation(&mut self, id: &str, source: &Value) -> Result<Transform, String> {
        let m = &source["transform"];
        if m.is_null() {
            return Ok(Transform {
                rotation: number(&source["rotation"]).unwrap_or_default(),
                flip_x: source["flipX"] == true,
                flip_y: source["flipY"] == true,
            });
        }
        let [Some(xx), Some(xy), Some(yx), Some(yy)] = ["a", "b", "c", "d"].map(|k| number(&m[k]))
        else {
            return Err(format!("invalid transformation for {id}"));
        };
        let det = xx.mul_add(yy, -xy * yx);
        if !det.is_finite() || det.abs() < 0.000_000_1 {
            return Err(format!("singular transformation for {id}"));
        }
        // The SVG path data in V3 already includes the full transform. Its original
        // path coordinates are retained even for non-uniformly scaled paths.
        if source["type"] != "path"
            && ((xx.hypot(xy) - 1.).abs() > 0.0001
                || (yx.hypot(yy) - 1.).abs() > 0.0001
                || xx.mul_add(yx, xy * yy).abs() > 0.0001
                || ["e", "f"]
                    .iter()
                    .any(|k| number(&m[k]).unwrap_or_default().abs() > 0.001))
        {
            self.issue(id, "Упрощена матрица масштаба или наклона слоя");
        }
        let flip_x = det < 0. && source["flipX"] == true;
        let rotation = if flip_x {
            (-xy).atan2(-xx)
        } else {
            xy.atan2(xx)
        }
        .to_degrees();
        Ok(Transform {
            rotation,
            flip_x,
            flip_y: det < 0. && !flip_x,
        })
    }

    fn combination(&mut self, id: &str, source: &Value, kind: &Kind) -> Combination {
        let Kind::Group { children } = kind else {
            return Combination::Plain;
        };
        let mode = if source["type"] == "bool" {
            match source["boolType"].as_str() {
                Some("union") => Combination::Union,
                Some("difference") => Combination::Difference,
                Some("intersection") => Combination::Intersection,
                Some("exclude") => Combination::Exclude,
                _ => {
                    self.issue(
                        id,
                        "Неизвестная операция с фигурами. Сохранены исходные слои",
                    );
                    return Combination::Plain;
                }
            }
        } else if source["maskedGroup"] == true {
            Combination::Mask
        } else {
            return Combination::Plain;
        };
        let operands = if mode.is_mask() {
            &children[..children.len().min(1)]
        } else {
            children.as_slice()
        };
        if operands.is_empty()
            || operands.len() > 256
            || operands.iter().any(|layer| !is_operand(layer))
        {
            self.issue(
                id,
                "Контур группы не удалось вычислить. Сохранены исходные слои",
            );
            return Combination::Plain;
        }
        if mode.is_mask() {
            self.report.masks += 1;
        } else {
            self.report.boolean_groups += 1;
        }
        mode
    }

    fn corners(&mut self, layer: &mut Layer, source: &Value) {
        let first = number(&source["r1"])
            .or_else(|| number(&source["selrect"]["r1"]))
            .filter(|r| (0.0..=1_000_000.0).contains(r))
            .unwrap_or_default();
        let values = ["r1", "r2", "r3", "r4"].map(|key| {
            if source[key].is_null() {
                return first;
            }
            if let Some(radius) = number(&source[key]).filter(|r| (0.0..=1_000_000.0).contains(r)) {
                return radius;
            }
            self.issue(
                &layer.id,
                &format!("Некорректный радиус {key} заменён нулём"),
            );
            0.
        });
        layer.radius = values[0];
        if values.iter().any(|r| r.to_bits() != layer.radius.to_bits()) {
            if layer.supports_corners() {
                layer.radii = Some(values);
            } else {
                self.issue(
                    &layer.id,
                    "Углы этого типа слоя нельзя скруглить по отдельности",
                );
            }
        }
    }

    /// Сохраняет форму фигуры, чтобы её можно было менять отдельно от фотографии.
    fn figure_photo(
        &mut self,
        id: &str,
        source: &Value,
        kind: &Kind,
        boolean: bool,
    ) -> Option<Box<etch_core::media::Image>> {
        // Прямоугольное изображение уже создано при разборе типа слоя.
        if matches!(source["type"].as_str(), Some("rect" | "image")) {
            return None;
        }
        let raw = [&source["fills"][0]["fillImage"], &source["fillImage"]]
            .into_iter()
            .find(|item| !item.is_null())?;
        if !matches!(kind, Kind::Ellipse | Kind::Path { .. } | Kind::Board { .. }) && !boolean {
            self.issue(id, "Изображение в заливке этого слоя не поддерживается");
            return None;
        }
        match self.photo_paint(id, source, raw) {
            Ok(photo) => Some(photo),
            Err(error) => {
                self.issue(id, &error);
                None
            }
        }
    }
}

fn resolve_fill_hit(layer: &mut Layer, has_color: bool) {
    if !layer.has_fill()
        && (has_color || !layer.gradient.is_none() || !layer.additional_fills.is_empty())
    {
        layer.fill_hit = etch_core::gradient::FillHit::Transparent;
    }
}

pub(super) fn hex_color(value: &str) -> String {
    if let Some(short) = value.strip_prefix('#')
        && short.len() == 3
        && short.bytes().all(|c| c.is_ascii_hexdigit())
    {
        let mut color = String::from("#");
        for digit in short.chars() {
            color.push(digit);
            color.push(digit);
        }
        return color;
    }
    value.into()
}

pub(super) fn first_fill(source: &Value) -> Option<&str> {
    source["fills"][0]["fillColor"]
        .as_str()
        .or_else(|| source["fillColor"].as_str())
}

pub(super) fn number(value: &Value) -> Option<f32> {
    if let Some(s) = value.as_str() {
        return s.parse().ok();
    }
    f32::deserialize(value).ok()
}

#[cfg(test)]
mod tests {
    use crate::penpot::{read, tests::archive};
    use etch_core::document::Kind;
    use serde_json::json;

    /// Оба варианта ключа SVG задают правило вырезания внутренних контуров.
    #[test]
    fn embedded_paths_keep_both_svg_fill_rules() {
        for (attrs, even_odd) in [
            (json!({}), false),
            (json!({"fillRule":"evenodd"}), true),
            (json!({"fill-rule":"evenodd"}), true),
        ] {
            let input = archive(
                1,
                &["a", "b"],
                &json!({"type":"path","svgAttrs":attrs,"content":"M240 87h70v24h-70Z M250 92h50v10h-50Z"}),
            );
            let preview = read(input, None).expect("path");
            let Kind::Path { path } = &preview.document.layer("a").expect("layer").kind else {
                panic!("expected path")
            };
            assert_eq!(path.even_odd(), even_odd);
        }
    }

    /// Прозрачный градиент без резервного цвета по-прежнему принимает щелчок.
    #[test]
    fn a_fully_transparent_gradient_is_still_a_hotspot() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({"fills":[{"fillOpacity":0,"fillColorGradient":{
                "type":"linear","startX":0,"startY":0,"endX":1,"endY":0,
                "stops":[{"offset":0,"color":"#000000"},{"offset":1,"color":"#FFFFFF"}]
            }}]}),
        );
        let preview = read(input, None).expect("gradient");
        let layer = preview.document.layer("a").expect("layer");
        assert!(!layer.has_fill());
        assert!(layer.hits_fill());
    }

    #[test]
    fn transparent_paint_and_missing_paint_survive_a_round_trip_as_distinct_targets() {
        for (fills, hit) in [
            (json!([]), false),
            (json!([{"fillColor":"#000000","fillOpacity":0}]), true),
        ] {
            let input = archive(1, &["a", "b"], &json!({"fills":fills}));
            let preview = read(input, None).expect("import");
            let saved = serde_json::to_vec(&preview.document).expect("save");
            let restored: etch_core::document::Document =
                serde_json::from_slice(&saved).expect("open");
            let layer = restored.layer("a").expect("rectangle");
            assert!(!layer.has_fill());
            assert_eq!(layer.hits_fill(), hit);
        }
    }

    #[test]
    fn stacked_fills_keep_the_front_color_and_both_gradients_in_a_portable_copy() {
        let gradient = |kind: &str| {
            json!({
                "type":kind,"startX":0.0,"startY":0.5,"endX":1.0,"endY":0.5,
                "stops":[{"offset":0,"color":"#f00"},{"offset":1,"color":"#00f","opacity":0.25}]
            })
        };
        let input = archive(
            1,
            &["a", "b"],
            &json!({"fills":[
                {"fillColor":"#abc","fillOpacity":0.25},
                {"fillColorGradient":gradient("linear"),"fillOpacity":0.5},
                {"fillColor":"#9FC","fillOpacity":0},
                {"fillColorGradient":gradient("radial")}
            ]}),
        );
        let preview = read(input, None).expect("layered color");
        assert_eq!(
            preview.report.issues.len(),
            0,
            "{:?}",
            preview.report.issues
        );
        assert_eq!(preview.report.gradients, 2);
        let dir = tempfile::tempdir().expect("destination");
        let path = dir.path().join("paints.etch");
        crate::portable::save(&preview.document, &path).expect("export");
        let copy = crate::portable::read(std::fs::File::open(path).expect("copy")).expect("import");
        let layer = serde_json::to_value(copy.document.layer("a").expect("layer")).expect("encode");
        assert_eq!(layer["fill"], "#aabbcc");
        assert_eq!(layer["fill_opacity"], 0.25);
        let paints = &layer["additional_fills"];
        assert_eq!(paints.as_array().expect("fills").len(), 3);
        assert_eq!(paints[0]["gradient"]["type"], "linear");
        assert_eq!(paints[0]["opacity"], 0.5);
        assert_eq!(paints[1]["color"], "#99FFCC");
        assert_eq!(paints[1]["opacity"], 0.);
        assert_eq!(paints[2]["gradient"]["type"], "radial");
        assert_eq!(paints[2]["gradient"]["stops"][1]["opacity"], 0.25);
    }

    #[test]
    fn one_bad_stacked_fill_does_not_hide_the_ones_below_it_or_other_layers() {
        let input = archive(
            1,
            &["a", "b"],
            &json!({"fills":[
                {"fillColor":"#000","fillOpacity":0},
                {"fillImage":{"id":"other"}},
                {"fillColor":"#123456","fillOpacity":-0.1},
                {"fillColorGradient":{"type":"conic"}},
                {"fillColor":"#nope"},
                {"fillColor":"#ccc"}
            ]}),
        );
        let preview = read(input, None).expect("unsupported paints");
        let layer = preview.document.layer("a").expect("swatch");
        assert_eq!(layer.additional_fills.len(), 1);
        assert_eq!(layer.additional_fills[0].color, "#cccccc");
        assert_eq!(preview.report.gradients, 0);
        let issues = &preview.report.issues;
        assert_eq!(issues.len(), 4, "{issues:?}");
        for (index, issue) in issues.iter().enumerate() {
            assert_eq!(issue.layer.as_deref(), Some("a"));
            assert!(issue.reason.contains(&(index + 2).to_string()), "{issue:?}");
        }
        assert!(issues[0].reason.contains("изображени"));
        let source = json!({"fills": vec![json!({"fillColor":"#abc"}); 18]});
        let preview = read(archive(1, &["a", "b"], &source), None).expect("bounded batch");
        assert_eq!(
            preview
                .document
                .layer("a")
                .expect("shape")
                .additional_fills
                .len(),
            15
        );
        assert_eq!(preview.report.issues.len(), 1);
        assert!(preview.report.issues[0].reason.contains("16"));
    }

    #[test]
    fn unsupported_stacked_fills_identify_the_text_fragment_or_non_painting_group() {
        let mut extra = json!({"fills":[{"fillColor":"#722"},{"fillColor":"#28a"}],
           "type":"group","r1":0,"r2":0,"r3":0,"r4":0});
        let group = read(archive(1, &["a", "b"], &extra), None).expect("group");
        assert_eq!(group.report.issues.len(), 1, "{:?}", group.report.issues);
        assert!(group.report.issues[0].reason.contains("групп"));
        let layer = group.document.layer("a").expect("group");
        assert_eq!(layer.fill, "#772222");
        assert_eq!(layer.additional_fills[0].color, "#2288aa");
        let fills = extra["fills"].take();
        extra["type"] = json!("text");
        extra["content"] = json!({"type":"root","children":[{"type":"paragraph-set","children":[
            {"type":"paragraph","children":[{"text":"А","fills":[{"fillColor":"#000"}]},{"text":"БВ","fills":fills}]}
        ]}]});
        let text = read(archive(1, &["a", "b"], &extra), None).expect("text");
        assert_eq!(text.report.issues.len(), 1, "{:?}", text.report.issues);
        assert!(text.report.issues[0].reason.contains("1..3"));
        assert_eq!(text.report.issues[0].layer.as_deref(), Some("a"));
    }

    #[test]
    fn stacked_fill_gradients_use_distinct_coordinates_on_canvas_and_in_vector_pdf() {
        use crate::{Export, Size, effect_preview};
        use resvg::tiny_skia;
        let input = archive(
            1,
            &["a", "b"],
            &json!({"fills":[
                {"fillColorGradient":{"type":"linear","startX":0,"startY":0,"endX":1,"endY":0,
                    "stops":[{"offset":0,"color":"#f00"},{"offset":1,"color":"#00f"}]},"fillOpacity":0.5},
                {"fillColorGradient":{"type":"radial","startX":0.5,"startY":0.5,"endX":1,"endY":0.5,
                    "stops":[{"offset":0,"color":"#0f0"},{"offset":1,"color":"#000"}]}}
            ]}),
        );
        let doc = read(input, None).expect("gradient pair").document;
        let selected = Export {
            page: "p",
            layers: &["a".into()],
            size: Size::Scale(1.),
        };
        let svg = selected.svg(&doc).expect("selection");
        let dir = tempfile::tempdir().expect("destination");
        let png = dir.path().join("swatch.png");
        selected.save(&doc, &png, None).expect("PNG");
        let raster = tiny_skia::Pixmap::load_png(png).expect("image");
        let left = raster.pixel(1, 12).expect("left");
        let center = raster.pixel(34, 12).expect("center");
        let right = raster.pixel(68, 12).expect("right");
        assert!(
            left.red() > 120 && left.green() < 10 && left.blue() < 5,
            "{left:?} from {svg}"
        );
        assert!(
            center.red().abs_diff(64) < 3 && center.green() > 115 && center.blue().abs_diff(64) < 3,
            "{center:?} from {svg}"
        );
        assert!(
            right.red() < 5 && right.green() < 10 && right.blue() > 120,
            "{right:?} from {svg}"
        );
        let pdf = dir.path().join("swatch.pdf");
        selected.save(&doc, &pdf, None).expect("PDF");
        let bytes = std::fs::read(pdf).expect("read PDF");
        let source = String::from_utf8_lossy(&bytes);
        assert!(source.contains("/ShadingType 2") && source.contains("/ShadingType 3"));
        assert!(!source.contains("/Subtype /Image"));
        let canvas =
            effect_preview(&doc, doc.layer("a").expect("swatch"), 70 * 24).expect("texture");
        assert_eq!(canvas.size, [70, 24]);
        let imported = crate::svg::read(svg.as_bytes(), "swatch").expect("reopen SVG");
        assert_eq!(
            imported.report.issues.len(),
            0,
            "{:?}",
            imported.report.issues
        );
        let scene =
            etch_core::scene::Scene::for_document(&imported.document, &imported.document.pages[0])
                .expect("restored scene");
        let shape = scene
            .items
            .iter()
            .find(|item| matches!(item.layer.kind, Kind::Rectangle))
            .expect("editable swatch");
        assert!(matches!(
            shape.layer.gradient,
            etch_core::gradient::Gradient::Linear(_)
        ));
        assert!(matches!(
            shape.layer.additional_fills[0].gradient,
            etch_core::gradient::Gradient::Radial(_)
        ));
        let reopened =
            effect_preview(&imported.document, &shape.layer, 70 * 24).expect("restored texture");
        assert_eq!(reopened.size, canvas.size);
        assert!(
            reopened
                .rgba
                .into_iter()
                .zip(&canvas.rgba)
                .all(|(a, &b)| a.abs_diff(b) <= 1)
        );
        assert!(
            canvas
                .rgba
                .into_iter()
                .zip(raster.take_demultiplied())
                .all(|(a, b)| a.abs_diff(b) <= 1)
        );
    }

    #[test]
    fn imports_every_penpot_marker_on_the_correct_end_and_warns_only_for_unknown_caps() {
        for value in [
            "round",
            "square",
            "line-arrow",
            "triangle-arrow",
            "square-marker",
            "circle-marker",
            "diamond-marker",
            "unknown",
        ] {
            let input = archive(
                1,
                &["a", "b"],
                &json!({
                    "type":"path","content":"M240 99 H310","fills":[],"r1":0,"r2":0,"r3":0,"r4":0,
                    "strokes":[{"strokeStyle":"solid","strokeColor":"#889977","strokeWidth":2,"strokeCapStart":"round","strokeCapEnd":value}]
                }),
            );
            let imported = read(input, None).expect("line");
            let item = imported.document.layer("a").expect("line");
            assert!(matches!(item.kind, Kind::Path { .. }));
            let stroke = serde_json::to_value(&item.stroke).expect("stroke");
            assert_eq!(stroke["cap_start"], "round");
            if value == "unknown" {
                assert!(stroke.get("cap_end").is_none());
                assert_eq!(imported.report.issues.len(), 1);
                assert!(imported.report.issues[0].reason.contains("strokeCapEnd"));
            } else {
                assert_eq!(stroke["cap_end"], value.replace('-', "_"));
                assert_eq!(
                    imported.report.issues.len(),
                    0,
                    "{:?}",
                    imported.report.issues
                );
            }
        }
    }

    #[test]
    fn axis_aligned_penpot_arrows_keep_their_endpoints_even_when_an_axis_has_zero_extent() {
        for (width, height, path, target) in [
            (0, 24, "M240 87 V111", (240., 114.)),
            (70, 0, "M240 87 H310", (313., 87.)),
        ] {
            let input = archive(
                1,
                &["a", "b"],
                &json!({
                    "type":"path","content":path,"width":width,"height":height,
                    "fills":[],"r1":0,"r2":0,"r3":0,"r4":0,"strokes":[{"strokeColor":"#332244","strokeWidth":2,"strokeCapEnd":"triangle-arrow"}]
                }),
            );
            let doc = read(input, None).expect("axis-aligned line").document;
            let scene = etch_core::scene::Scene::for_document(&doc, &doc.pages[0]).expect("scene");
            let item = scene.get("a").expect("item");
            assert!(matches!(item.layer.kind, Kind::Path { .. }));
            assert!(item.contains(&scene, target), "{path}");
        }
    }
}
