//! Penpot v3 stores tokens as nested DTCG groups plus set order and theme metadata.
mod compose;
mod linked;
pub(super) use linked::Links;

use super::{Report, Tree, shape::hex_color};
use etch_core::{
    document::Layer,
    tokens::{Binding, Library, Slot, Term, Theme, Token, TokenSet, Value as ResolvedValue},
};
use serde::Deserialize as _;
use serde_json::Value;
use std::collections::BTreeMap;

/// В экспорте Penpot 2.19 выбор темы хранится в документе, даже если наборы лежат в библиотеке.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Status {
    active_themes: Vec<String>,
    active_sets: Vec<String>,
}

/// Читаем только объявленные зависимости выбранного файла. Порядок записей ZIP несущественен.
pub(super) fn read(
    archive: &mut super::Archive<impl std::io::Read + std::io::Seek>,
    file: &super::FileInfo,
    report: &mut Report,
) -> Result<Library, String> {
    let source = file.tokens_source.as_deref().unwrap_or(&file.id);
    let status: Option<Status> =
        archive.optional_json(&format!("files/{}/tokens-status.json", file.id))?;
    if source != report.source && !report.libraries.iter().any(|id| id == source) {
        report.warn(
            None,
            None,
            "В архиве отсутствует подключённая библиотека токенов",
        );
        return Ok(Library::default());
    }
    let Some(data) = archive.optional_json(&format!("files/{source}/tokens.json"))? else {
        if status.is_some_and(|s| !s.active_themes.is_empty() || !s.active_sets.is_empty()) {
            report.warn(None, None, "В архиве нет активных наборов токенов");
        }
        return Ok(Library::default());
    };
    Ok(library(&data, status, report).unwrap_or_else(|reason| {
        report.warn(
            None,
            None,
            &format!("Не удалось прочитать токены файла {}. {reason}", file.id),
        );
        Library::default()
    }))
}

/// Локальные наборы остаются доступны для редактирования при внешнем источнике.
pub(super) fn dormant(data: &Value, current: &Library, report: &mut Report) -> Library {
    // v3 не записывает отдельный прежний выбор. Восстанавливаем совпадающие имена, как при возврате к файлу.
    let active_themes = data["$themes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|theme| {
            let name = theme["name"].as_str()?;
            let group = theme["group"].as_str().unwrap_or_default();
            let path = format!("{group}/{name}");
            (current.is_active(&path) || group.is_empty() && current.is_active(name))
                .then_some(path)
        })
        .collect();
    let status = Status {
        active_themes,
        active_sets: current
            .active_sets()
            .iter()
            .filter(|name| data.get(*name).is_some())
            .cloned()
            .collect(),
    };
    library(data, Some(status), report).unwrap_or_else(|reason| {
        report.warn(
            None,
            None,
            &format!("Не удалось прочитать локальные наборы токенов. {reason}"),
        );
        Library::default()
    })
}

/// Наборы применяются в порядке библиотеки, независимо от порядка ключей объекта JSON.
fn theme_sets(raw: &Value, name: &str, order: &[String]) -> Result<Vec<String>, String> {
    let states = raw["selectedTokenSets"]
        .as_object()
        .ok_or("missing theme sets")?;
    for (set, state) in states {
        if state == "disabled" {
            continue;
        }
        if state != "enabled" && state != "source" {
            return Err(format!("invalid state for set {set} in {name}"));
        }
        if !order.contains(set) {
            return Err(format!("missing set {set} in {name}"));
        }
    }
    Ok(order
        .iter()
        .filter(|set| states.get(*set).is_some_and(|state| state != "disabled"))
        .cloned()
        .collect())
}

/// Сначала берёт заданный автором порядок, затем наборы без позиции в метаданных.
fn token_sets(source: &Value, report: &mut Report) -> Result<Vec<TokenSet>, String> {
    let mut order = names(&source["$metadata"]["tokenSetOrder"])?;
    for key in source.as_object().ok_or("invalid token library")?.keys() {
        if !key.starts_with('$') && !order.contains(key) {
            order.push(key.clone());
        }
    }
    let mut sets = Vec::new();
    for name in order {
        let mut tokens = BTreeMap::new();
        flatten(&source[&name], "", None, &mut tokens, report)?;
        sets.push(TokenSet { name, tokens });
    }
    Ok(sets)
}

/// Отдельный статус имеет приоритет над метаданными старых экспортов.
fn selection(source: &Value, status: Option<Status>) -> Result<Status, String> {
    let metadata = &source["$metadata"];
    if !metadata.is_null() && !metadata.is_object() {
        return Err("invalid token metadata".into());
    }
    if source
        .get("$themes")
        .is_some_and(|themes| !themes.is_array())
    {
        return Err("invalid token themes".into());
    }
    if let Some(value) = status {
        return Ok(value);
    }
    Ok(Status {
        active_themes: names(&metadata["activeThemes"])?,
        active_sets: names(&metadata["activeSets"])?,
    })
}

/// Полное имя группы отличает одноимённые темы. В статусе у темы без группы есть начальный слеш.
fn read_theme(raw: &Value, order: &[String]) -> Result<Theme, String> {
    let group = match &raw["group"] {
        Value::Null => "",
        Value::String(name) => name.as_str(),
        _ => return Err("invalid theme group".into()),
    };
    let short = raw["name"].as_str().ok_or("unnamed theme")?;
    let name = if group.is_empty() {
        short.to_owned()
    } else {
        format!("{group}/{short}")
    };
    let sets = theme_sets(raw, &name, order)?;
    Ok(Theme {
        name,
        group: group.to_owned(),
        sets,
    })
}

