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
}

fn unique(used: &mut BTreeSet<String>, base: &str) -> String {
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
    pub(super) fn qualify(
        &mut self,
        file: &FileInfo,
        library: &mut Library,
        report: &mut Report,
    ) -> Names {
        let prefix = if file.id == report.source {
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
        let mut used = BTreeSet::new();
        let active = std::mem::take(&mut library.active);
        for theme in &mut library.themes {
            let current = theme.name == active;
            theme.name = unique(&mut used, &qualify(&theme.name, '/'));
            if current {
                library.active.clone_from(&theme.name);
            }
            for set in &mut theme.sets {
                let scoped = &sets[set.as_str()];
                set.clone_from(scoped);
            }
        }
        names
    }
}

// Etch activates one theme, while Penpot can activate one per group. Include
// the whole product so that switching one group can preserve every other one.
pub(super) fn combine(all: &mut Library, mut source: Library, report: &mut Report) {
    if source.is_empty() {
        return;
    }
    if all.is_empty() {
        *all = source;
        return;
    }
    all.sets.extend(source.sets);
    let mut primary = std::mem::take(&mut all.themes);
    if primary.len().saturating_mul(source.themes.len()) > MAX_THEMES {
        report.warn(None, None, &format!(
            "Сочетаний тем больше {MAX_THEMES}. Сохранены исходное сочетание и все наборы токенов."
        ));
        primary.retain(|theme| theme.name == all.active);
        source.themes.retain(|theme| theme.name == source.active);
    }
    let mut used: BTreeSet<_> = primary.iter().map(|theme| theme.name.clone()).collect();
    let ordered = source
        .themes
        .iter()
        .filter(|theme| theme.name == source.active)
        .chain(
            source
                .themes
                .iter()
                .filter(|theme| theme.name != source.active),
        );
    for other in ordered {
        let default = other.name == source.active;
        for current in &primary {
            let mut choice = current.clone();
            choice.sets.extend_from_slice(&other.sets);
            if !default {
                choice.name = unique(&mut used, &format!("{} · {}", choice.name, other.name));
            }
            all.themes.push(choice);
        }
    }
}

pub(super) fn groups(
    themes: Vec<Theme>,
    membership: Vec<(&str, bool)>,
    order: &[String],
    report: &mut Report,
) -> Result<(Vec<Theme>, String), String> {
    let mut groups = Vec::<(&str, Library)>::new();
    for (theme, (name, active)) in themes.into_iter().zip(membership) {
        let index = groups
            .iter()
            .position(|(key, _)| *key == name)
            .unwrap_or_else(|| {
                groups.push((name, Library::default()));
                groups.len() - 1
            });
        let group = &mut groups[index].1;
        if active {
            if !group.active.is_empty() {
                return Err(format!("В группе «{name}» несколько активных тем"));
            }
            group.active.clone_from(&theme.name);
        }
        group.themes.push(theme);
    }
    let mut combined = Library::default();
    for (name, mut group) in groups {
        if group.active.is_empty() {
            let mut used = group
                .themes
                .iter()
                .map(|theme| theme.name.clone())
                .collect();
            group.active = unique(&mut used, &format!("{name}/Выключено"));
            group.themes.push(Theme {
                name: group.active.clone(),
                sets: Vec::new(),
            });
        }
        combine(&mut combined, group, report);
    }
    // Sets shared by several groups apply just once at their original position.
    for choice in &mut combined.themes {
        let selected: BTreeSet<_> = choice.sets.iter().collect();
        choice.sets = order
            .iter()
            .filter(|set| selected.contains(set))
            .cloned()
            .collect();
    }
    Ok((combined.themes, combined.active))
}
