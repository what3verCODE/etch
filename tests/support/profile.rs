//! Prepare an isolated profile using the same service and write API as a client.
use etch_core::protocol::{Action, Actor, Write};
use std::{
    path::Path,
    thread,
    time::{Duration, Instant},
};

pub fn studio() -> etch_core::document::Document {
    serde_json::from_str(include_str!("../../crates/core/tests/fixtures/studio.json"))
        .expect("studio fixture")
}

pub fn prepare(path: &Path) {
    thread::scope(|scope| {
        let service = scope.spawn(|| etch_server::serve(path, None));
        let deadline = Instant::now() + Duration::from_secs(12);
        while !path.join("service.json").exists() {
            assert!(
                !service.is_finished() && Instant::now() < deadline,
                "test service failed to start"
            );
            thread::sleep(Duration::from_millis(10));
        }
        let mut client = etch_server::connect(path.to_owned(), Actor::Designer).expect("connect");
        let document = studio();
        client
            .write(Write {
                document: document.id.clone(),
                key: "starter".into(),
                action: Action::Create {
                    document,
                    project: None,
                },
            })
            .expect("create fixture");
        drop(client);
        service.join().expect("test service").expect("shutdown");
    });
}