/// Сохраняет порядок наборов и независимый выбор темы в каждой группе.
fn library(source: &Value, status: Option<Status>, report: &mut Report) -> Result<Library, String> {
    let explicit = status.is_some();
    let Status {
        active_themes: enabled,
        active_sets: selected,
    } = selection(source, status)?;
    let sets = token_sets(source, report)?;
    if sets.is_empty() {
        return Ok(Library::default());
    }
    let order: Vec<_> = sets.iter().map(|set| set.name.clone()).collect();
    let mut themes = Vec::new();
    let mut active = Vec::new();
    for set in &selected {
        if !order.contains(set) {
            report.warn(
                None,
                None,
                &format!("Не найден активный набор токенов «{set}»"),
            );
        }
    }
    for raw in source["$themes"].as_array().into_iter().flatten() {
        let theme = read_theme(raw, &order)?;
        if enabled.contains(&theme.name)
            || theme.group.is_empty() && enabled.contains(&format!("/{}", theme.name))
        {
            active.push(theme.name.clone());
        }
        themes.push(theme);
    }
    if active.len() != enabled.len() {
        report.warn(
            None,
            None,
            "Не найдены все активные темы токенов. Сохранён выбор наборов",
        );
        active.clear();
    } else if !explicit && enabled.is_empty() {
        // Старые архивы записывали только наборы. Однозначное совпадение восстанавливает тему.
        let mut matches = themes
            .iter()
            .filter(|theme| matches_sets(&theme.sets, &selected));
        if let Some(theme) = matches.next()
            && matches.next().is_none()
        {
            active.push(theme.name.clone());
        }
    }
    let mut active = active.into_iter();
    let mut library = Library {
        sets,
        themes,
        active: active.next().unwrap_or_default(),
        additional_active: active.collect(),
        ..Library::default()
    };
    if explicit && !library.active.is_empty() && !matches_sets(&library.active_sets(), &selected) {
        report.warn(
            None,
            None,
            "Тема и активные наборы не совпадают. Сохранён выбор наборов",
        );
        library.active.clear();
        library.additional_active.clear();
    }
    if library.active.is_empty() {
        if !explicit
            && selected.is_empty()
            && let Some(first) = library.themes.first()
        {
            library.active.clone_from(&first.name);
            report.warn(
                None,
                None,
                "Активная тема неизвестна, использована первая тема",
            );
        } else {
            // Отсутствие активных тем в явном статусе означает ручной выбор, включая пустой.
            library.manual = Some(
                order
                    .into_iter()
                    .filter(|s| (!explicit && selected.is_empty()) || selected.contains(s))
                    .collect(),
            );
        }
    }
    compose::limit(&mut library, report);
    library.resolve()?;
    Ok(library)
}

/// Метаданные могут перечислять активные наборы в порядке кликов.
fn matches_sets(left: &[String], right: &[String]) -> bool {
    left.len() == right.len() && left.iter().all(|set| right.contains(set))
}

fn names(input: &Value) -> Result<Vec<String>, String> {
    if input.is_null() {
        return Ok(Vec::new());
    }
    Vec::<String>::deserialize(input).map_err(|e| e.to_string())
}

fn flatten(
    group: &Value,
    prefix: &str,
    inherited: Option<&str>,
    out: &mut BTreeMap<String, Token>,
    report: &mut Report,
) -> Result<(), String> {
    let kind = group["$type"].as_str().or(inherited);
    if prefix.len() > 256 {
        return Err("token name is too long".into());
    }
    for (key, value) in group.as_object().ok_or("invalid token group")? {
        if key.starts_with('$') {
            continue;
        }
        let name = format!("{prefix}{key}");
        if let Some(data) = value.get("$value") {
            let parsed = value["$type"]
                .as_str()
                .or(kind)
                .and_then(|kind| token(kind, data));
            if let Some(token) = parsed {
                if out.insert(name.clone(), token).is_some() {
                    return Err(format!("duplicate token {name}"));
                }
            } else {
                report.warn(None, None, &format!("Токен {name} не поддерживается"));
            }
        } else {
            flatten(value, &format!("{name}."), kind, out, report)?;
        }
    }
    Ok(())
}

fn decimal(input: &Value) -> Option<f32> {
    input.as_str().map_or_else(
        || f32::deserialize(input).ok(),
        |source| {
            let text = source.trim();
            text.strip_suffix("px").unwrap_or(text).trim().parse().ok()
        },
    )
}

fn reference(input: &Value) -> Option<&str> {
    let name = input
        .as_str()?
        .trim()
        .strip_prefix('{')?
        .strip_suffix('}')?
        .trim();
    (!name.is_empty() && !name.contains(['{', '}'])).then_some(name)
}

fn term(input: &Value) -> Option<Term<f32>> {
    reference(input).map_or_else(
        || decimal(input).map(Term::Literal),
        |target| {
            Some(Term::Ref {
                target: target.into(),
            })
        },
    )
}

fn family(input: &Value) -> Option<&Value> {
    if let Some(values) = input.as_array() {
        if values.len() != 1 {
            return None;
        }
        values.first()
    } else {
        Some(input)
    }
}

