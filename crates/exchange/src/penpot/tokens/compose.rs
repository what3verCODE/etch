//! A Penpot file owns its token names. Only themes from the same file may
//! override one another, even if a linked library uses the exact same names.
use crate::penpot::{FileInfo, Report};
use etch_core::tokens::{Library, MAX_THEMES, Theme};
use std::collections::{BTreeMap, BTreeSet};

pub(super) type Names = BTreeMap<String, String>;

#[derive(Default)]
pub(super) struct Pool {
    sets: BTreeSet<String>,
    tokens: BTreeSet<String>,
    files: BTreeSet<String>,
    groups: BTreeSet<String>,
    themes: BTreeSet<String>,
}

/// Выбирает свободное имя в пределах ограничения формата Etch.
pub(super) fn unique(used: &mut BTreeSet<String>, base: &str) -> String {
    let mut suffix = String::new();
    let mut counter = used.len();
    loop {
        let end = base.floor_char_boundary(256 - suffix.len());
        let candidate = format!("{}{suffix}", &base[..end]);
        if used.insert(candidate.clone()) {
            return candidate;
        }
        counter += 1;
        suffix = format!(" ({counter})");
    }
}

impl Pool {
    /// Сохраняет за потребителем исходные имена всех подключённых палитр.
    pub(super) fn reserve(&mut self, provider: &Library) {
        for set in &provider.sets {
            self.tokens.extend(set.tokens.keys().cloned());
        }
    }

    pub(super) fn qualify(
        &mut self,
        file: &FileInfo,
        library: &mut Library,
        report: &mut Report,
        local: bool,
    ) -> Names {
        let prefix = if local {
            unique(&mut self.files, &format!("Локальные/{}", file.name))
        } else if file.id == report.source {
            String::new()
        } else {
            let display = file.name.trim();
            let title = if display.is_empty()
                || display.len() > 96
                || display.chars().any(char::is_control)
            {
                &file.id
            } else {
                display
            };
            unique(&mut self.files, title)
        };
        let qualify = |name: &str, separator: char| {
            if prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{prefix}{separator}{name}")
            }
        };
        let mut sets = Names::new();
        let mut names = Names::new();
        for set in &mut library.sets {
            let scoped = unique(&mut self.sets, &qualify(&set.name, '/'));
            sets.insert(std::mem::replace(&mut set.name, scoped.clone()), scoped);
            for name in set.tokens.keys() {
                names
                    .entry(name.clone())
                    .or_insert_with(|| unique(&mut self.tokens, &qualify(name, '.')));
            }
        }
        for set in &mut library.sets {
            let tokens = std::mem::take(&mut set.tokens);
            for (name, mut token) in tokens {
                token.map_references(|target| {
                    let to = names.entry(target.clone()).or_insert_with(|| {
                        report.warn(
                            None,
                            None,
                            &format!(
                                "В файле {} у токена «{name}» нет источника «{target}»",
                                file.id
                            ),
                        );
                        unique(&mut self.tokens, &qualify(target, '.'))
                    });
                    target.clone_from(to);
                });
                set.tokens.insert(names[&name].clone(), token);
            }
        }
        let mut groups = Names::new();
        let mut active = Vec::new();
        for theme in &mut library.themes {
            let current =
                theme.name == library.active || library.additional_active.contains(&theme.name);
            theme.name = unique(&mut self.themes, &qualify(&theme.name, '/'));
            let group = groups
                .entry(theme.group.clone())
                .or_insert_with(|| unique(&mut self.groups, &qualify(&theme.group, '/')));
            theme.group.clone_from(group);
            if current {
                active.push(theme.name.clone());
            }
            for set in &mut theme.sets {
                let scoped = &sets[set.as_str()];
                set.clone_from(scoped);
            }
        }
        let mut active = active.into_iter();
        library.active = active.next().unwrap_or_default();
        library.additional_active = active.collect();
        if let Some(selected) = &mut library.manual {
            for set in selected {
                set.clone_from(&sets[set.as_str()]);
            }
        }
        names
    }
}

/// Считает варианты, а не их произведение. Даже за пределами формата сохраняет наборы и результат.
pub(super) fn limit(library: &mut Library, report: &mut Report) {
    if library.themes.len() <= MAX_THEMES {
        return;
    }
    report.warn(
        None,
        None,
        &format!("Тем больше {MAX_THEMES}. Сохранены активные наборы и первые доступные варианты."),
    );
    let selected = library.active_themes();
    if selected.len() > MAX_THEMES {
        library.manual = Some(library.active_sets());
        library.active.clear();
        library.additional_active.clear();
        library.themes.truncate(MAX_THEMES);
        return;
    }
    let mut remaining = MAX_THEMES - selected.len();
    let selected: BTreeSet<_> = selected.into_iter().map(str::to_owned).collect();
    library.themes.retain(|theme| {
        if selected.contains(&theme.name) {
            true
        } else if remaining > 0 {
            remaining -= 1;
            true
        } else {
            false
        }
    });
}

/// Переносит выбор независимых файлов без предварительного перечисления сочетаний групп.
pub(super) fn combine(all: &mut Library, mut source: Library, report: &mut Report) {
    if source.is_empty() {
        return;
    }
    if all.is_empty() {
        *all = source;
        return;
    }
    if let (Some(left), Some(right)) = (&mut all.manual, &mut source.manual) {
        left.append(right);
    } else {
        // При смешении именованных и ручных палитр сохраняем независимый выбор второго файла.
        let mut names = all
            .themes
            .iter()
            .chain(&source.themes)
            .map(|theme| theme.name.clone())
            .collect();
        for catalog in [&mut *all, &mut source] {
            if let Some(sets) = catalog.manual.take()
                && !sets.is_empty()
            {
                let group = catalog
                    .themes
                    .first()
                    .map_or_else(String::new, |theme| theme.group.clone());
                catalog.active = unique(&mut names, "Активные наборы");
                catalog.themes.push(Theme {
                    name: catalog.active.clone(),
                    group,
                    sets,
                });
            }
        }
        if all.active.is_empty() {
            all.active = source.active;
        } else if !source.active.is_empty() {
            all.additional_active.push(source.active);
        }
        all.additional_active.extend(source.additional_active);
    }
    all.sets.extend(source.sets);
    all.themes.extend(source.themes);
    limit(all, report);
}
