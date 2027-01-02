use super::{Client, Remote};
use etch_core::{
    protocol::{Reply, Request, VERSION},
    transport::{MAX_JSON, bounded_json},
};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(catch,js_namespace=etch)]
    async fn exchange(version: u16, data: &[u8]) -> Result<JsValue, JsValue>;

    #[wasm_bindgen(catch,js_namespace=etch)]
    async fn upload(path: &str, data: &[u8]) -> Result<JsValue, JsValue>;

    #[wasm_bindgen(js_namespace=etch)]
    pub async fn delay(ms: u32);
}

fn bytes(value: Result<JsValue, JsValue>) -> Result<Vec<u8>, String> {
    let value = value.map_err(|e| e.as_string().unwrap_or_else(|| "Нет связи с Etch".into()))?;
    let data = wasm_bindgen_futures::js_sys::Uint8Array::new(&value);
    if data.length() > MAX_JSON {
        return Err("Слишком большой ответ Etch".into());
    }
    Ok(data.to_vec())
}

#[expect(
    clippy::future_not_send,
    reason = "Promise браузера выполняется только в том же потоке WebAssembly"
)]
impl Remote {
    #[must_use]
    pub fn link(&self, address: &str) -> String {
        let origin = web_sys::window()
            .and_then(|window| window.location().origin().ok())
            .unwrap_or_default();
        format!("{origin}/#{address}")
    }

    /// # Errors
    /// Возвращает отказ сервиса или ошибку передачи файла.
    pub async fn post(&self, path: &str, data: &[u8]) -> Result<Vec<u8>, String> {
        bytes(upload(path, data).await)
    }
}

#[expect(
    clippy::future_not_send,
    reason = "Promise браузера выполняется только в том же потоке WebAssembly"
)]
impl Client {
    #[must_use]
    pub fn browser() -> Self {
        Self {
            remote: Some(Remote {}),
            reconnected: false,
            validation: etch_core::document::ValidationCache::default(),
        }
    }

    async fn exchange(request: &Request) -> Result<Result<Reply, String>, String> {
        let data = bounded_json(request).map_err(|e| e.to_string())?;
        let response = bytes(exchange(VERSION, &data).await)?;
        serde_json::from_slice(&response).map_err(|e| e.to_string())
    }

    /// # Errors
    /// При потере ответа на запись проверяет квитанцию без повторной записи.
    pub async fn request(&mut self, request: Request) -> Result<Reply, String> {
        match Self::exchange(&request).await {
            Ok(result) => result,
            Err(error) => {
                self.reconnected = true;
                match request {
                    Request::Write(write) => Self::exchange(&Request::Check(write))
                        .await
                        .map_err(|why| format!("write outcome unknown: {error} ({why})"))?,
                    _ => Err(error),
                }
            }
        }
    }
}