fn typography(data: &Value) -> Option<Token> {
    if ["textCase", "textDecoration"]
        .iter()
        .any(|key| !data[*key].is_null() && data[*key] != "none")
    {
        return None;
    }
    let font = family(&data["fontFamilies"])?;
    let family = if let Some(target) = reference(font) {
        Term::Ref {
            target: target.into(),
        }
    } else {
        Term::Literal(super::typography::family_name(font.as_str()?).into())
    };
    Some(Token::Typography {
        family,
        size: term(&data["fontSizes"])?,
        weight: term(&data["fontWeights"])?,
        line_height: term(&data["lineHeights"])?,
        tracking: if data["letterSpacing"].is_null() {
            Term::Literal(0.)
        } else {
            term(&data["letterSpacing"])?
        },
    })
}

fn token(kind: &str, input: &Value) -> Option<Token> {
    let input = if kind == "fontFamilies" {
        family(input)?
    } else {
        input
    };
    if let Some(target) = reference(input) {
        return Some(Token::Ref {
            target: target.into(),
            factor: None,
        });
    }
    if let Some((source, scale)) = input.as_str().and_then(|s| s.split_once('*')) {
        let target = source.trim().strip_prefix('{')?.strip_suffix('}')?.trim();
        return Some(Token::Ref {
            target: target.into(),
            factor: Some(scale.trim().parse().ok()?),
        });
    }
    match kind {
        "color" => Some(Token::Color {
            value: hex_color(input.as_str()?),
        }),
        "fontFamilies" => Some(Token::Family {
            value: super::typography::family_name(input.as_str()?).into(),
        }),
        "typography" => typography(input),
        "number" | "dimension" | "sizing" | "spacing" | "borderRadius" | "borderWidth"
        | "fontWeights" | "fontSizes" | "letterSpacing" | "lineHeights" | "opacity" => {
            Some(Token::Number {
                value: decimal(input)?,
            })
        }
        _ => None,
    }
}

fn slot(key: &str) -> Option<Slot> {
    Some(match key {
        "fill" => Slot::Fill,
        "strokeColor" => Slot::StrokeColor,
        "strokeWidth" => Slot::StrokeWidth,
        "strokeWidthTop" => Slot::StrokeWidthTop,
        "strokeWidthRight" => Slot::StrokeWidthRight,
        "strokeWidthBottom" => Slot::StrokeWidthBottom,
        "strokeWidthLeft" => Slot::StrokeWidthLeft,
        "width" => Slot::Width,
        "height" => Slot::Height,
        "radius" => Slot::Radius,
        "r1" => Slot::RadiusTopLeft,
        "r2" => Slot::RadiusTopRight,
        "r3" => Slot::RadiusBottomRight,
        "r4" => Slot::RadiusBottomLeft,
        "opacity" => Slot::Opacity,
        "fontSize" => Slot::FontSize,
        "fontWeight" => Slot::FontWeight,
        "fontFamily" => Slot::FontFamily,
        "lineHeight" => Slot::LineHeight,
        "letterSpacing" => Slot::Tracking,
        "typography" => Slot::Typography,
        "p1" => Slot::PaddingTop,
        "p2" => Slot::PaddingRight,
        "p3" => Slot::PaddingBottom,
        "p4" => Slot::PaddingLeft,
        "columnGap" => Slot::ColumnGap,
        "rowGap" => Slot::RowGap,
        _ => return None,
    })
}

impl<R: std::io::Read + std::io::Seek> Tree<'_, R> {
    pub(super) fn bind_tokens(&mut self, layer: &mut Layer, data: &Value) {
        let Some(map) = data.as_object() else {
            if !data.is_null() {
                self.issue(&layer.id, "У слоя неверный формат привязок токенов");
            }
            return;
        };
        let mut projected = self.report.libraries.is_empty().then(|| layer.clone());
        let uniform =
            data["r1"].is_string() && ["r2", "r3", "r4"].iter().all(|key| data[key] == data["r1"]);
        // Глобальная ширина у фигуры без отдельных сторон тоже записывается четырьмя ключами.
        let all_sides = !layer.supports_stroke_sides()
            && data["strokeWidthTop"].is_string()
            && ["strokeWidthRight", "strokeWidthBottom", "strokeWidthLeft"]
                .iter()
                .all(|side| data[*side] == data["strokeWidthTop"]);
        for (key, raw) in map {
            if all_sides
                && matches!(
                    key.as_str(),
                    "strokeWidthRight" | "strokeWidthBottom" | "strokeWidthLeft"
                )
            {
                continue;
            }
            if uniform && matches!(key.as_str(), "r2" | "r3" | "r4") {
                continue;
            }
            let key = if uniform && key == "r1" {
                "radius"
            } else if all_sides && key == "strokeWidthTop" {
                "strokeWidth"
            } else {
                key.as_str()
            };
            let (Some(slot), Some(name)) = (slot(key), raw.as_str()) else {
                self.issue(
                    &layer.id,
                    &format!("Не поддерживается привязка токена {key}"),
                );
                continue;
            };
            // Сохраняем исходную толщину каждой стороны, в том числе у выключенного набора.
            let targets = if slot == Slot::StrokeWidth && layer.supports_stroke_sides() {
                &Slot::STROKE_SIDES[..]
            } else {
                std::slice::from_ref(&slot)
            };
            for &target in targets {
                if let Some(library) = self.missing_source {
                    // Совпадение имени с собственной палитрой не означает совпадения источника.
                    layer.bindings.insert(
                        target,
                        Binding::Unavailable {
                            token: name.into(),
                            library: library.into(),
                        },
                    );
                    continue;
                }
                let Some(projected) = &mut projected else {
                    // Источник привязки может находиться на следующей странице библиотеки.
                    layer.bindings.insert(target, Binding::Token(name.into()));
                    continue;
                };
                match binding(self.tokens, layer, projected, target, name, self.report) {
                    Ok(bound) => {
                        layer.bindings.insert(target, bound);
                    }
                    Err(reason) => {
                        self.issue(&layer.id, &format!("Привязка не перенесена. {reason}"));
                    }
                }
            }
        }
        if projected.is_some() && !layer.bindings.is_empty() {
            self.report.bound_layers += 1;
        }
    }
}

