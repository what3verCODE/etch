use eframe::egui::{self, Ui};
use etch_core::{
    document::rgb,
    tokens::{Library, Term, Token},
};
use std::collections::BTreeSet;

pub(super) enum Input {
    Color(String),
    Number(String),
    Family(String),
    Alias {
        target: String,
        factor: String,
    },
    Typography {
        family: Field,
        size: Field,
        weight: Field,
        line_height: Field,
        tracking: Field,
    },
}

pub(super) struct Field {
    text: String,
    reference: bool,
}

fn number(text: &str, label: &str) -> Result<f32, String> {
    text.trim()
        .replace(',', ".")
        .parse::<f32>()
        .ok()
        .filter(|value| value.is_finite())
        .ok_or_else(|| format!("Укажи число в поле «{label}»"))
}

fn name(value: &str) -> Result<String, String> {
    if value.trim().is_empty() || value.len() > 256 || value.chars().any(char::is_control) {
        return Err("Проверь имя шрифта или ссылку на токен".into());
    }
    Ok(value.to_owned())
}

fn input(ui: &mut Ui, label: &str, text: &mut String) {
    let label = ui.label(label);
    ui.add(egui::TextEdit::singleline(text).desired_width(187.))
        .labelled_by(label.id);
}

fn choices(ui: &mut Ui, text: &mut String, library: &Library) {
    ui.menu_button("Выбрать", |ui| {
        let names: BTreeSet<_> = library
            .sets
            .iter()
            .flat_map(|set| set.tokens.keys().map(String::as_str))
            .collect();
        if names.is_empty() {
            ui.weak("Нет токенов");
            return;
        }
        let names: Vec<_> = names.into_iter().collect();
        let height = ui.spacing().interact_size.y;
        egui::ScrollArea::vertical().max_height(190.).show_rows(
            ui,
            height,
            names.len(),
            |ui, range| {
                for &token in &names[range] {
                    if ui.selectable_label(text == token, token).clicked() {
                        token.clone_into(text);
                        ui.close();
                    }
                }
            },
        );
    });
}

impl Field {
    fn new<T: ToString>(term: &Term<T>) -> Self {
        match term {
            Term::Literal(value) => Self {
                text: value.to_string(),
                reference: false,
            },
            Term::Ref { target } => Self {
                text: target.clone(),
                reference: true,
            },
        }
    }

    fn show(&mut self, ui: &mut Ui, label: &str, library: &Library) {
        ui.push_id(label, |ui| {
            ui.horizontal(|ui| {
                input(ui, label, &mut self.text);
                ui.checkbox(&mut self.reference, "Ссылка");
                if self.reference {
                    choices(ui, &mut self.text, library);
                }
            })
        });
    }

    fn term<T>(&self, literal: impl FnOnce(&str) -> Result<T, String>) -> Result<Term<T>, String> {
        if self.reference {
            Ok(Term::Ref {
                target: name(&self.text)?,
            })
        } else {
            literal(&self.text).map(Term::Literal)
        }
    }
}

impl Input {
    pub(super) fn from_token(token: &Token) -> Self {
        match token {
            Token::Color { value } => Self::Color(value.clone()),
            Token::Number { value } => Self::Number(value.to_string()),
            Token::Family { value } => Self::Family(value.clone()),
            Token::Ref { target, factor } => Self::Alias {
                target: target.clone(),
                factor: factor.as_ref().map_or_default(ToString::to_string),
            },
            Token::Typography {
                family,
                size,
                weight,
                line_height,
                tracking,
            } => Self::Typography {
                family: Field::new(family),
                size: Field::new(size),
                weight: Field::new(weight),
                line_height: Field::new(line_height),
                tracking: Field::new(tracking),
            },
        }
    }

