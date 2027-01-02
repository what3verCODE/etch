//! Пробелы между словами получают свободную ширину. Глифы сохраняют исходные размеры.
use super::{Bounds, PositionedLine, Row};
use crate::text::Direction;
use num_traits::ToPrimitive as _;
use unicode_bidi::{Level, ParagraphBidiInfo};

impl Row<'_> {
    /// Собирает те же позиционные фрагменты, что и при импорте. Высота учитывается один раз на строку.
    pub(super) fn justify(
        &self,
        lines: &mut Vec<PositionedLine>,
        mut prefix: &str,
        direction: Direction,
        frame: Bounds,
    ) -> bool {
        let Some(last) = self.clusters.iter().rposition(|c| !c.whitespace) else {
            return false;
        };
        let visible = &self.clusters[..=last];
        let first = visible
            .iter()
            .position(|c| !c.whitespace)
            .unwrap_or_default();
        let gaps = visible[first..].iter().filter(|c| c.whitespace).count();
        let remaining = frame.width - visible.iter().map(|c| c.advance).sum::<f32>();
        if gaps == 0 || remaining <= 0. {
            return false;
        }
        let increment = remaining / gaps.to_f32().unwrap_or(1.);
        let offset = self.clusters.last().map_or(0, |c| c.end - self.text.len());
        let start = lines.len();
        let mut left = 0;
        let mut x = 0.;
        let mut trailing = 0.;
        for group in self.clusters.chunk_by(|a, b| a.whitespace == b.whitespace) {
            let Some(cluster) = group.last() else {
                continue;
            };
            let right = cluster.end - offset;
            let part = &self.text[left..right];
            let mut width = group.iter().map(|c| c.advance).sum::<f32>();
            if cluster.whitespace && left > 0 {
                if right < self.text.len() {
                    width = increment.mul_add(group.len().to_f32().unwrap_or_default(), width);
                } else {
                    trailing = width;
                }
            }
            lines.push(PositionedLine {
                text: format!("{prefix}{part}"),
                bounds: Bounds {
                    x,
                    width: width.max(0.01),
                    ..frame
                },
            });
            left = right;
            x += width;
            prefix = "";
        }
        if direction.needs_reordering(self.text) {
            self.reorder(direction, &mut lines[start..], trailing);
        }
        true
    }

    /// Порядок хранения остаётся логическим. Переставляются только координаты слов и пробелов.
    fn reorder(&self, direction: Direction, fragments: &mut [PositionedLine], trailing: f32) {
        let right = direction.right_to_left(self.text);
        let base = if right { Level::rtl() } else { Level::ltr() };
        let info = ParagraphBidiInfo::new(self.text, Some(base));
        let levels = info.reordered_levels(0..self.text.len());
        let mut offset = 0;
        let order = fragments
            .iter()
            .map(|fragment| {
                let level = levels[offset];
                offset += fragment.text.trim_start_matches('\n').len();
                level
            })
            .collect::<Vec<_>>();
        let mut x = if right { -trailing } else { 0. };
        for index in ParagraphBidiInfo::reorder_visual(&order) {
            let bounds = &mut fragments[index].bounds;
            bounds.x = x;
            x += bounds.width;
        }
    }
}