fn binding(
    tokens: &etch_core::tokens::Resolved,
    layer: &Layer,
    projected: &mut Layer,
    slot: Slot,
    name: &str,
    report: &mut Report,
) -> Result<Binding, String> {
    let mut binding = Binding::Token(name.into());
    tokens.bind(projected, slot, &binding)?;
    let saved = match slot {
        Slot::Fill => Some(&layer.fill),
        Slot::StrokeColor => Some(&layer.stroke.color),
        _ => None,
    };
    if let Some(paint) = saved
        && let Some(ResolvedValue::Color { value }) = tokens.0.get(name)
        && (!value.eq_ignore_ascii_case(paint)
            || slot == Slot::StrokeColor && !layer.stroke.solid_color()
            || slot == Slot::Fill && !layer.gradient.is_none())
    {
        binding = Binding::SavedPaint {
            token: name.into(),
            when_color: value.clone(),
        };
        report.saved_paints += 1;
    }
    if slot == Slot::FontFamily
        && let etch_core::document::Kind::Text { family, .. } = &layer.kind
        && !family.is_empty()
        && let Some(ResolvedValue::Family { value }) = tokens.0.get(name)
        && value != family
    {
        binding = Binding::SavedFamily {
            token: name.into(),
            when_family: value.clone(),
        };
        report.saved_families += 1;
    }
    Ok(binding)
}

#[cfg(test)]
mod tests {
    use crate::penpot::{read, tests::archive};
    use etch_core::{document::Document, edit::Operation, scene::Scene, tokens::Slot};
    use serde_json::{Value, json};
    use std::io::Cursor;
    use zip::{ZipWriter, write::SimpleFileOptions};

    /// Экспорт с устаревшим выбором в метаданных и отдельным состоянием Penpot 2.19.
    fn with_status(status: &Value) -> Cursor<Vec<u8>> {
        let input = archive(1, &["a", "b"], &json!({"appliedTokens":{"width":"size"}}));
        let mut zip = ZipWriter::new_append(input).expect("append");
        let definitions = json!({
            "$metadata":{"activeThemes":["/Small"],"activeSets":["small"],"tokenSetOrder":["small","large"]},
            "$themes":[
                {"name":"Small","group":"","selectedTokenSets":{"small":"enabled"}},
                {"name":"Large","group":"","selectedTokenSets":{"large":"enabled"}}
            ],
            "small":{"size":{"$type":"sizing","$value":"70px"}},
            "large":{"size":{"$type":"sizing","$value":"105px"}}
        });
        for (file, value) in [("tokens-status", status), ("tokens", &definitions)] {
            zip.start_file(
                format!("files/design/{file}.json"),
                SimpleFileOptions::default(),
            )
            .expect("entry");
            serde_json::to_writer(&mut zip, value).expect("encode");
        }
        zip.finish().expect("finish")
    }

    /// Проверяем итоговый размер в сцене с учётом привязки.
    fn width(document: &Document) -> f32 {
        Scene::for_document(document, &document.pages[0])
            .expect("scene")
            .get("a")
            .expect("rectangle")
            .layer
            .bounds
            .width
    }

    /// В 2.19 сторона, привязанная к токену, хранит и имя токена, и последнее числовое значение.
    fn side_tokens(applied: &Value, kind: &str) -> Cursor<Vec<u8>> {
        let input = archive(
            1,
            &["a", "b"],
            &json!({
                "type":kind,"r1":0,"r2":0,"r3":0,"r4":0,
                "strokes":[{"strokeWidth":5,"strokeWidthTop":5,"strokeWidthRight":3,
                    "strokeWidthBottom":8,"strokeWidthLeft":3,"strokeAlignment":"inner","strokeColor":"#000000"},
                    {"strokeWidth":2,"strokeColor":"#0000ff"}],
                "appliedTokens":applied
            }),
        );
        let definitions = json!({
            "$metadata":{"tokenSetOrder":["normal","compact"]},
            "$themes":[
                {"group":"Density","name":"Normal","selectedTokenSets":{"normal":"enabled"}},
                {"group":"Density","name":"Compact","selectedTokenSets":{"compact":"enabled"}}
            ],
            "normal":{"line":{"$type":"borderWidth","$value":"3px"},"other":{"$type":"borderWidth","$value":"8px"}},
            "compact":{"line":{"$type":"borderWidth","$value":"13px"},"other":{"$type":"borderWidth","$value":"9px"}}
        });
        let mut zip = ZipWriter::new_append(input).expect("append");
        for (file, value) in [
            ("tokens", definitions),
            (
                "tokens-status",
                json!({"activeThemes":["Density/Normal"],"activeSets":["normal"]}),
            ),
        ] {
            zip.start_file(
                format!("files/design/{file}.json"),
                SimpleFileOptions::default(),
            )
            .expect("entry");
            serde_json::to_writer(&mut zip, &value).expect("encode");
        }
        zip.finish().expect("finish")
    }

