use super::{Context, Editor, Job, PathBuf};
#[cfg(target_arch = "wasm32")]
use super::{Dialog, mpsc};
use etch_client::{Export, Imported, Output, Remote};

#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(catch,js_namespace=etch)]
    async fn pick(images_only: bool) -> Result<JsValue, JsValue>;

    #[wasm_bindgen(catch,js_namespace=etch)]
    fn save(name: &str, data: &[u8]) -> Result<(), JsValue>;
}

fn imported(data: &[u8]) -> Result<Job, String> {
    serde_json::from_slice::<Imported>(data)
        .map(Job::Imported)
        .map_err(|why| why.to_string())
}

impl Editor {
    #[cfg(target_arch = "wasm32")]
    pub(super) fn browser_job(
        &mut self,
        ctx: &Context,
        job: impl Future<Output = Result<Job, String>> + 'static,
    ) {
        let (sender, reply) = mpsc::channel();
        let ctx = ctx.clone();
        wasm_bindgen_futures::spawn_local(async move {
            if sender.send(job.await).is_ok() {
                ctx.request_repaint();
            }
        });
        self.dialog = Some(Dialog::Waiting {
            reply,
            preview: false,
        });
    }

    #[cfg(target_arch = "wasm32")]
    pub(super) fn pick(&mut self, ctx: &Context, dropped: Option<web_sys::File>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        if !self.actor.can_edit() {
            self.error = Some("Нет прав на импорт".into());
            return;
        }
        self.browser_job(ctx, async move {
            let file = if let Some(file) = dropped {
                file
            } else {
                let Some(file) = choose(false).await? else {
                    return Ok(Job::Cancelled);
                };
                file
            };
            let path = PathBuf::from(file.name());
            let kind = path
                .extension()
                .and_then(std::ffi::OsStr::to_str)
                .unwrap_or_default()
                .to_ascii_lowercase();
            match kind.as_str() {
                "png" | "jpg" | "jpeg" | "webp" => Ok(Job::Photo(path, photo(&file).await?)),
                "etch" | "penpot" | "svg" => {
                    let bytes = read(&file, etch_core::transport::MAX_JSON as usize).await?;
                    imported(&service.post(&format!("import/{kind}"), &bytes).await?)
                }
                _ => Err("Неизвестный формат".into()),
            }
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn upload(&mut self, service: Remote, ctx: &Context, path: PathBuf, ext: String) {
        use std::io::Read;
        self.work(ctx, false, move || {
            if !matches!(ext.as_str(), "etch" | "penpot" | "svg") {
                return Err("Неизвестный формат".into());
            }
            let max = u64::from(etch_core::transport::MAX_JSON);
            let mut data = Vec::new();
            std::fs::File::open(path)
                .map_err(|why| why.to_string())?
                .take(max + 1)
                .read_to_end(&mut data)
                .map_err(|why| why.to_string())?;
            if data.len() as u64 > max {
                return Err("Файл больше 128 МиБ".into());
            }
            imported(&service.post(&format!("import/{ext}"), &data)?)
        });
    }

    pub(super) fn download(
        &mut self,
        ctx: &Context,
        service: Remote,
        dest: PathBuf,
        page: String,
        layers: Vec<String>,
        output: Output,
    ) {
        let state = &self.view.state;
        let job = Export {
            document: state.document.id.clone(),
            sequence: state.sequence,
            page,
            layers,
            output,
        };
        #[cfg(not(target_arch = "wasm32"))]
        self.work(ctx, false, move || {
            use std::io::Write;
            let data = export(&service, &job)?;
            etch_exchange::write_new(&dest, |file| {
                file.write_all(&data).map_err(|e| e.to_string())
            })?;
            Ok(Job::Saved(dest))
        });
        #[cfg(target_arch = "wasm32")]
        self.browser_job(ctx, async move {
            let data = export(&service, &job).await?;
            let name = dest
                .file_name()
                .and_then(std::ffi::OsStr::to_str)
                .ok_or("Неверное имя файла")?;
            save(name, &data).map_err(|_| "Не удалось скачать экспорт")?;
            Ok(Job::Saved(dest))
        });
    }
}

#[cfg_attr(not(target_arch = "wasm32"), maybe_async::must_be_sync)]
#[cfg_attr(
    target_arch = "wasm32",
    expect(
        clippy::future_not_send,
        reason = "Promise браузера выполняется только в том же потоке WebAssembly"
    )
)]
async fn export(service: &Remote, job: &Export) -> Result<Vec<u8>, String> {
    let data = serde_json::to_vec(job).map_err(|e| e.to_string())?;
    service.post("export", &data).await
}

#[cfg(target_arch = "wasm32")]
#[expect(
    clippy::future_not_send,
    reason = "Выбор файла происходит в потоке браузера"
)]
pub(super) async fn choose(images_only: bool) -> Result<Option<web_sys::File>, String> {
    let file = pick(images_only)
        .await
        .map_err(|_| "Не удалось выбрать файл")?;
    if file.is_null() {
        return Ok(None);
    }
    file.dyn_into()
        .map(Some)
        .map_err(|_| "Неверный файл".into())
}

#[cfg(target_arch = "wasm32")]
#[expect(
    clippy::future_not_send,
    reason = "Чтение объекта File выполняет браузер"
)]
async fn read(file: &web_sys::File, max: usize) -> Result<Vec<u8>, String> {
    if file.size() > f64::from(u32::try_from(max).map_err(|_| "Неверный лимит")?) {
        return Err("Файл слишком большой".into());
    }
    let buffer = wasm_bindgen_futures::JsFuture::from(file.array_buffer())
        .await
        .map_err(|_| "Не удалось прочитать файл")?;
    Ok(web_sys::js_sys::Uint8Array::new(&buffer).to_vec())
}

#[cfg(target_arch = "wasm32")]
#[expect(
    clippy::future_not_send,
    reason = "Чтение изображения выполняет браузер"
)]
pub(super) async fn photo(
    file: &web_sys::File,
) -> Result<std::sync::Arc<etch_core::media::Raster>, String> {
    let data = read(file, etch_core::media::MAX_BYTES).await?;
    etch_core::media::Raster::from_bytes(&data).map(std::sync::Arc::new)
}