    pub(super) const fn label(&self) -> &'static str {
        match self {
            Self::Color(_) => "Цвет",
            Self::Number(_) => "Число",
            Self::Family(_) => "Шрифт",
            Self::Alias { .. } => "Ссылка",
            Self::Typography { .. } => "Типографика",
        }
    }

    pub(super) fn select_type(&mut self, ui: &mut Ui) {
        egui::ComboBox::from_label("Тип токена")
            .selected_text(self.label())
            .show_ui(ui, |ui| {
                for choice in [
                    Self::Color("#3578F6".into()),
                    Self::Number("8".into()),
                    Self::Family("Inter".into()),
                    Self::Alias {
                        target: String::new(),
                        factor: String::new(),
                    },
                    Self::Typography {
                        family: Field::new(&Term::Literal("Inter")),
                        size: Field::new(&Term::Literal(16)),
                        weight: Field::new(&Term::Literal(400)),
                        line_height: Field::new(&Term::Literal(1.25)),
                        tracking: Field::new(&Term::Literal(0)),
                    },
                ] {
                    let current = self.label() == choice.label();
                    if ui.selectable_label(current, choice.label()).clicked() && !current {
                        *self = choice;
                    }
                }
            });
    }

    pub(super) fn show(&mut self, ui: &mut Ui, library: &Library) {
        match self {
            Self::Color(color) => {
                ui.horizontal(|ui| {
                    input(ui, "HEX", color);
                    let mut rgb = rgb(color).unwrap_or_default();
                    if ui.color_edit_button_srgb(&mut rgb).changed() {
                        let [r, g, b] = rgb;
                        *color = format!("#{r:02X}{g:02X}{b:02X}");
                    }
                });
            }
            Self::Number(value) => {
                ui.horizontal(|ui| input(ui, "Значение", value));
            }
            Self::Family(value) => {
                ui.horizontal(|ui| input(ui, "Семейство", value));
            }
            Self::Alias { target, factor } => {
                ui.horizontal(|ui| {
                    input(ui, "Токен", target);
                    choices(ui, target, library);
                });
                ui.horizontal(|ui| input(ui, "Множитель", factor));
                ui.weak("Множитель необязателен. Его можно задать для числа.");
            }
            Self::Typography {
                family,
                size,
                weight,
                line_height,
                tracking,
            } => {
                family.show(ui, "Семейство", library);
                size.show(ui, "Кегль", library);
                weight.show(ui, "Насыщенность", library);
                line_height.show(ui, "Интерлиньяж", library);
                tracking.show(ui, "Трекинг", library);
            }
        }
    }

    pub(super) fn token(&self) -> Result<Token, String> {
        Ok(match self {
            Self::Color(value) => {
                if rgb(value).is_none() {
                    return Err("Укажи цвет в формате #RRGGBB".into());
                }
                Token::Color {
                    value: value.clone(),
                }
            }
            Self::Number(value) => Token::Number {
                value: number(value, "Значение")?,
            },
            Self::Family(value) => Token::Family {
                value: name(value)?,
            },
            Self::Alias { target, factor } => Token::Ref {
                target: name(target)?,
                factor: (!factor.trim().is_empty())
                    .then(|| number(factor, "Множитель"))
                    .transpose()?,
            },
            Self::Typography {
                family,
                size,
                weight,
                line_height,
                tracking,
            } => Token::Typography {
                family: family.term(name)?,
                size: size.term(|value| number(value, "Кегль"))?,
                weight: weight.term(|value| number(value, "Насыщенность"))?,
                line_height: line_height.term(|value| number(value, "Интерлиньяж"))?,
                tracking: tracking.term(|value| number(value, "Трекинг"))?,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_supported_tokens_keeps_typed_links_without_coercing_literals() {
        let tokens = [
            Token::Color {
                value: "#0033EE".into(),
            },
            Token::Number { value: -12.25 },
            Token::Family {
                value: "Inter".into(),
            },
            Token::Ref {
                target: "step".into(),
                factor: Some(1.25),
            },
            Token::Ref {
                target: "brand".into(),
                factor: None,
            },
            Token::Typography {
                family: Term::Literal("{Placeholder}".into()),
                size: Term::Ref {
                    target: "size".into(),
                },
                weight: Term::Literal(600.),
                line_height: Term::Ref {
                    target: "leading".into(),
                },
                tracking: Term::Literal(-0.3),
            },
        ];
        for token in tokens {
            assert_eq!(Input::from_token(&token).token().expect("save"), token);
        }
        let number = Input::Number("0,25".into()).token().expect("decimal comma");
        assert_eq!(number, Token::Number { value: 0.25 });
        for invalid in ["NaN", "-inf", "1e999", ""] {
            assert!(Input::Number(invalid.into()).token().is_err());
        }
    }
}