    /// Получает толщины после применения активной темы в том же порядке, что CSS.
    fn outline(doc: &Document) -> [f32; 4] {
        let scene = Scene::for_document(doc, &doc.pages[0]).expect("scene");
        let layer = &scene.get("a").expect("card").layer;
        assert_eq!(layer.additional_strokes[0].widths(), [2.; 4]);
        layer.stroke.widths()
    }

    #[test]
    fn side_tokens_switch_independently_and_editing_one_side_keeps_the_other_links() {
        let applied = json!({"strokeWidthRight":"line","strokeWidthBottom":"other"});
        let preview = read(side_tokens(&applied, "rect"), None).expect("import");
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        assert_eq!(preview.report.bound_layers, 1);
        let doc = preview.document;
        assert_eq!(outline(&doc), [5., 3., 8., 3.]);
        let changed = doc
            .apply(&[Operation::SetTheme {
                name: "Density/Compact".into(),
            }])
            .expect("change");
        let reopened: Document =
            serde_json::from_slice(&serde_json::to_vec(&changed.document).expect("save"))
                .expect("reopen");
        assert_eq!(outline(&reopened), [5., 13., 9., 3.]);
        let edit: Operation = serde_json::from_value(json!({"op":"set","id":"a","fields":{
            "stroke":{"width":5,"alignment":"inner","sides":{"right":4,"bottom":8,"left":3}}
        }}))
        .expect("set");
        let manual = reopened.apply(&[edit]).expect("edit right");
        assert_eq!(outline(&manual.document), [5., 4., 9., 3.]);
        let saved =
            serde_json::to_value(manual.document.layer("a").expect("card")).expect("bindings");
        assert_eq!(saved["bindings"], json!({"stroke_width_bottom":"other"}));
        assert_eq!(
            manual
                .document
                .revert(&manual.inverse)
                .expect("undo edit")
                .document,
            reopened
        );
        let undo = reopened.revert(&changed.inverse).expect("undo theme");
        assert_eq!(undo.document, doc);
        assert_eq!(
            undo.document
                .revert(&undo.inverse)
                .expect("redo theme")
                .document,
            reopened
        );
    }

    #[test]
    fn all_four_side_tokens_and_a_uniform_token_follow_the_new_theme() {
        for (applied, expected) in [
            (
                json!({"strokeWidthTop":"other","strokeWidthLeft":"line"}),
                [9., 3., 8., 13.],
            ),
            (
                json!({"strokeWidthTop":"line","strokeWidthRight":"line","strokeWidthBottom":"line","strokeWidthLeft":"line"}),
                [13.; 4],
            ),
            (json!({"strokeWidth":"line"}), [13.; 4]),
        ] {
            let preview = read(side_tokens(&applied, "rect"), None).expect("import");
            assert!(
                preview.report.issues.is_empty(),
                "{:?}",
                preview.report.issues
            );
            let changed = preview
                .document
                .apply(&[Operation::SetTheme {
                    name: "Density/Compact".into(),
                }])
                .expect("theme");
            assert_eq!(outline(&changed.document), expected);
        }
    }

    /// Создаёт документ с независимыми записями библиотеки и статуса активации.
    fn token_file(data: Option<&Value>, status: Option<&Value>) -> crate::penpot::Preview {
        let mut zip = ZipWriter::new_append(archive(1, &["a", "b"], &json!({}))).expect("archive");
        for (file, value) in [("tokens", data), ("tokens-status", status)] {
            if let Some(value) = value {
                zip.start_file(
                    format!("files/design/{file}.json"),
                    SimpleFileOptions::default(),
                )
                .expect("entry");
                serde_json::to_writer(&mut zip, value).expect("json");
            }
        }
        read(zip.finish().expect("finish"), None).expect("preview")
    }

    #[test]
    fn a_missing_library_warns_only_if_the_file_uses_a_theme_or_a_set() {
        for (theme, set) in [(true, false), (false, true), (false, false), (true, true)] {
            let status = json!({"activeThemes":theme.then_some("G/A").as_slice(),"activeSets":set.then_some("A").as_slice()});
            let preview = token_file(None, Some(&status));
            assert_eq!(preview.report.issues.len(), usize::from(theme || set));
        }
    }

    #[test]
    fn legacy_sets_infer_a_theme_but_an_explicit_manual_selection_stays_manual() {
        let mut data = json!({
            "$metadata":{"activeSets":["b"]},
            "$themes":[{"name":"First","selectedTokenSets":{"a":"enabled","b":"disabled"}},
                       {"name":"Second","selectedTokenSets":{"b":"source"}}],
            "a":{"small":{"$type":"sizing","$value":"3px"}},
            "b":{"large":{"$type":"sizing","$value":"5px"}}
        });
        let legacy = token_file(Some(&data), None);
        assert!(legacy.report.issues.is_empty());
        assert_eq!(legacy.document.tokens.active, "Second");
        assert_eq!(legacy.document.tokens.themes[0].sets, ["a"]);
        let manual = token_file(
            Some(&data),
            Some(&json!({"activeSets":["b"],"activeThemes":[]})),
        );
        assert!(manual.report.issues.is_empty());
        assert_eq!(manual.document.tokens.active, "");
        assert_eq!(manual.document.tokens.themes.len(), 2);
        assert_eq!(manual.document.tokens.active_sets(), ["b"]);
        data["$metadata"]["activeSets"] = json!(["a", "b"]);
        let both = token_file(Some(&data), None);
        assert!(both.report.issues.is_empty());
        assert_eq!(both.report.tokens, 2);
        data["$themes"][0]["selectedTokenSets"]["a"] = json!("missing");
        let invalid = token_file(Some(&data), None);
        assert!(!invalid.report.issues.is_empty());
        assert!(invalid.document.tokens.is_empty());
    }

