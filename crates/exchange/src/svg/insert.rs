//! Подготовка вставки разобранного SVG для окна и MCP.
use super::{Preview, Report};
use etch_core::{
    document::{Kind, Layer},
    edit::Operation,
};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

impl Preview {
    /// Размещает доску относительно родителя. Заданный ID сохраняет адреса всех слоёв при повторе запроса.
    ///
    /// # Errors
    /// Возвращает ошибку, если в результате импорта отсутствует доска или изображение.
    pub fn into_insert(
        mut self,
        parent: String,
        center: (f32, f32),
        id: Option<String>,
    ) -> Result<(Report, Vec<Operation>), String> {
        let mut layer = self
            .document
            .pages
            .first_mut()
            .and_then(|page| page.layers.pop())
            .ok_or("В файле нет доски SVG")?;
        let root = Arc::make_mut(&mut layer);
        root.bounds.x = center.0 - root.bounds.width / 2.;
        root.bounds.y = center.1 - root.bounds.height / 2.;
        let mut images = self.document.images;
        if let Some(id) = id {
            // Разбор выдаёт случайные ID. Сервис сверяет содержимое запроса с ранее записанным пакетом.
            let mut ids = Ids {
                root: &id,
                next: 0,
                images: HashMap::new(),
            };
            ids.assign(root);
            let mut remapped = BTreeMap::new();
            for (source, target) in ids.images {
                let image = images
                    .remove(&source)
                    .ok_or("В SVG нет указанного изображения")?;
                remapped.insert(target, image);
            }
            images = remapped;
            self.report.root = id;
        }
        let mut operations = images
            .into_iter()
            .map(|(id, image)| Operation::AddImage { id, image })
            .collect::<Vec<_>>();
        operations.push(Operation::Insert {
            parent,
            index: None,
            layer,
        });
        Ok((self.report, operations))
    }
}

struct Ids<'a> {
    root: &'a str,
    next: usize,
    images: HashMap<String, String>,
}

impl Ids<'_> {
    /// Номера зависят только от порядка слоёв в исходнике. Один файл может встречаться несколько раз.
    fn assign(&mut self, layer: &mut Layer) {
        layer.id = if self.next == 0 {
            self.root.to_owned()
        } else {
            format!("{}_{}", self.root, self.next)
        };
        self.next += 1;
        for asset in layer.image_assets_mut() {
            let index = self.images.len();
            let id = self
                .images
                .entry(asset.clone())
                .or_insert_with(|| format!("{}_image{index}", self.root));
            asset.clone_from(id);
        }
        if let Kind::Group { children } | Kind::Board { children } = &mut layer.kind {
            for child in children {
                self.assign(Arc::make_mut(child));
            }
        }
    }
}
