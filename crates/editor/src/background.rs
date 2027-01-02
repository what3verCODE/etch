/// Браузер без поддержки общих потоков выполняет короткое задание после текущего кадра.
#[cfg_attr(
    target_arch = "wasm32",
    expect(
        clippy::unnecessary_wraps,
        reason = "На Desktop та же операция может завершиться ошибкой запуска потока"
    )
)]
pub fn run(work: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    #[cfg(target_arch = "wasm32")]
    {
        wasm_bindgen_futures::spawn_local(async move {
            work();
        });
        Ok(())
    }
    #[cfg(not(target_arch = "wasm32"))]
    std::thread::Builder::new().spawn(work).map(drop)
}