    /// Неактивная зависимость не должна уничтожать ни палитру, ни привязку.
    #[test]
    fn aliases_across_groups_wait_for_disabled_sets_and_keep_the_last_applied_width() {
        let data = json!({
            "$metadata":{"tokenSetOrder":["brand","literal","small","large"]},
            "$themes":[
                {"group":"Brand","name":"Day","selectedTokenSets":{"brand":"enabled"}},
                {"group":"Brand","name":"Night","selectedTokenSets":{"literal":"enabled"}},
                {"group":"Size","name":"Small","selectedTokenSets":{"small":"enabled"}},
                {"group":"Size","name":"Large","selectedTokenSets":{"large":"enabled"}}
            ],
            "brand":{"width":{"$type":"sizing","$value":"{step} * 2"}},
            "literal":{"width":{"$type":"sizing","$value":"22px"}},
            "small":{"step":{"$type":"sizing","$value":"48px"}},
            "large":{"step":{"$type":"sizing","$value":"85px"}}
        });
        for (active, selected, original) in [
            (vec![], vec![], 70.),
            (vec!["Brand/Day"], vec!["brand"], 70.),
            (vec!["Brand/Night"], vec!["literal"], 22.),
        ] {
            let input = archive(1, &["a", "b"], &json!({"appliedTokens":{"width":"width"}}));
            let mut zip = ZipWriter::new_append(input).expect("append");
            let status = json!({"activeThemes":active,"activeSets":selected});
            for (file, value) in [("tokens", &data), ("tokens-status", &status)] {
                zip.start_file(
                    format!("files/design/{file}.json"),
                    SimpleFileOptions::default(),
                )
                .expect("entry");
                serde_json::to_writer(&mut zip, value).expect("json");
            }
            let preview = read(zip.finish().expect("archive"), None).expect("import");
            assert!(
                preview.report.issues.is_empty(),
                "{:?}",
                preview.report.issues
            );
            assert_eq!(preview.report.bound_layers, 1);
            let doc = preview.document;
            assert_eq!(width(&doc), original);
            let switch = |names: &[&str]| Operation::SetActiveThemes {
                themes: names.iter().map(|name| (*name).to_owned()).collect(),
            };
            let enabled = doc
                .apply(&[switch(&["Size/Small", "Brand/Day"])])
                .expect("enable");
            assert_eq!(width(&enabled.document), 96.);
            let disabled = enabled
                .document
                .apply(&[switch(&["Brand/Day"])])
                .expect("disable");
            assert_eq!(width(&disabled.document), 96.);
            assert!(
                !disabled
                    .document
                    .tokens
                    .resolve()
                    .expect("resolve")
                    .0
                    .contains_key("width")
            );
            let reopened: Document =
                serde_json::from_slice(&serde_json::to_vec(&disabled.document).expect("save"))
                    .expect("open");
            reopened.validate().expect("valid");
            assert_eq!(width(&reopened), 96.);
            let changed = reopened
                .apply(&[Operation::SetTheme {
                    name: "Size/Large".into(),
                }])
                .expect("replace");
            assert_eq!(width(&changed.document), 170.);
            assert_eq!(
                changed
                    .document
                    .revert(&changed.inverse)
                    .expect("undo")
                    .document,
                reopened
            );
            assert_eq!(
                reopened.revert(&disabled.inverse).expect("undo").document,
                enabled.document
            );
        }
    }

    /// На пределе формата текущий выбор имеет приоритет над невыбранными вариантами.
    #[test]
    fn more_than_128_real_themes_keep_all_active_sets_even_if_every_group_is_on() {
        use etch_core::tokens::MAX_THEMES;
        let mut data = json!({
            "base":{"gap":{"$type":"sizing","$value":"3px"}},
            "last":{"size":{"$type":"sizing","$value":"12px"}},
            "$metadata":{"tokenSetOrder":["base","last"]},"$themes":[]
        });
        let mut enabled = Vec::new();
        for index in 0..=MAX_THEMES {
            let group = format!("Group{index}");
            let mut selected = json!({"base":"enabled"});
            if index == MAX_THEMES {
                selected["last"] = json!("enabled");
            }
            data["$themes"].as_array_mut().expect("themes").push(json!({
                "name":"A","group":group,"selectedTokenSets":selected
            }));
            enabled.push(format!("{group}/A"));
        }
        for start in [0, 1, MAX_THEMES] {
            let chosen = &enabled[start..];
            let status = json!({"activeThemes":chosen,"activeSets":["last","base"]});
            let preview = token_file(Some(&data), Some(&status));
            assert_eq!(preview.report.issues.len(), 1);
            assert!(preview.report.issues[0].reason.contains("128"));
            let catalog = &preview.document.tokens;
            assert_eq!(catalog.themes.len(), MAX_THEMES);
            assert_eq!(catalog.active_sets(), ["base", "last"]);
            assert_eq!(preview.report.tokens, 2);
            if start == 0 {
                assert_eq!(catalog.active_themes().len(), 0);
            } else {
                assert_eq!(catalog.active_themes(), chosen);
                assert_eq!(
                    catalog.themes.last().expect("selected").name,
                    enabled[MAX_THEMES]
                );
            }
        }
    }

