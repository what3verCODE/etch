use crate::{
    Editor,
    files::Dialog,
    style::{Icon, slot},
};
use eframe::egui::{self, Key, Modifiers, Rect, Ui};
use etch_core::{document::Page, scene::Scene};

#[derive(Clone, Copy)]
enum Binding {
    Press(Modifiers, Key),
    Go(Key),
    Mouse(Modifiers, &'static str),
}

impl Binding {
    fn label(self, ui: &Ui) -> String {
        match self {
            Self::Go(key) => format!("G {}", key.name()),
            Self::Mouse(modifiers, gesture) => {
                let keys = crate::style::keys(ui, modifiers);
                if keys.is_empty() {
                    gesture.to_owned()
                } else {
                    format!("{keys}+{gesture}")
                }
            }
            Self::Press(modifiers, key) => crate::style::shortcut(ui, modifiers, key),
        }
    }

    fn run(self, editor: &mut Editor, ui: &Ui, page: &Page, scene: &Scene) {
        editor.prefix = None;
        match self {
            Self::Go(key) => editor.go_shortcut(ui.ctx(), key, scene, page),
            Self::Press(m, key) if m.command => editor.command(key, m, scene, page),
            Self::Press(m, key) => editor.key(ui.ctx(), key, m, scene, page),
            Self::Mouse(..) => (),
        }
    }
}

#[derive(Clone, Copy)]
enum Needs {
    View,
    EditDocument,
    EditPage,
    EditSelection,
    HasSelection,
}

type Entry = (&'static str, Binding, Needs);
type Section = (&'static str, &'static [Entry]);

use Binding::{Go, Press};
use Needs::{EditDocument, EditPage, EditSelection, HasSelection, View};

const CTRL: Modifiers = Modifiers::COMMAND;
const SHIFT: Modifiers = Modifiers::SHIFT;
const ALT: Modifiers = Modifiers::ALT;
const NONE: Modifiers = Modifiers::NONE;
const CTRL_SHIFT: Modifiers = CTRL.plus(SHIFT);
const CTRL_ALT: Modifiers = CTRL.plus(ALT);

const MENU: &[Section] = &[
    (
        "Файл",
        &[
            ("Документы", Go(Key::D), View),
            ("Импортировать…", Press(CTRL, Key::O), EditDocument),
            ("Сохранить копию…", Press(CTRL_SHIFT, Key::S), View),
            ("Экспортировать…", Press(CTRL_SHIFT, Key::E), View),
        ],
    ),
    (
        "Правка",
        &[
            ("Отменить", Press(CTRL, Key::Z), EditDocument),
            ("Повторить", Press(CTRL_SHIFT, Key::Z), EditDocument),
            ("Найти слой", Press(CTRL, Key::F), View),
            ("Найти и заменить", Press(CTRL, Key::H), EditPage),
            ("Выделить всё", Press(CTRL, Key::A), View),
            ("Дублировать", Press(CTRL, Key::D), EditSelection),
            ("Переименовать", Press(ALT, Key::N), EditSelection),
            (
                "Отразить по горизонтали",
                Press(SHIFT, Key::H),
                EditSelection,
            ),
            ("Отразить по вертикали", Press(SHIFT, Key::V), EditSelection),
            ("Удалить", Press(NONE, Key::Delete), EditSelection),
        ],
    ),
    (
        "Слои",
        &[
            ("Сгруппировать", Press(CTRL, Key::G), EditSelection),
            ("Разгруппировать", Press(SHIFT, Key::G), EditSelection),
            (
                "Создать доску из выделения",
                Press(CTRL_ALT, Key::G),
                EditSelection,
            ),
            (
                "Новый компонент или вариант",
                Press(CTRL, Key::K),
                EditSelection,
            ),
            (
                "Отсоединить экземпляр",
                Press(CTRL_SHIFT, Key::K),
                EditSelection,
            ),
            ("Раскладка Flex", Press(SHIFT, Key::A), EditSelection),
            ("Раскладка Grid", Press(CTRL_SHIFT, Key::A), EditSelection),
            ("Создать маску", Press(CTRL, Key::M), EditSelection),
            ("Снять маску", Press(CTRL_SHIFT, Key::M), EditSelection),
            (
                "Скрыть или показать",
                Press(CTRL_SHIFT, Key::H),
                EditSelection,
            ),
            (
                "Заблокировать или разблокировать",
                Press(CTRL_SHIFT, Key::L),
                EditSelection,
            ),
        ],
    ),
    (
        "Вид",
        &[
            ("Воспроизвести прототип", Go(Key::V), View),
            ("Осмотреть макет", Go(Key::I), View),
            ("Масштаб 100 %", Press(SHIFT, Key::Num0), View),
            ("Изоляция выделения", Press(NONE, Key::F), View),
            ("Вместить страницу", Press(SHIFT, Key::Num1), View),
            (
                "Приблизить выделение",
                Press(SHIFT, Key::Num2),
                HasSelection,
            ),
            ("Дерево слоёв", Press(ALT, Key::L), View),
            ("Ресурсы", Press(ALT, Key::I), View),
            ("История", Press(CTRL_ALT, Key::H), View),
            ("Панели", Press(NONE, Key::Backslash), View),
        ],
    ),
    (
        "Настройки",
        &[
            ("Масштаб", Press(NONE, Key::K), EditPage),
            ("Сменить тему интерфейса", Press(ALT, Key::M), View),
            ("Линейки", Press(CTRL_SHIFT, Key::R), View),
            ("Направляющие и сетки", Press(CTRL, Key::Quote), View),
            ("Пиксельная сетка", Press(SHIFT, Key::Comma), View),
            ("Привязка к слоям", Press(CTRL, Key::Backslash), View),
            ("Привязка к направляющим", Press(CTRL_SHIFT, Key::G), View),
            (
                "Привязка к сеткам досок",
                Press(CTRL_SHIFT, Key::Quote),
                View,
            ),
            ("Привязка к пикселям", Press(NONE, Key::Comma), View),
        ],
    ),
];

const REFERENCE: &[Section] = &[
    (
        "Инструменты",
        &[
            ("Выделение", Press(NONE, Key::V), View),
            (
                "Приблизить под указателем",
                Binding::Mouse(NONE, "Z + клик"),
                View,
            ),
            (
                "Отдалить под указателем",
                Binding::Mouse(ALT, "Z + клик"),
                View,
            ),
            ("Рука", Press(NONE, Key::H), View),
            ("Доска", Press(NONE, Key::B), EditPage),
            ("Прямоугольник", Press(NONE, Key::R), EditPage),
            ("Эллипс", Press(NONE, Key::E), EditPage),
            ("Линия", Press(NONE, Key::L), EditPage),
            ("Стрелка", Press(SHIFT, Key::L), EditPage),
            ("Кривая", Press(NONE, Key::P), EditPage),
            ("Карандаш", Press(SHIFT, Key::C), EditPage),
            ("Текст", Press(NONE, Key::T), EditPage),
            ("Добавить изображение", Press(SHIFT, Key::K), EditPage),
            ("Выбор цвета", Press(NONE, Key::I), EditPage),
            ("Комментарий", Press(NONE, Key::C), View),
        ],
    ),
    (
        "Вложенные слои",
        &[
            (
                "Выбрать вложенную фигуру",
                Binding::Mouse(CTRL, "клик"),
                View,
            ),
            (
                "Открыть следующий уровень",
                Binding::Mouse(NONE, "Двойной клик"),
                View,
            ),
            (
                "Добавить слой или снять выделение",
                Binding::Mouse(SHIFT, "клик"),
                View,
            ),
            (
                "Выбрать слой под указателем",
                Binding::Mouse(NONE, "Правая кнопка"),
                View,
            ),
            ("Следующий слой", Press(NONE, Key::Tab), View),
            ("Предыдущий слой", Press(SHIFT, Key::Tab), View),
            (
                "Выбрать дочерние слои",
                Press(NONE, Key::Enter),
                HasSelection,
            ),
            ("Выбрать родителя", Press(SHIFT, Key::Enter), HasSelection),
        ],
    ),
    (
        "Выделение и оформление",
        &[
            ("Скопировать", Press(CTRL, Key::C), HasSelection),
            ("Скопировать ссылку", Press(ALT.plus(SHIFT), Key::C), View),
            ("Вырезать", Press(CTRL, Key::X), EditSelection),
            ("Вставить", Press(CTRL, Key::V), EditPage),
            (
                "Вставить и заменить",
                Press(CTRL_SHIFT, Key::V),
                EditSelection,
            ),
            (
                "Скопировать свойства",
                Press(CTRL_ALT, Key::C),
                HasSelection,
            ),
            ("Вставить свойства", Press(CTRL_ALT, Key::V), EditSelection),
            (
                "Выше на один слой",
                Press(CTRL, Key::ArrowUp),
                EditSelection,
            ),
            (
                "Ниже на один слой",
                Press(CTRL, Key::ArrowDown),
                EditSelection,
            ),
            (
                "На передний план",
                Press(CTRL_SHIFT, Key::ArrowUp),
                EditSelection,
            ),
            (
                "На задний план",
                Press(CTRL_SHIFT, Key::ArrowDown),
                EditSelection,
            ),
        ],
    ),
    (
        "Выравнивание",
        &[
            ("По левому краю", Press(ALT, Key::A), EditSelection),
            ("По центру горизонтали", Press(ALT, Key::H), EditSelection),
            ("По правому краю", Press(ALT, Key::D), EditSelection),
            ("По верхнему краю", Press(ALT, Key::W), EditSelection),
            ("По центру вертикали", Press(ALT, Key::V), EditSelection),
            ("По нижнему краю", Press(ALT, Key::S), EditSelection),
            (
                "Равные интервалы по горизонтали",
                Press(CTRL_ALT.plus(SHIFT), Key::H),
                EditSelection,
            ),
            (
                "Равные интервалы по вертикали",
                Press(CTRL_ALT.plus(SHIFT), Key::V),
                EditSelection,
            ),
        ],
    ),
    (
        "Фигуры и узлы",
        &[
            ("Объединить", Press(CTRL_ALT, Key::U), EditSelection),
            ("Вычесть", Press(CTRL_ALT, Key::D), EditSelection),
            ("Пересечь", Press(CTRL_ALT, Key::I), EditSelection),
            ("Исключить", Press(CTRL_ALT, Key::E), EditSelection),
            (
                "Редактировать контур",
                Press(NONE, Key::Enter),
                EditSelection,
            ),
            ("Сгладить узел", Press(NONE, Key::C), EditSelection),
            ("Сделать угловым", Press(NONE, Key::X), EditSelection),
            ("Соединить узлы", Press(NONE, Key::J), EditSelection),
            ("Разделить контур", Press(NONE, Key::K), EditSelection),
        ],
    ),
    (
        "Ввод текста",
        &[
            ("Полужирный", Press(CTRL, Key::B), EditSelection),
            ("Курсив", Press(CTRL, Key::I), EditSelection),
            ("Подчёркнутый", Press(CTRL, Key::U), EditSelection),
            (
                "Зачёркнутый",
                Press(ALT.plus(SHIFT), Key::Num5),
                EditSelection,
            ),
            (
                "Подтвердить текст или комментарий",
                Press(CTRL, Key::Enter),
                View,
            ),
        ],
    ),
    (
        "Справка",
        &[
            ("Горячие клавиши", Press(NONE, Key::Questionmark), View),
            ("Открыть справку с клавиатуры", Press(NONE, Key::F1), View),
        ],
    ),
];

impl Editor {
    pub(crate) fn show_shortcuts(&mut self) {
        self.dialog = Some(Dialog::Shortcuts(ShortcutHelp::default()));
    }

    const fn marked(&self, binding: Binding) -> bool {
        let Binding::Press(m, key) = binding else {
            return false;
        };
        let prefs = &self.preferences;
        match key {
            Key::F if !m.command => self.isolation.is_some(),
            Key::Backslash if m.command => prefs.dynamic,
            Key::Backslash => prefs.panels,
            Key::R if m.command && m.shift => prefs.rulers,
            Key::Quote if m.shift => prefs.guides.grids,
            Key::Quote => prefs.guides.visible,
            Key::G if m.command && m.shift => prefs.guides.snap,
            Key::Comma if m.shift => prefs.pixels.visible,
            Key::Comma => prefs.pixels.snap,
            _ => false,
        }
    }

    pub(super) fn main_menu(&mut self, ui: &Ui, head: Rect, page: &Page, scene: &Scene) {
        let button = Icon::More.button(
            ui,
            slot(head, head.width() - 30., 7., 30., 30.),
            "Главное меню",
            false,
            self.colors,
        );
        let editable = self.actor.can_edit() && self.pending.is_none();
        let selection = !self.canvas.selection.is_empty();
        let enabled = |needs| match needs {
            View => true,
            HasSelection => selection,
            EditDocument => editable,
            EditPage => editable && page.library.is_none(),
            EditSelection => editable && page.library.is_none() && selection,
        };
        let mut clicked = None;
        egui::Popup::menu(&button).width(212.).show(|ui| {
            ui.spacing_mut().interact_size.y = 28.;
            for &(section, entries) in MENU {
                ui.menu_button(section, |ui| {
                    ui.spacing_mut().interact_size.y = 28.;
                    for &(label, shortcut, needs) in entries {
                        let label = match shortcut {
                            Press(m, Key::K) if m.is_none() && self.canvas.scale_content => {
                                "Отключить пропорциональное масштабирование"
                            }
                            Press(m, Key::K) if m.is_none() => "Включить пропорциональный масштаб",
                            _ => label,
                        };
                        let item = egui::Button::new(label)
                            .shortcut_text(shortcut.label(ui))
                            .selected(self.marked(shortcut));
                        if ui.add_enabled(enabled(needs), item).clicked() {
                            clicked = Some(shortcut);
                            ui.close();
                        }
                    }
                });
            }
            ui.separator();
            if ui
                .add(egui::Button::new("Горячие клавиши").shortcut_text("?"))
                .clicked()
            {
                ui.close();
                self.show_shortcuts();
            }
        });
        if let Some(binding) = clicked {
            binding.run(self, ui, page, scene);
        }
    }
}

#[derive(Default)]
pub struct ShortcutHelp {
    query: String,
    focused: bool,
}

impl ShortcutHelp {
    pub(crate) fn show(&mut self, ui: &mut Ui) {
        ui.heading("Горячие клавиши");
        let input = ui.add(
            egui::TextEdit::singleline(&mut self.query)
                .hint_text("Найди действие или сочетание…")
                .desired_width(f32::INFINITY),
        );
        if !self.focused {
            input.request_focus();
            self.focused = true;
        }
        let query = self.query.trim().to_lowercase();
        let height = (ui.ctx().content_rect().height() - 190.).clamp(150., 530.);
        let mut found = false;
        let mut list = egui::ScrollArea::vertical()
            .max_height(height)
            .auto_shrink([false, false]);
        if input.changed() {
            list = list.vertical_scroll_offset(0.);
        }
        list.show(ui, |ui| {
            for &(section, entries) in MENU.iter().chain(REFERENCE) {
                let mut header = false;
                for &(label, binding, _) in entries {
                    let keys = binding.label(ui);
                    if !query.is_empty()
                        && !label.to_lowercase().contains(&query)
                        && !keys.to_lowercase().contains(&query)
                        && !section.to_lowercase().contains(&query)
                    {
                        continue;
                    }
                    if !header {
                        ui.add_space(10.);
                        ui.strong(section);
                        ui.separator();
                        header = true;
                        found = true;
                    }
                    ui.horizontal(|ui| {
                        ui.label(label);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(egui::RichText::new(keys).strong());
                        });
                    });
                }
            }
            if !found {
                ui.weak("Совпадений нет");
            }
        });
    }
}