    /// Пустой явный статус и старый архив без статуса имеют разный смысл.
    #[test]
    fn catalogs_without_presets_never_synthesize_a_theme_or_guess_an_explicit_selection() {
        let data = json!({"a":{"gap":{"$type":"number","$value":"1"}},"b":{"size":{"$type":"number","$value":"2"}}});
        for (status, chosen) in [
            (None, vec!["a", "b"]),
            (Some(json!({"activeThemes":[],"activeSets":[]})), vec![]),
            (
                Some(json!({"activeThemes":[],"activeSets":["b"]})),
                vec!["b"],
            ),
        ] {
            let preview = token_file(Some(&data), status.as_ref());
            assert!(preview.report.issues.is_empty());
            assert_eq!(preview.document.tokens.themes.len(), 0);
            assert_eq!(preview.document.tokens.active_sets(), chosen);
        }
    }

    /// Восемь независимых переключателей не требуют хранения 256 комбинаций.
    #[test]
    fn independent_groups_preserve_the_original_themes_without_a_cartesian_limit() {
        let mut data = json!({"$themes":[],"common":{"gap":{"$type":"sizing","$value":"3px"}}});
        for group in 0..8 {
            for option in 0..2 {
                let set = format!("set{group}{option}");
                data[&set] = json!({format!("size{group}"):{"$type":"sizing","$value":option+8}});
                data["$themes"].as_array_mut().expect("themes").push(json!({
                    "name":format!("Option{option}"),"group":format!("Group{group}"),
                    "selectedTokenSets":{"common":"enabled",(set):"enabled"}
                }));
            }
        }
        let status = json!({"activeThemes":["Group0/Option0"],"activeSets":["common","set00"]});
        let preview = token_file(Some(&data), Some(&status));
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        let doc = preview.document;
        assert_eq!(doc.tokens.themes.len(), 16);
        assert_eq!(doc.tokens.active_sets(), ["common", "set00"]);
        let operations: Vec<_> = (0..8)
            .rev()
            .map(|group| Operation::SetTheme {
                name: format!("Group{group}/Option1"),
            })
            .collect();
        let all = doc.apply(&operations).expect("one per group");
        let bytes = serde_json::to_vec(&all.document).expect("save");
        let reopened: Document = serde_json::from_slice(&bytes).expect("open");
        reopened.validate().expect("valid");
        assert_eq!(reopened.tokens.themes, doc.tokens.themes);
        assert_eq!(
            reopened.tokens.active_sets(),
            [
                "common", "set01", "set11", "set21", "set31", "set41", "set51", "set61", "set71"
            ]
        );
        let values = reopened.tokens.resolve().expect("all");
        assert_eq!(values.0.len(), 9);
        for group in 0..8 {
            assert_eq!(
                values.0[&format!("size{group}")],
                super::ResolvedValue::Number { value: 9. }
            );
        }
        let undone = reopened.revert(&all.inverse).expect("undo");
        assert_eq!(undone.document, doc);
        assert_eq!(
            doc.revert(&undone.inverse).expect("redo").document,
            reopened
        );
    }

    #[test]
    fn activating_a_dormant_group_keeps_the_single_active_group() {
        let data = json!({
            "$metadata":{"tokenSetOrder":["base","large","small"]},
            "$themes":[
                {"group":"Brand","name":"A","selectedTokenSets":{"base":"enabled"}},
                {"group":"Density","name":"Small","selectedTokenSets":{"small":"enabled"}},
                {"group":"Density","name":"Large","selectedTokenSets":{"large":"enabled"}}
            ],
            "base":{"ink":{"$type":"color","$value":"#101010"}},
            "small":{"size":{"$type":"sizing","$value":"3px"}},
            "large":{"size":{"$type":"sizing","$value":"5px"}}
        });
        let status = json!({"activeThemes":["Brand/A"],"activeSets":["base"]});
        let preview = token_file(Some(&data), Some(&status));
        assert!(preview.report.issues.is_empty());
        let library = &preview.document.tokens;
        assert_eq!(preview.report.tokens, 1);
        assert_eq!(library.themes.len(), 3);
        for size in ["large", "small"] {
            let chosen = library
                .themes
                .iter()
                .find(|theme| theme.group == "Density" && theme.sets == [size])
                .expect("independent preset");
            let switched = preview
                .document
                .apply(&[Operation::SetTheme {
                    name: chosen.name.clone(),
                }])
                .expect("switch");
            assert_eq!(switched.document.tokens.active_sets(), ["base", size]);
            let values = switched.document.tokens.resolve().expect("values");
            assert!(values.0.contains_key("ink") && values.0.contains_key("size"));
        }
    }

    #[test]
    fn four_equal_links_on_an_ellipse_bind_its_width_and_incomplete_sides_report_loss() {
        let mut all = json!({"strokeWidthTop":"line","strokeWidthRight":"line","strokeWidthBottom":"line","strokeWidthLeft":"line"});
        let preview = read(side_tokens(&all, "circle"), None).expect("circle");
        let layer = preview.document.layer("a").expect("ellipse");
        assert_eq!(layer.bindings.len(), 1);
        assert_eq!(layer.bindings[&Slot::StrokeWidth].name(), "line");
        assert_eq!(outline(&preview.document), [3.; 4]);
        let changed = preview
            .document
            .apply(&[Operation::SetTheme {
                name: "Density/Compact".into(),
            }])
            .expect("theme");
        assert_eq!(outline(&changed.document), [13.; 4]);
        all["strokeWidthBottom"] = json!("other");
        for applied in [
            all,
            json!({"strokeWidthTop":"line"}),
            json!({"strokeWidthRight":"line"}),
        ] {
            let preview = read(side_tokens(&applied, "circle"), None).expect("circle");
            assert!(
                preview
                    .document
                    .layer("a")
                    .expect("ellipse")
                    .bindings
                    .is_empty()
            );
            assert!(
                preview
                    .report
                    .issues
                    .iter()
                    .any(|issue| issue.reason.contains("Привязка"))
            );
        }
    }

    #[test]
    fn invalid_theme_collections_cannot_silently_change_the_active_set() {
        for (key, value) in [
            ("$metadata", json!("bad")),
            ("$themes", json!({})),
            (
                "$themes",
                json!([{"name":"X","group":123,"selectedTokenSets":{}}]),
            ),
        ] {
            let mut data = json!({"base":{"w":{"$type":"sizing","$value":"3px"}}});
            data[key] = value;
            let preview = token_file(Some(&data), None);
            assert!(preview.document.tokens.is_empty(), "{key}");
            assert!(
                preview
                    .report
                    .issues
                    .iter()
                    .any(|issue| issue.reason.contains("токены файла")),
                "{key}"
            );
        }
    }

    #[test]
    fn separate_token_status_wins_over_legacy_metadata_and_survives_reopen_and_undo() {
        let status = json!({"activeThemes":["/Large"],"activeSets":["large"]});
        let preview = read(with_status(&status), None).expect("import");
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        assert_eq!(preview.report.bound_layers, 1);
        let saved = serde_json::to_vec(&preview.document).expect("save");
        let doc: Document = serde_json::from_slice(&saved).expect("reopen");
        assert_eq!(doc.tokens.active, "Large");
        assert_eq!(
            doc.layer("a").expect("rect").bindings[&Slot::Width].name(),
            "size"
        );
        assert_eq!(width(&doc), 105.);
        let changed = doc
            .apply(&[Operation::SetTheme {
                name: "Small".into(),
            }])
            .expect("switch");
        assert_eq!(width(&changed.document), 70.);
        assert_eq!(
            changed
                .document
                .revert(&changed.inverse)
                .expect("undo")
                .document,
            doc
        );
    }

    #[test]
    fn manual_sets_keep_the_declared_order_and_an_empty_selection_enables_nothing() {
        let manual = json!({"activeThemes":[],"activeSets":["large","small"]});
        let preview = read(with_status(&manual), None).expect("manual sets");
        assert!(
            preview.report.issues.is_empty(),
            "{:?}",
            preview.report.issues
        );
        assert_eq!(width(&preview.document), 105.);
        let empty = json!({"activeThemes":[],"activeSets":[]});
        let preview = read(with_status(&empty), None).expect("disabled sets");
        assert_eq!(preview.report.tokens, 0);
        assert_eq!(preview.document.tokens.sets.len(), 2);
        assert_eq!(width(&preview.document), 70.);
        assert!(preview.report.issues.is_empty());
        assert_eq!(preview.report.bound_layers, 1);
        let doc = preview.document;
        let active = doc
            .apply(&[Operation::SetTheme {
                name: "Large".into(),
            }])
            .expect("enable");
        assert_eq!(width(&active.document), 105.);
        let undone = active.document.revert(&active.inverse).expect("disable");
        assert_eq!(undone.document, doc);
        assert_eq!(width(&undone.document), 70.);
        let redone = undone.document.revert(&undone.inverse).expect("redo");
        assert_eq!(redone.document, active.document);
    }

    #[test]
    fn mismatched_status_uses_the_exported_sets_and_reports_the_stale_theme() {
        let input = with_status(&json!({"activeThemes":["/Small"],"activeSets":["large"]}));
        let preview = read(input, None).expect("preview");
        assert_eq!(width(&preview.document), 105.);
        assert_ne!(preview.document.tokens.active, "Small");
        assert_eq!(preview.report.issues.len(), 1);
    }

    #[test]
    fn invalid_explicit_status_never_falls_back_to_legacy_metadata() {
        for status in [
            json!({"activeThemes":[]}),
            json!({"activeThemes":["/Small"], "activeSets":"small"}),
            json!(null),
        ] {
            assert!(read(with_status(&status), None).is_err());
        }
    }

    #[test]
    fn unavailable_token_sets_are_reported_without_selecting_an_unrelated_theme() {
        let input = with_status(&json!({"activeThemes":["/Missing"],"activeSets":["missing"]}));
        let preview = read(input, None).expect("preview");
        assert_eq!(preview.report.tokens, 0);
        assert_eq!(preview.document.tokens.sets.len(), 2);
        assert!(
            preview
                .report
                .issues
                .iter()
                .any(|issue| issue.reason.contains("missing"))
        );
    }
}
