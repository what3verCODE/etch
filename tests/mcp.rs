//! Exercise the real launcher, service, and stdio adapter in a disposable profile.
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};

struct Peer {
    child: Child,
    input: Option<ChildStdin>,
    replies: Receiver<String>,
    seq: u64,
}

impl Peer {
    fn start(dir: &Path, role: &str) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_etch"))
            .arg("--profile")
            .arg(dir)
            .args(["--role", role, "mcp"])
            .env_remove("ETCH_DATABASE_URL")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("launch client");
        let input = child.stdin.take();
        let stdout = child.stdout.take().expect("stdout");
        let (sender, replies) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if sender.send(line.expect("stdout line")).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            input,
            replies,
            seq: 0,
        }
    }

    fn send(&mut self, request: &Value) {
        writeln!(self.input.as_mut().expect("stdin"), "{request}").expect("send");
    }

    fn receive(&self) -> Value {
        let line = self
            .replies
            .recv_timeout(Duration::from_secs(20))
            .expect("server response");
        serde_json::from_str(&line).expect("stdout must contain only JSON-RPC")
    }

    fn rpc(&mut self, method: &str, params: Value) -> Value {
        self.seq += 1;
        let mut request = json!({"jsonrpc":"2.0","id":self.seq,"method":method});
        request["params"] = params;
        self.send(&request);
        let answer = self.receive();
        assert_eq!(answer["id"], self.seq);
        assert!(answer.get("error").is_none(), "{answer}");
        answer["result"].clone()
    }

    fn initialize(&mut self) {
        let result=self.rpc("initialize",json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"etch-test","version":"1"}}));
        assert_eq!(result["protocolVersion"], "2025-11-25");
        self.send(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    }

    fn call(&mut self, name: &str, arguments: Value) -> Value {
        let mut params = json!({"name":name});
        params["arguments"] = arguments;
        self.rpc("tools/call", params)
    }

    fn ok(&mut self, name: &str, arguments: Value) -> Value {
        let result = self.call(name, arguments);
        assert_ne!(result["isError"], true, "{result}");
        serde_json::from_str(result["content"][0]["text"].as_str().expect("text"))
            .expect("tool json")
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        drop(self.input.take());
        let until = Instant::now() + Duration::from_secs(5);
        while self.child.try_wait().expect("child status").is_none() {
            if Instant::now() >= until {
                self.child.kill().expect("stop unresponsive MCP");
                self.child.wait().expect("reap");
                assert!(thread::panicking(), "client did not stop after EOF");
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
fn the_agent_can_toggle_a_transparent_hotspot_without_changing_the_image() {
    let dir = tempfile::tempdir().expect("profile");
    let mut agent = Peer::start(dir.path(), "agent");
    agent.initialize();
    let target = json!({"document":"studio","page":"sample","layer_ids":["a"]});
    let image = json!({"document":"studio","page":"sample","layer":"board"});
    agent.ok(
        "apply_change",
        json!({"document":"studio","base":0,"key":"clear","label":"Убрать заливку",
        "operations":[{"op":"set","id":"a","fields":{"fill_opacity":0}}]}),
    );
    let before = agent.call("get_image", image.clone());
    assert_eq!(
        agent.ok("get_context", target.clone())["layers"][0]["fill_hit"],
        "visible"
    );
    agent.ok(
        "apply_change",
        json!({"document":"studio","base":1,"key":"hit","label":"Прозрачная область",
        "operations":[{"op":"set","id":"a","fields":{"fill_hit":"transparent"}}]}),
    );
    assert_eq!(agent.call("get_image", image), before);
    assert_eq!(
        agent.ok("get_context", target.clone())["layers"][0]["fill_hit"],
        "transparent"
    );
    agent.ok(
        "undo_change",
        json!({"document":"studio","base":2,"revision":2,"key":"undo-hit"}),
    );
    assert_eq!(
        agent.ok("get_context", target)["layers"][0]["fill_hit"],
        "visible"
    );
}

#[test]
fn the_agent_can_hide_an_outline_without_disturbing_lower_lines_or_the_layer_opacity() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let dir = tempfile::tempdir().expect("profile");
    let mut agent = Peer::start(dir.path(), "agent");
    let mut viewer = Peer::start(dir.path(), "viewer");
    agent.initialize();
    viewer.initialize();
    let target = json!({"document":"studio","page":"sample","layer_ids":["a"]});
    let image = json!({"document":"studio","page":"sample","layer":"a"});
    let original = viewer.ok("get_context", target.clone());
    assert!(original["layers"][0].get("additional_strokes").is_none());
    agent.ok(
        "apply_change",
        json!({"document":"studio","base":0,"key":"borders","label":"Двойная обводка","operations":[
            {"op":"set","id":"a","fields":{"fill":"#FFFFFF","radius":0,"opacity":0.5,
              "stroke":{"color":"#FF0000","width":4,"alignment":"inner"},
              "additional_strokes":[{"color":"#0000FF","width":10,"alignment":"inner"},
                  {"color":"#00FF00","width":16,"alignment":"inner","hidden":true}]}}
        ]}),
    );
    let first = viewer.ok("get_context", target.clone());
    let lines = &first["layers"][0]["additional_strokes"];
    assert_eq!(lines[0]["color"], "#0000FF");
    assert_eq!(lines[1]["hidden"], true);
    let sample = |response: &Value| {
        let bytes = STANDARD
            .decode(response["content"][0]["data"].as_str().expect("image"))
            .expect("PNG");
        let bitmap = resvg::tiny_skia::Pixmap::decode_png(&bytes).expect("bitmap");
        [1, 7, 15].map(|x| {
            let pixel = bitmap.pixel(x, bitmap.height() / 2).expect("midpoint");
            // get_image samples the visible canvas over the white board.
            assert_eq!(pixel.alpha(), 255);
            [pixel.red(), pixel.green(), pixel.blue()].map(|channel| match channel {
                127..=128 => false,
                255 => true,
                _ => panic!("unexpected compositing: {pixel:?}"),
            })
        })
    };
    let both = viewer.call("get_image", image.clone());
    let blue = [false, false, true];
    assert_eq!(sample(&both), [[true, false, false], blue, [true; 3]]);
    agent.ok("apply_change",json!({"document":"studio","base":1,"key":"hide-upper","label":"Скрыть красную","operations":[
        {"op":"set","id":"a","fields":{"stroke":{"color":"#FF0000","width":4,"alignment":"inner","hidden":true}}}
    ]}));
    let hidden = viewer.ok("get_context", target.clone());
    assert_eq!(hidden["layers"][0]["stroke"]["hidden"], true);
    assert_eq!(hidden["layers"][0]["additional_strokes"], *lines);
    assert_eq!(
        sample(&viewer.call("get_image", image.clone())),
        [blue, blue, [true; 3]]
    );
    agent.ok(
        "undo_change",
        json!({"document":"studio","base":2,"revision":2,"key":"bring-back"}),
    );
    assert_eq!(viewer.call("get_image", image), both);
    assert_eq!(viewer.ok("get_context", target)["layers"], first["layers"]);
}

/// Снимок холста и экспорт слоя должны расходиться только в явно заданном режиме.
#[test]
fn isolated_layer_exports_keep_alpha_and_read_the_requested_version() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let dir = tempfile::tempdir().expect("profile");
    let mut agent = Peer::start(dir.path(), "agent");
    let mut viewer = Peer::start(dir.path(), "viewer");
    agent.initialize();
    viewer.initialize();
    let catalog = viewer.rpc("tools/list", json!({}));
    let tool = catalog["tools"]
        .as_array()
        .expect("catalog")
        .iter()
        .find(|t| t["name"] == "get_image")
        .expect("image");
    let schema = &tool["inputSchema"]["properties"];
    assert!(schema["mode"].is_object() && schema["format"].is_object());
    assert_eq!(tool["annotations"]["readOnlyHint"], true);

    agent.ok(
        "apply_change",
        json!({"document":"studio","key":"opacity","base":0,"label":"Opacity","operations":[
            {"op":"set","id":"a","fields":{"fill":"#FF0000","opacity":0.5,"radius":0}}
        ]}),
    );
    let saved = agent.ok(
        "save_version",
        json!({"document":"studio","key":"save","base":1,"name":"Alpha"}),
    );
    let canvas = json!({"document":"studio","page":"sample","layer":"a","revision":1});
    let mut isolated = canvas.clone();
    isolated["mode"] = json!("shape");
    let image = viewer.call("get_image", isolated.clone());
    let load = |response: &Value| {
        assert_eq!(
            response["content"][0]["mimeType"], "image/png",
            "{response}"
        );
        let bytes = STANDARD
            .decode(response["content"][0]["data"].as_str().expect("image"))
            .expect("png");
        resvg::tiny_skia::Pixmap::decode_png(&bytes).expect("bitmap")
    };
    let source = load(&viewer.call("get_image", canvas));
    let cutout = load(&image);
    let center =
        |p: &resvg::tiny_skia::Pixmap| p.pixel(p.width() / 2, p.height() / 2).expect("center");
    assert_eq!(center(&source).alpha(), 255);
    assert_eq!(center(&cutout).alpha(), 128);
    let mut scaled = isolated.clone();
    scaled["scale"] = json!(2);
    assert_eq!(
        load(&viewer.call("get_image", scaled.clone())).width(),
        2 * cutout.width()
    );
    scaled["format"] = json!("svg");
    let svg = viewer.call("get_image", scaled.clone());
    let content = &svg["content"][0];
    assert_eq!(content["type"], "text");
    let xml = content["text"].as_str().expect("source");
    assert!(xml.starts_with("<svg") && xml.contains("#FF0000") && xml.contains("opacity=\"0.5\""));
    scaled["mode"] = json!("canvas");
    let full = viewer.call("get_image", scaled);
    let background = full["content"][0]["text"].as_str().expect("canvas SVG");
    assert!(background.starts_with("<svg") && background.contains("#FF0000"));
    assert_ne!(background, xml);

    for (field, value) in [
        ("mode", json!("unknown")),
        ("format", json!("pdf")),
        ("layer", json!(null)),
        ("layer", json!("absent")),
        ("bounds", json!({"x":0,"y":0,"width":20,"height":10})),
        ("scale", json!(0)),
        ("page", json!("missing")),
        ("filePath", json!("ignored.png")),
    ] {
        let mut invalid = isolated.clone();
        invalid[field] = value;
        assert_eq!(
            viewer.call("get_image", invalid)["isError"],
            true,
            "{field}"
        );
    }
    agent.ok(
        "undo_change",
        json!({"document":"studio","key":"opaque","base":1,"revision":1}),
    );
    assert_eq!(viewer.call("get_image", isolated.clone())["isError"], true);
    isolated["version"] = saved["sequence"].clone();
    assert_eq!(viewer.call("get_image", isolated), image);
}

#[test]
fn the_agent_can_change_a_lower_paint_without_losing_the_top_or_the_original_image() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let dir = tempfile::tempdir().expect("profile");
    let mut agent = Peer::start(dir.path(), "agent");
    let mut viewer = Peer::start(dir.path(), "viewer");
    agent.initialize();
    viewer.initialize();
    let target = json!({"document":"studio","page":"sample","layer_ids":["a"]});
    let image = json!({"document":"studio","page":"sample","layer":"a"});
    let initial = viewer.call("get_image", image.clone());
    let original = viewer.ok("get_context", target.clone());
    assert!(original["layers"][0].get("additional_fills").is_none());
    agent.ok("apply_change",json!({"document":"studio","base":0,"key":"fill-stack","label":"Красная вуаль","operations":[
        {"op":"set","id":"a","fields":{"fill":"#FF0000","fill_opacity":0.5,
          "additional_fills":[{"color":"#0000FF","opacity":0.5},{"color":"#00FF00"}]}}
    ]}));
    let painted = viewer.ok("get_context", target.clone());
    let paint = &painted["layers"][0];
    assert_eq!(paint["additional_fills"][0]["color"], "#0000FF");
    assert_eq!(paint["additional_fills"][1]["opacity"], 1.);
    let png = |peer: &mut Peer| {
        let response = peer.call("get_image", image.clone());
        let bytes = STANDARD
            .decode(response["content"][0]["data"].as_str().expect("image"))
            .expect("PNG");
        let bitmap = resvg::tiny_skia::Pixmap::decode_png(&bytes).expect("bitmap");
        let center = bitmap
            .pixel(bitmap.width() / 2, bitmap.height() / 2)
            .expect("center");
        [center.red(), center.green(), center.blue(), center.alpha()]
    };
    let [red, green, blue, alpha] = png(&mut viewer);
    assert!((127..=128).contains(&red) && (63..=65).contains(&green) && (63..=65).contains(&blue));
    assert_eq!(alpha, 255);
    let invalid = agent.call(
        "apply_change",
        json!({"document":"studio","base":1,"key":"bad","label":"Ошибочная краска","operations":[
            {"op":"set","id":"a","fields":{"fill":"#000000"}},
            {"op":"set","id":"a","fields":{"additional_fills":[{"color":"#00FF00","opacity":3}]}}
        ]}),
    );
    assert_eq!(invalid["isError"], true);
    assert_eq!(
        viewer.ok("get_context", target.clone())["layers"],
        painted["layers"]
    );
    agent.ok("apply_change",json!({"document":"studio","base":1,"key":"blue","label":"Только синяя подложка","operations":[
        {"op":"set","id":"a","fields":{"additional_fills":[{"color":"#0000FF"}]}}
    ]}));
    assert_eq!(
        viewer.ok("get_context", target.clone())["layers"][0]["fill"],
        "#FF0000"
    );
    let [red, green, blue, alpha] = png(&mut viewer);
    assert!((127..=128).contains(&red) && (127..=128).contains(&blue));
    assert_eq!((green, alpha), (0, 255));
    for (base, revision) in [(2, 2), (3, 1)] {
        agent.ok("undo_change",json!({"document":"studio","base":base,"revision":revision,"key":format!("undo-{revision}")}));
    }
    assert_eq!(viewer.call("get_image", image), initial);
    assert_eq!(
        viewer.ok("get_context", target)["layers"],
        original["layers"]
    );
}

/// Один пакет меняет ровно 256 значений. Единичная отмена из другого окна возвращает все пиксели.
#[test]
fn one_cross_client_undo_recovers_all_swatches_after_an_atomic_opacity_change() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    let dir = tempfile::tempdir().expect("profile");
    let mut agent = Peer::start(dir.path(), "agent");
    let mut designer = Peer::start(dir.path(), "designer");
    agent.initialize();
    designer.initialize();
    let ids = (0..256).map(|i| format!("swatch{i}")).collect::<Vec<_>>();
    let children = ids
        .iter()
        .enumerate()
        .map(|(i, id)| {
            json!({
                "id":id,"name":"Образец","kind":{"type":"rectangle"},"fill":"#B1B2B5",
                "bounds":{"x":85+i%16*25,"y":84+i/16*20,"width":20,"height":16}
            })
        })
        .collect::<Vec<_>>();
    let setup = json!({"document":"studio","base":0,"key":"grid","label":"Палитра","operations":[
        {"op":"insert","parent":"sample","layer":{"id":"palette","name":"Палитра",
        "kind":{"type":"board","children":children},"bounds":{"x":162,"y":212,"width":640,"height":480},"fill":"#FFFFFF"}}
    ]});
    designer.ok("apply_change", setup);
    let image = json!({"document":"studio","page":"sample","mode":"shape","layer":"palette"});
    let inspect = |reader: &mut Peer, opacity: f64| {
        let context = reader.ok(
            "get_context",
            json!({"document":"studio","page":"sample","layer_ids":ids,"limit":256}),
        );
        let layers = context["layers"].as_array().expect("swatches");
        assert_eq!(layers.len(), 256);
        assert!(layers.iter().zip(&ids).all(|(layer, id)| layer["id"] == *id
            && (layer["opacity"].as_f64().expect("opacity") - opacity).abs() < 0.000_001));
        let result = reader.call("get_image", image.clone());
        STANDARD
            .decode(result["content"][0]["data"].as_str().expect("image"))
            .expect("PNG")
    };
    let original = inspect(&mut agent, 1.);
    let changes = ids
        .iter()
        .map(|id| json!({"op":"set","id":id,"fields":{"opacity":0.83}}))
        .collect::<Vec<_>>();
    let edit = json!({"document":"studio","base":1,"key":"fade","label":"Прозрачность","operations":changes});
    let mut invalid = edit.clone();
    invalid["operations"][255]["id"] = json!("missing");
    assert_eq!(agent.call("apply_change", invalid)["isError"], true);
    assert_eq!(inspect(&mut designer, 1.), original);
    let receipt = agent.ok("apply_change", edit.clone());
    assert_eq!(receipt["revision"], 2);
    assert_eq!(agent.ok("apply_change", edit), receipt);
    let faded = inspect(&mut designer, 0.83);
    let pixels = resvg::tiny_skia::Pixmap::decode_png(&faded).expect("image");
    for i in 0..256 {
        let color = pixels
            .pixel(90 + i % 16 * 25, 90 + i / 16 * 20)
            .expect("sample");
        assert_eq!(
            [color.red(), color.green(), color.blue(), color.alpha()],
            [190, 191, 193, 255]
        );
    }
    for revision in 2..=4 {
        designer.ok("undo_change",json!({"document":"studio","key":format!("undo-{revision}"),"base":revision,"revision":revision}));
        if revision == 3 {
            assert_eq!(inspect(&mut agent, 0.83), faded);
        } else {
            assert_eq!(inspect(&mut agent, 1.), original);
        }
    }
}

#[test]
fn an_agent_can_place_a_multiline_label_at_the_bottom_and_restore_its_center() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let dir = tempfile::tempdir().expect("profile");
    let mut agent = Peer::start(dir.path(), "agent");
    let mut viewer = Peer::start(dir.path(), "viewer");
    agent.initialize();
    viewer.initialize();
    let setup = json!({"document":"studio","base":0,"key":"label","label":"Две строки","operations":[
        {"op":"insert","parent":"sample","layer":{"id":"price-box","name":"Плашка",
            "kind":{"type":"board","children":[{"id":"block-price-label","name":"Цена","fill":"#101010",
                "kind":{"type":"text","text":"Цена\n500 ₽","size":16,"line_height":1.25,
                    "ranges":[{"start":5,"end":8,"style":{"weight":700}}]},
                "bounds":{"x":0,"y":0,"width":180,"height":160}}]},
            "fill":"#FFFFFF","bounds":{"x":1000,"y":60,"width":180,"height":160}}}
    ]});
    agent.ok("apply_change", setup);
    let inspect = |viewer: &mut Peer| {
        let response = viewer.call(
            "get_image",
            json!({
                "document":"studio","page":"sample","layer":"price-box"
            }),
        );
        let data = response["content"][0]["data"].as_str().expect("image");
        let bytes = STANDARD.decode(data).expect("PNG");
        let bitmap = resvg::tiny_skia::Pixmap::decode_png(&bytes).expect("label");
        assert_eq!((bitmap.width(), bitmap.height()), (180, 160));
        let y = bitmap
            .pixels()
            .iter()
            .position(|p| p.red() < 100 && p.alpha() > 200)
            .expect("visible text")
            / 180;
        (y, bytes)
    };
    let align = |base: u64, value: &str| {
        json!({"document":"studio","base":base,"key":value,
        "label":"Выровнять блок","operations":[{"op":"set","id":"block-price-label","fields":{
            "text_options":{"vertical_align":value}
        }}]})
    };
    let target = json!({"document":"studio","page":"sample","layer_ids":["block-price-label"]});
    let (top, _) = inspect(&mut viewer);
    let invalid = agent.call("apply_change", align(1, "diagonal"));
    assert_eq!(invalid["isError"], true, "{invalid}");
    agent.ok("apply_change", align(1, "center"));
    let middle = inspect(&mut viewer);
    assert!(
        (55..=65).contains(&middle.0.saturating_sub(top)),
        "top {top}, center {}",
        middle.0
    );
    agent.ok("apply_change", align(2, "bottom"));
    let (bottom, _) = inspect(&mut viewer);
    assert!(
        (115..=125).contains(&bottom.saturating_sub(top)),
        "top {top}, bottom {bottom}"
    );
    let row = viewer.ok("get_context", target.clone());
    let label = &row["layers"][0];
    assert_eq!(label["kind"]["options"]["vertical_align"], "bottom");
    assert_eq!(label["kind"]["ranges"][0]["style"]["weight"], 700);
    assert_eq!(label["bounds"]["height"], 160.);
    agent.ok(
        "undo_change",
        json!({"document":"studio","base":3,"revision":3,"key":"restore-center"}),
    );
    let state = viewer.ok("get_context", target);
    assert_eq!(
        state["layers"][0]["kind"]["options"]["vertical_align"],
        "center"
    );
    assert_eq!(inspect(&mut viewer), middle);
}

#[test]
fn text_ranges_over_mcp_are_atomic_readable_reversible_and_grapheme_safe() {
    let dir = tempfile::tempdir().expect("profile");
    let mut peer = Peer::start(dir.path(), "agent");
    peer.initialize();
    let subject = json!({"document":"studio","page":"posters","layer_ids":["print-a"]});
    let original = peer.ok("get_context", subject.clone());
    let fields = json!({"text":"Мы 👩‍💻 тут","ranges":[
        {"start":3,"end":6,"style":{"fill":"#654321","weight":700}},
        {"start":7,"end":10,"style":{"italic":true}}
    ]});
    let mut edit = json!({"document":"studio","key":"inline","base":0,"label":"Style two words",
        "operations":[{"op":"set","id":"print-a","fields":fields}]});
    edit["operations"][0]["fields"]["ranges"][0]["end"] = json!(4);
    let rejected = peer.call("apply_change", edit.clone());
    assert_eq!(rejected["isError"], true, "{rejected}");
    assert_eq!(
        peer.ok("get_context", subject.clone())["layers"],
        original["layers"]
    );
    edit["key"] = json!("corrected");
    edit["operations"][0]["fields"] = fields.clone();
    let receipt = peer.ok("apply_change", edit.clone());
    assert_eq!(peer.ok("apply_change", edit), receipt);
    let result = peer.ok("get_context", subject.clone());
    let kind = &result["layers"][0]["kind"];
    assert_eq!(kind["text"], fields["text"]);
    assert_eq!(kind["ranges"], fields["ranges"]);
    peer.ok(
        "apply_change",
        json!({"document":"studio","base":1,"key":"reset","label":"Clear formatting",
        "operations":[{"op":"set","id":"print-a","fields":{"ranges":[]}}]}),
    );
    let clear = peer.ok("get_context", subject.clone());
    assert!(clear["layers"][0]["kind"].get("ranges").is_none());
    assert_eq!(clear["layers"][0]["kind"]["text"], fields["text"]);
    peer.ok(
        "undo_change",
        json!({"document":"studio","key":"undo","base":2,"revision":2}),
    );
    assert_eq!(peer.ok("get_context", subject)["layers"], result["layers"]);
    let tools = peer.rpc("tools/list", json!({}));
    let tool = tools["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .find(|tool| tool["name"] == "apply_change")
        .expect("edit");
    let schema = tool["inputSchema"].to_string();
    for field in [
        "ranges",
        "typography",
        "fill_opacity",
        "tracking",
        "decoration",
    ] {
        assert!(schema.contains(field), "{field}");
    }
    let help = tool["description"].as_str().expect("help");
    assert!(
        help.contains("fields.ranges") && help.contains("Unicode") && help.contains("grapheme"),
        "{help}"
    );
}

#[test]
fn a_viewer_flag_preserves_navigation_and_can_be_reset_or_undone_over_mcp() {
    let dir = tempfile::tempdir().expect("profile");
    let mut peer = Peer::start(dir.path(), "agent");
    peer.initialize();
    let subject = json!({"document":"studio","page":"posters"});
    let initial = peer.ok("get_context", subject.clone());
    let lookup = |data: &serde_json::Value, id: &str| {
        data["layers"]
            .as_array()
            .expect("layers")
            .iter()
            .find(|layer| layer["id"] == id)
            .expect("board")
            .clone()
    };
    let event = lookup(&initial, "event");
    assert!(
        event
            .get("hide_in_viewer")
            .is_some_and(serde_json::Value::is_null)
    );
    assert_eq!(event["viewer_screen"], true);
    assert_eq!(lookup(&initial, "cover")["viewer_screen"], false);
    let change = json!({"document":"studio","key":"viewer","base":0,"label":"Exclude screen","operations":[
        {"op":"set","id":"event","fields":{"hide_in_viewer":true}},
        {"op":"set","id":"cover","fields":{"hide_in_viewer":false}}
    ]});
    peer.ok("apply_change", change);
    let after = peer.ok("get_context", subject.clone());
    assert_eq!(lookup(&after, "event")["hide_in_viewer"], true);
    assert_eq!(lookup(&after, "event")["viewer_screen"], false);
    assert_eq!(lookup(&after, "event")["hidden"], false);
    assert_eq!(lookup(&after, "cover")["viewer_screen"], true);
    assert_eq!(
        lookup(&after, "cover")["click"],
        lookup(&initial, "cover")["click"]
    );
    peer.ok(
        "undo_change",
        json!({"document":"studio","key":"undo","base":1,"revision":1}),
    );
    assert_eq!(
        peer.ok("get_context", subject.clone())["layers"],
        initial["layers"]
    );
    peer.ok(
        "undo_change",
        json!({"document":"studio","key":"redo","base":2,"revision":2}),
    );
    let reset = json!({"document":"studio","key":"reset","base":3,"label":"Reset visibility","operations":[
        {"op":"set","id":"cover","fields":{"hide_in_viewer":null}}
    ]});
    peer.ok("apply_change", reset);
    assert_eq!(
        lookup(&peer.ok("get_context", subject), "cover"),
        lookup(&initial, "cover")
    );
}

#[test]
fn applying_constraints_over_mcp_updates_the_scene_and_the_same_undo_restores_the_original() {
    let dir = tempfile::tempdir().expect("profile");
    let mut peer = Peer::start(dir.path(), "agent");
    peer.initialize();
    let tools = peer.rpc("tools/list", json!({}));
    let schema = tools["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .find(|tool| tool["name"] == "apply_change")
        .expect("edit")["inputSchema"]
        .to_string();
    for key in [
        "constraints_h",
        "constraints_v",
        "left_right",
        "top_bottom",
        "proportion_lock",
    ] {
        assert!(schema.contains(key), "{key}");
    }
    let subject = json!({"document":"studio","page":"sample"});
    let before = peer.ok("get_context", subject.clone());
    let change = json!({"document":"studio","key":"pin","base":0,"label":"Anchor and resize","operations":[
        {"op":"set","id":"a","fields":{"constraints_h":"right","constraints_v":"bottom"}},
        {"op":"set","id":"b","fields":{"proportion_lock":true,"width":100}},
        {"op":"set","id":"board","fields":{"width":800,"height":450}}
    ]});
    let receipt = peer.ok("apply_change", change.clone());
    assert_eq!(peer.ok("apply_change", change), receipt);
    let after = peer.ok("get_context", subject.clone());
    assert_eq!(after["layers"][1]["constraints_h"], "right");
    assert_eq!(after["layers"][1]["constraints_v"], "bottom");
    assert_eq!(after["layers"][1]["bounds"]["x"], 240.);
    assert_eq!(after["layers"][1]["world_bounds"]["y"], 180.);
    assert_eq!(after["layers"][2]["proportion_lock"], true);
    assert_eq!(after["layers"][2]["bounds"]["height"], 90.);
    peer.ok(
        "undo_change",
        json!({"document":"studio","key":"undo","base":1,"revision":1}),
    );
    assert_eq!(
        peer.ok("get_context", subject.clone())["layers"],
        before["layers"]
    );
    peer.ok(
        "undo_change",
        json!({"document":"studio","key":"redo","base":2,"revision":2}),
    );
    assert_eq!(peer.ok("get_context", subject)["layers"], after["layers"]);
}

/// Снимок справочника остаётся независимым от правок потребителя и ограничений на запись.
#[test]
fn an_imported_token_source_switches_once_and_only_in_the_authorized_document() {
    let mut document = etch_core::document::Document::starter();
    let local = document.tokens.as_ref().clone();
    let mut provider = local.clone();
    provider.active = "Коралл".into();
    document.tokens = std::sync::Arc::new(
        local
            .with_sources(
                "owner",
                vec![("lib".into(), "Палитра".into(), provider)],
                std::collections::BTreeSet::new(),
                None,
            )
            .expect("sources"),
    );
    let dir = tempfile::tempdir().expect("profile");
    std::sync::Arc::make_mut(&mut document.external_libraries).insert(
        "missing".into(),
        etch_core::library::ExternalLibrary {
            name: Some("Other".into()),
            slug: Some("other".into()),
            used_by: ["owner".into()].into(),
            ..etch_core::library::ExternalLibrary::default()
        },
    );
    let file = dir.path().join("sources.etch");
    etch_exchange::portable::save(&document, &file).expect("save");
    let mut peer = Peer::start(dir.path(), "agent");
    let mut viewer = Peer::start(dir.path(), "viewer");
    peer.initialize();
    viewer.initialize();
    let output = Command::new(env!("CARGO_BIN_EXE_etch"))
        .arg("--profile")
        .arg(dir.path())
        .arg("import")
        .arg(&file)
        .arg("--apply")
        .env_remove("ETCH_DATABASE_URL")
        .output()
        .expect("import");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let receipt: Value = serde_json::from_str(
        String::from_utf8(output.stdout)
            .expect("utf8")
            .lines()
            .last()
            .expect("receipt"),
    )
    .expect("json");
    let doc = &receipt["document"];
    let tokens = json!({"document":doc});
    let subject = json!({"document":doc,"page":"posters","layer_ids":["buy"]});
    let local = viewer.ok("get_tokens", tokens.clone());
    assert_eq!(local["library"]["sources"]["local"], "owner");
    assert_eq!(local["external_libraries"]["missing"]["name"], "Other");
    assert_eq!(
        viewer.ok("get_components", tokens.clone())["external_libraries"],
        local["external_libraries"]
    );
    assert_eq!(
        local["library"]["sources"]["providers"]["lib"]["name"],
        "Палитра"
    );
    let select = json!({"document":doc,"key":"provider","base":0,"label":"Palette","operations":[{"op":"set_token_source","source":"lib"}]});
    assert_eq!(viewer.call("apply_change", select.clone())["isError"], true);
    let ok = peer.ok("apply_change", select.clone());
    assert_eq!(peer.ok("apply_change", select), ok);
    assert_eq!(
        viewer.ok("get_context", subject.clone())["layers"][0]["fill"],
        "#FFB689"
    );
    let bad = json!({"document":doc,"key":"write","base":1,"label":"Replace","operations":[{"op":"set_tokens","library":local["library"]}]});
    assert_eq!(peer.call("apply_change", bad)["isError"], true);
    let next = viewer.ok("get_tokens", tokens.clone());
    assert_eq!(next["library"]["sources"]["external"]["id"], "lib");
    assert_eq!(next["revision"], 1);
    peer.ok(
        "undo_change",
        json!({"document":doc,"key":"return","base":1,"revision":1}),
    );
    assert_eq!(
        viewer.ok("get_context", subject)["layers"][0]["fill"],
        "#DEFA70"
    );
    assert_eq!(viewer.ok("get_tokens", tokens)["library"], local["library"]);
}

/// Общий набор активируется один раз. Порядок тем в запросе не меняет порядок применения.
#[test]
fn an_agent_selects_one_theme_per_group_in_an_atomic_reversible_request() {
    let dir = tempfile::tempdir().expect("profile");
    let mut peer = Peer::start(dir.path(), "agent");
    let mut viewer = Peer::start(dir.path(), "viewer");
    peer.initialize();
    viewer.initialize();
    let target = json!({"document":"studio"});
    let subject = json!({"document":"studio","page":"posters","layer_ids":["buy"]});
    let mut library = viewer.ok("get_tokens", target.clone())["library"].take();
    library["sets"].as_array_mut().expect("sets").push(json!({
        "name":"layout","tokens":{"gap":{"type":"number","value":12}}
    }));
    library["themes"]
        .as_array_mut()
        .expect("themes")
        .push(json!({
            "name":"Compact","group":"Size","sets":["layout","Коралл"]
        }));
    let select = json!({"document":"studio","key":"both","base":0,"label":"Groups","operations":[
        {"op":"set_tokens","library":library},
        {"op":"set_active_themes","themes":["Compact","Коралл"]}
    ]});
    assert_eq!(viewer.call("apply_change", select.clone())["isError"], true);
    let ok = peer.ok("apply_change", select.clone());
    assert_eq!(peer.ok("apply_change", select), ok);
    let combined = viewer.ok("get_tokens", target.clone());
    assert_eq!(combined["revision"], 1);
    assert_eq!(combined["active_themes"], json!(["Коралл", "Compact"]));
    assert_eq!(combined["active_sets"], json!(["Коралл", "layout"]));
    assert_eq!(combined["resolved"]["gap"]["value"], 12.0);
    assert_eq!(
        viewer.ok("get_context", subject.clone())["layers"][0]["fill"],
        "#FFB689"
    );
    for (i, names) in [
        json!(["Ультрафиолет", "Коралл"]),
        json!(["Compact", "Compact"]),
        json!(["Unknown"]),
    ]
    .into_iter()
    .enumerate()
    {
        let invalid = json!({"document":"studio","key":format!("conflict-{i}"),"base":1,"label":"Conflict","operations":[
            {"op":"set_theme","name":"Ультрафиолет"},{"op":"set_active_themes","themes":names}
        ]});
        assert_eq!(peer.call("apply_change", invalid)["isError"], true);
        assert_eq!(viewer.ok("get_tokens", target.clone()), combined);
    }
    peer.ok(
        "apply_change",
        json!({"document":"studio","key":"off","base":1,"label":"Off","operations":[
            {"op":"set_active_themes","themes":[]}
        ]}),
    );
    let disabled = viewer.ok("get_tokens", target.clone());
    assert_eq!(disabled["active_themes"], json!([]));
    assert_eq!(disabled["active_sets"], json!([]));
    assert_eq!(
        viewer.ok("get_context", subject)["layers"][0]["fill"],
        "#FFB689"
    );
    peer.ok(
        "undo_change",
        json!({"document":"studio","key":"undo","base":2,"revision":2}),
    );
    assert_eq!(
        viewer.ok("get_tokens", target)["library"],
        combined["library"]
    );
}

/// Выключение последнего набора не меняет видимый результат и не редактирует палитры.
#[test]
fn manual_token_set_selection_keeps_the_last_value_and_is_undoable() {
    let dir = tempfile::tempdir().expect("profile");
    let mut peer = Peer::start(dir.path(), "agent");
    let mut viewer = Peer::start(dir.path(), "viewer");
    peer.initialize();
    viewer.initialize();
    let subject = json!({"document":"studio","page":"posters","layer_ids":["buy"]});
    let tokens = json!({"document":"studio"});
    let initial = viewer.ok("get_tokens", tokens.clone());
    peer.ok(
        "apply_change",
        json!({"document":"studio","key":"night","base":0,"label":"Theme","operations":[
            {"op":"set_theme","name":"Коралл"}
        ]}),
    );
    let before = viewer.ok("get_context", subject.clone());
    assert_eq!(before["layers"][0]["fill"], "#FFB689");
    let disable = json!({"document":"studio","key":"disable","base":1,"label":"Disable","operations":[{"op":"set_active_sets","sets":[]}]});
    assert_eq!(
        viewer.call("apply_change", disable.clone())["isError"],
        true
    );
    let ok = peer.ok("apply_change", disable.clone());
    assert_eq!(peer.ok("apply_change", disable), ok);
    let inactive = viewer.ok("get_tokens", tokens.clone());
    assert_eq!(inactive["library"]["themes"], initial["library"]["themes"]);
    assert_eq!(inactive["library"]["active"], "");
    assert_eq!(inactive["library"]["manual"], json!([]));
    assert_eq!(inactive["resolved"], json!({}));
    assert_eq!(
        viewer.ok("get_context", subject.clone())["layers"],
        before["layers"]
    );
    for (i, selection) in [json!(["absent"]), json!(["Коралл", "Коралл"])]
        .into_iter()
        .enumerate()
    {
        let bad = json!({"document":"studio","key":format!("bad-{i}"),"base":2,"label":"Invalid sets","operations":[{"op":"set_active_sets","sets":selection}]});
        assert_eq!(peer.call("apply_change", bad)["isError"], true);
    }
    peer.ok(
        "apply_change",
        json!({"document":"studio","key":"order","base":2,"label":"Manual order","operations":[
            {"op":"set_active_sets","sets":["Коралл","Ультрафиолет"]}
        ]}),
    );
    assert_eq!(
        viewer.ok("get_context", subject.clone())["layers"][0]["fill"],
        "#FFB689"
    );
    assert_eq!(
        viewer.ok("get_tokens", tokens.clone())["library"]["manual"],
        json!(["Ультрафиолет", "Коралл"])
    );
    peer.ok(
        "undo_change",
        json!({"document":"studio","key":"undo","base":3,"revision":3}),
    );
    assert_eq!(
        viewer.ok("get_tokens", tokens.clone())["library"],
        inactive["library"]
    );
    assert_eq!(
        viewer.ok("get_context", subject.clone())["layers"],
        before["layers"]
    );
    peer.ok(
        "apply_change",
        json!({"document":"studio","key":"restore","base":4,"label":"Restore","operations":[
            {"op":"set_theme","name":"Ультрафиолет"}
        ]}),
    );
    assert_eq!(
        viewer.ok("get_tokens", tokens)["library"],
        initial["library"]
    );
    assert_eq!(
        viewer.ok("get_context", subject)["layers"][0]["fill"],
        "#DEFA70"
    );
}

/// Дубликат появляется у наблюдателя целиком и возвращается с теми же ID после повтора.
#[test]
fn duplicate_layers_preserves_links_and_replays_the_same_children_once() {
    let dir = tempfile::tempdir().expect("profile");
    let mut peer = Peer::start(dir.path(), "agent");
    let mut viewer = Peer::start(dir.path(), "viewer");
    peer.initialize();
    viewer.initialize();
    let scope = json!({"document":"studio","page":"posters"});
    let before = viewer.ok("get_context", scope.clone());
    let change = json!({"document":"studio","key":"duplicate","base":0,"label":"Duplicate both boards","operations":[
        {"op":"duplicate_layers","page":"posters","copies":{"listing":"tickets","event":"poster"},"dx":102,"dy":-8},
        {"op":"set","id":"tickets","fields":{"name":"Tickets"}}
    ]});
    assert_eq!(viewer.call("apply_change", change.clone())["isError"], true);
    let ok = peer.ok("apply_change", change.clone());
    assert_eq!(peer.ok("apply_change", change), ok);
    let after = viewer.ok("get_context", scope.clone());
    let rows = after["layers"].as_array().expect("layers");
    let boards: Vec<_> = rows
        .iter()
        .filter(|l| l["parent"] == "posters")
        .map(|l| l["id"].as_str().expect("ID"))
        .collect();
    assert_eq!(boards, ["listing", "tickets", "event", "poster"]);
    let tickets = rows.iter().find(|l| l["id"] == "tickets").expect("tickets");
    assert_eq!(tickets["name"], "Tickets");
    assert_eq!(
        tickets["bounds"]["x"],
        before["layers"][0]["bounds"]["x"].as_f64().expect("x") + 102.
    );
    assert_eq!(
        tickets["bounds"]["y"],
        before["layers"][0]["bounds"]["y"].as_f64().expect("y") - 8.
    );
    let cover = rows
        .iter()
        .find(|l| l["parent"] == "tickets" && l["click"]["target"] == "poster")
        .expect("internal link");
    assert_ne!(cover["id"], "cover");
    assert!(
        rows.iter()
            .any(|l| l["id"] == "cover" && l["click"]["target"] == "event")
    );
    assert_eq!(
        peer.call(
            "apply_change",
            json!({"document":"studio","key":"stale","base":0,"label":"Stale","operations":[
                {"op":"duplicate_layers","page":"posters","copies":{"event":"stale"}}
            ]})
        )["isError"],
        true
    );
    peer.ok(
        "undo_change",
        json!({"document":"studio","key":"undo-dup","base":1,"revision":1}),
    );
    assert_eq!(
        viewer.ok("get_context", scope.clone())["layers"],
        before["layers"]
    );
    peer.ok(
        "undo_change",
        json!({"document":"studio","key":"redo-dup","base":2,"revision":2}),
    );
    assert_eq!(viewer.ok("get_context", scope)["layers"], after["layers"]);
}

#[test]
fn page_copy_and_order_replay_once_with_stable_layer_ids_and_original_threads() {
    let dir = tempfile::tempdir().expect("profile");
    let mut peer = Peer::start(dir.path(), "agent");
    peer.initialize();
    let tools = peer.rpc("tools/list", json!({}));
    let edit = tools["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .find(|tool| tool["name"] == "apply_change")
        .expect("edit");
    let schema = edit["inputSchema"].to_string();
    for operation in ["duplicate_page", "reorder_page", "duplicate_layers"] {
        assert!(schema.contains(operation), "{operation}");
    }
    let original = json!({"document":"studio","page":"sample"});
    peer.ok("add_comment",json!({"document":"studio","key":"note","anchor":{"type":"layer","id":"a","dx":4,"dy":7},"text":"Проверь оригинал"}));
    let before = peer.ok("get_context", original.clone());
    let change = json!({"document":"studio","key":"copy","base":0,"label":"Copy and move","operations":[
        {"op":"duplicate_page","id":"sample","new_id":"proof","name":"Proof"},
        {"op":"reorder_page","id":"proof","index":0}
    ]});
    let ack = peer.ok("apply_change", change.clone());
    assert_eq!(peer.ok("apply_change", change), ack);
    let copy = json!({"document":"studio","page":"proof"});
    let after = peer.ok("get_context", copy.clone());
    assert_eq!(after["pages"][0], json!({"id":"proof","name":"Proof"}));
    assert_eq!(after["pages"].as_array().expect("pages").len(), 3);
    assert_ne!(after["layers"][0]["id"], "board");
    assert_eq!(after["layers"][1]["parent"], after["layers"][0]["id"]);
    assert_eq!(after["layers"][1]["bounds"], before["layers"][1]["bounds"]);
    let notes = peer.ok("get_comments", json!({"document":"studio"}));
    assert_eq!(notes["threads"].as_array().expect("threads").len(), 1);
    let thread = peer.ok("get_thread", json!({"link":notes["threads"][0]["link"]}));
    assert_eq!(thread["page"], "sample");
    assert_eq!(thread["layer"]["id"], "a");
    peer.ok(
        "undo_change",
        json!({"document":"studio","key":"undo","base":1,"revision":1}),
    );
    assert_eq!(peer.ok("get_context", original)["pages"], before["pages"]);
    peer.ok(
        "undo_change",
        json!({"document":"studio","key":"redo","base":2,"revision":2}),
    );
    assert_eq!(peer.ok("get_context", copy)["layers"], after["layers"]);
}

#[test]
fn a_crop_roundtrips_over_mcp_and_undo_restores_the_original_preview() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use resvg::tiny_skia::{Pixmap, PremultipliedColorU8};
    let dir = tempfile::tempdir().expect("profile");
    let mut agent = Peer::start(dir.path(), "agent");
    agent.initialize();
    let tools = agent.rpc("tools/list", json!({}));
    let edit = tools["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .find(|tool| tool["name"] == "apply_change")
        .expect("edit");
    assert!(edit["inputSchema"].to_string().contains("\"crop\""));

    let mut source = Pixmap::new(160, 80).expect("photo");
    for (i, pixel) in source.pixels_mut().iter_mut().enumerate() {
        let red = if i % 160 < 80 { 255 } else { 0 };
        *pixel = PremultipliedColorU8::from_rgba(red, 0, 255 - red, 255).expect("color");
    }
    let image = STANDARD.encode(source.encode_png().expect("sample"));
    let insert = json!({"document":"studio","key":"image","base":0,"label":"Image","operations":[
        {"op":"add_image","id":"original","image":image},
        {"op":"insert","parent":"board","layer":{"id":"photo","name":"Фото",
            "kind":{"type":"image","asset":"original","fit":"stretch"},
            "bounds":{"x":4,"y":4,"width":80,"height":80},"fill":"#FFFFFF"}}
    ]});
    agent.ok("apply_change", insert);
    let pixel = |peer: &mut Peer| {
        let result = peer.call(
            "get_image",
            json!({"document":"studio","page":"sample","layer":"photo"}),
        );
        let png = STANDARD
            .decode(result["content"][0]["data"].as_str().expect("output"))
            .expect("png");
        Pixmap::decode_png(&png)
            .expect("render")
            .pixel(12, 40)
            .expect("inside")
    };
    let before = pixel(&mut agent);
    assert_eq!(before.red(), 255);
    let change = |key, width| {
        json!({"document":"studio","key":key,"base":1,"label":"Crop","operations":[
            {"op":"set","id":"photo","fields":{"fit":{"crop":{"x":0.5,"y":0,"width":width,"height":1}}}}
        ]})
    };
    assert_eq!(
        agent.call("apply_change", change("outside", 0.6))["isError"],
        true
    );
    assert_eq!(
        agent.ok("apply_change", change("right", 0.5))["revision"],
        2
    );
    let target = json!({"document":"studio","layer_ids":["photo"]});
    let state = agent.ok("get_context", target);
    assert_eq!(state["layers"][0]["kind"]["fit"]["crop"]["x"], 0.5);
    assert_eq!(pixel(&mut agent).blue(), 255);
    let fill =
        json!({"document":"studio","page":"sample","layer":"photo","mode":"fill","revision":2});
    let raw = agent.call("get_image", fill.clone());
    assert_eq!(raw["content"][0]["mimeType"], "image/png");
    assert_eq!(raw["content"][0]["data"], image);
    for (field, invalid) in [
        ("scale", json!(2)),
        ("format", json!("svg")),
        ("page", json!("missing")),
        ("layer", json!("board")),
        ("revision", json!(1)),
    ] {
        let mut args = fill.clone();
        args[field] = invalid;
        assert_eq!(agent.call("get_image", args)["isError"], true, "{field}");
    }
    agent.ok(
        "undo_change",
        json!({"document":"studio","key":"reset","base":2,"revision":2}),
    );
    assert_eq!(pixel(&mut agent), before);
}

/// У готовой карточки есть вложенная кнопка, а у её подписи два уровня ссылок.
fn card_document(agent: &mut Peer) {
    agent.ok("apply_change",json!({"document":"studio","key":"cards","base":0,"label":"Cards","operations":[
        {"op":"insert","parent":"posters","layer":{"id":"primary","name":"Кнопка","kind":{"type":"board","children":[
            {"id":"caption","name":"Подпись","kind":{"type":"text","text":"Старый","size":14},"fill":"#F9FAFB","bounds":{"x":12,"y":8,"width":72,"height":24}}
        ]},"component":{"type":"main","id":"button"},"bounds":{"x":100,"y":420,"width":96,"height":40},"fill":"#111122"}},
        {"op":"insert","parent":"sample","layer":{"id":"shell","name":"Карточка","kind":{"type":"board","children":[]},
            "component":{"type":"main","id":"card"},"bounds":{"x":200,"y":300,"width":240,"height":90},"fill":"#FEFEFE"}},
        {"op":"insert","parent":"sample","layer":{"id":"empty","name":"Пустой","kind":{"type":"board","children":[]},
            "component":{"type":"main","id":"other"},"bounds":{"x":220,"y":420,"width":36,"height":36},"fill":"#FEFEFE"}},
        {"op":"instantiate","component":"button","id":"slot","parent":"shell","x":10,"y":12},
        {"op":"instantiate","component":"card","id":"instance","parent":"posters","x":24,"y":32},
        {"op":"set","id":"caption","fields":{"text":"Обновлено"}},
        {"op":"set","id":"primary","fields":{"name":"Продолжить"}}
    ]}));
}

/// Нет необходимости строить геометрию каждой страницы при поиске названия или унаследованного текста.
#[test]
fn finding_layers_across_pages_uses_inherited_values_and_guards_paging() {
    let dir = tempfile::tempdir().expect("profile");
    let mut agent = Peer::start(dir.path(), "agent");
    agent.initialize();
    card_document(&mut agent);
    let mut args = json!({"document":"studio","query":"обновЛЕНо","kind":"text","limit":1});
    let head = agent.ok("find_layers", args.clone());
    assert_eq!(head["total"], 3);
    assert_eq!(head["revision"], 1);
    assert_eq!(head["next_offset"], 1);
    assert_eq!(head["layers"][0]["id"], "caption");
    assert_eq!(head["layers"][0]["page"], "posters");
    args["revision"] = head["revision"].clone();
    args["offset"] = head["next_offset"].clone();
    args["limit"] = json!(2);
    let tail = agent.ok("find_layers", args.clone());
    assert_eq!(tail["layers"][1]["parent"], "slot");
    assert_eq!(tail["layers"][1]["page"], "sample");
    assert!(tail["next_offset"].is_null());
    let buttons = agent.ok(
        "find_layers",
        json!({"document":"studio","component":"button","query":"продолж"}),
    );
    assert_eq!(buttons["total"], 3);
    assert_eq!(buttons["layers"][1]["parent"], "instance");
    assert_eq!(buttons["layers"][1]["name"], "Продолжить");
    assert_eq!(buttons["layers"][1]["component_id"], "button");
    let list = json!({"document":"studio","revision":1});
    let catalog = agent.ok("get_components", list.clone());
    assert_eq!(catalog["components"][0]["page"], "posters");
    assert_eq!(catalog["components"][1]["page"], "sample");
    let id = tail["layers"][0]["id"].clone();
    agent.ok(
        "apply_change",
        json!({"document":"studio","key":"local","base":1,"label":"Local","operations":[
            {"op":"set","id":id,"fields":{"text":"Местная правка"}}
        ]}),
    );
    assert_eq!(agent.call("find_layers", args)["isError"], true);
    assert_eq!(agent.call("get_components", list)["isError"], true);
    assert_eq!(
        agent.ok(
            "find_layers",
            json!({"document":"studio","query":"обновлено"})
        )["total"],
        2
    );
    assert_eq!(
        agent.ok(
            "find_layers",
            json!({"document":"studio","query":"местная"})
        )["layers"][0]["id"],
        id
    );
    assert_eq!(
        agent.call("find_layers", json!({"document":"studio","query":" "}))["isError"],
        true
    );
    assert_eq!(
        agent.call("find_layers", json!({"document":"studio","limit":0}))["isError"],
        true
    );
}

/// Проверяем цепочку, переход к исходнику и локальную правку подписи.
#[test]
fn inspecting_a_nested_component_shows_its_text_owner_before_and_after_a_local_edit() {
    let dir = tempfile::tempdir().expect("profile");
    let mut agent = Peer::start(dir.path(), "agent");
    let mut viewer = Peer::start(dir.path(), "viewer");
    agent.initialize();
    viewer.initialize();
    card_document(&mut agent);
    let member = viewer.ok(
        "get_context",
        json!({"document":"studio","within":"instance","kind":"text"}),
    );
    let label = &member["layers"][0]["id"];
    let button = &member["layers"][0]["parent"];
    let inspect = json!({"document":"studio","layer":label});
    let original = viewer.ok("get_component", inspect.clone());
    assert_eq!(original["sources"].as_array().expect("sources").len(), 2);
    assert_eq!(original["sources"][0]["page"], "sample");
    assert_eq!(original["sources"][1]["id"], "caption");
    assert_eq!(original["origins"]["text"], "caption");
    assert_eq!(original["instances"][0]["id"], button.clone());
    assert_eq!(original["instances"][0]["component_id"], "button");
    assert_eq!(original["instances"][1]["id"], "instance");
    let stale = json!({"document":"studio","layer":button,"revision":1});
    assert_eq!(
        viewer.ok("get_component", stale.clone())["component_id"],
        "button"
    );
    agent.ok(
        "apply_change",
        json!({"document":"studio","key":"local","base":1,"label":"Local","operations":[
            {"op":"set","id":label,"fields":{"text":"Купить"}}
        ]}),
    );
    assert_eq!(viewer.call("get_component", stale)["isError"], true);
    let current = viewer.ok("get_component", inspect);
    assert_eq!(&current["origins"]["text"], label);
    assert_eq!(current["origins"]["typography"], "caption");
    assert_eq!(current["revision"], 2);
}

/// У верхнего отступа и промежутка в панели разные владельцы до передачи в оригинал.
#[test]
fn inspecting_a_nested_wrapper_shows_independent_gap_padding_and_direction_owners() {
    let dir = tempfile::tempdir().expect("profile");
    let mut agent = Peer::start(dir.path(), "agent");
    let mut designer = Peer::start(dir.path(), "designer");
    agent.initialize();
    designer.initialize();
    card_document(&mut agent);
    let inspect = json!({"document":"studio","layer":"instance"});
    designer.ok("apply_change",json!({"document":"studio","key":"padding","base":1,"label":"Padding","operations":[
        {"op":"set","id":"shell","fields":{"layout":{"type":"flex","direction":"column","settings":{"gap":{"row":12}}}}},
        {"op":"set","id":"instance","fields":{"layout":{"type":"flex","direction":"column","settings":{"gap":{"row":12},"padding":{"top":8}}}}},
        {"op":"set","id":"shell","fields":{"layout":{"type":"flex","direction":"column_reverse","wrap":true,"settings":{"gap":{"row":24}}}}}
    ]}));
    let before = agent.ok("get_component", inspect.clone());
    let origins = &before["origins"];
    assert_eq!(origins["layout"], "instance");
    assert_eq!(origins["layout_padding"], "instance");
    assert_eq!(origins["layout_gap"], "shell");
    assert_eq!(origins["layout_flex_direction"], "shell");
    assert_eq!(origins["layout_wrap"], "shell");
    assert!(origins.get("layout_grid_columns").is_none());
    assert!(origins.get("layout_justify_items").is_none());
    agent.ok(
        "apply_change",
        json!({"document":"studio","key":"promote","base":2,"label":"Update","operations":[
            {"op":"update_component","id":"instance"}
        ]}),
    );
    let promoted = designer.ok("get_component", inspect.clone());
    for property in [
        "layout",
        "layout_padding",
        "layout_gap",
        "layout_flex_direction",
        "layout_wrap",
    ] {
        assert_eq!(promoted["origins"][property], "shell");
    }
    agent.ok(
        "undo_change",
        json!({"document":"studio","key":"revert","base":3,"revision":3}),
    );
    assert_eq!(
        designer.ok("get_component", inspect)["origins"],
        before["origins"]
    );
}

/// Проверяем владельцев ширины и локального отступа до передачи правки в карточку и после отмены.
#[test]
fn inspecting_a_nested_item_keeps_the_margin_and_max_width_owners_separate_when_published() {
    let dir = tempfile::tempdir().expect("profile");
    let mut agent = Peer::start(dir.path(), "agent");
    let mut designer = Peer::start(dir.path(), "designer");
    agent.initialize();
    designer.initialize();
    card_document(&mut agent);
    let response = designer.ok(
        "get_context",
        json!({"document":"studio","within":"instance","kind":"text"}),
    );
    let button = response["layers"][0]["parent"].as_str().expect("button");
    let inspect = json!({"document":"studio","layer":button});
    designer.ok("apply_change",json!({"document":"studio","key":"local","base":1,"label":"Margin","operations":[
        {"op":"set","id":"slot","fields":{"item":{"width":"fill","max_width":148,"margin":{"left":4}}}},
        {"op":"set","id":button,"fields":{"item":{"width":"fill","max_width":148,"margin":{"left":8}}}},
        {"op":"set","id":"slot","fields":{"item":{"width":"fill","max_width":96,"margin":{"left":12},"z_index":7}}}
    ]}));
    let before = agent.ok("get_component", inspect.clone());
    let origins = &before["origins"];
    assert_eq!(origins["item"], button);
    assert_eq!(origins["item_margin"], button);
    assert_eq!(origins["item_width"], "slot");
    assert_eq!(origins["item_max_width"], "slot");
    assert_eq!(origins["item_z_index"], "slot");
    assert_eq!(origins["item_height"], "primary");
    agent.ok(
        "apply_change",
        json!({"document":"studio","key":"promote","base":2,"label":"Update","operations":[
            {"op":"update_component","id":"instance"}
        ]}),
    );
    let promoted = designer.ok("get_component", inspect.clone());
    for property in [
        "item",
        "item_margin",
        "item_width",
        "item_max_width",
        "item_z_index",
    ] {
        assert_eq!(promoted["origins"][property], "slot");
    }
    assert_eq!(promoted["origins"]["item_height"], "primary");
    agent.ok(
        "undo_change",
        json!({"document":"studio","key":"revert","base":3,"revision":3}),
    );
    assert_eq!(
        designer.ok("get_component", inspect)["origins"],
        before["origins"]
    );
}

/// При изменении основного компонента локальные свойства переходят к его вложенному слою.
#[test]
fn the_agent_can_update_the_main_component_from_a_copy_and_undo_the_update() {
    let dir = tempfile::tempdir().expect("profile");
    let mut agent = Peer::start(dir.path(), "agent");
    let mut designer = Peer::start(dir.path(), "designer");
    agent.initialize();
    designer.initialize();
    card_document(&mut agent);
    let response = designer.ok(
        "get_context",
        json!({"document":"studio","within":"instance","kind":"text"}),
    );
    let label = response["layers"][0]["id"].as_str().expect("label");
    designer.ok(
        "apply_change",
        json!({"document":"studio","key":"local","base":1,"label":"Caption","operations":[
            {"op":"set","id":label,"fields":{"text":"Купить","size":23}}
        ]}),
    );
    let inspect = json!({"document":"studio","layer":label});
    let before = agent.ok("get_component", inspect.clone());
    let target = &before["sources"][0]["id"];
    assert_eq!(before["origins"]["text"], label);
    agent.ok(
        "apply_change",
        json!({"document":"studio","key":"promote","base":2,"label":"Update","operations":[
            {"op":"update_component","id":"instance"}
        ]}),
    );
    let after = designer.ok("get_component", inspect.clone());
    assert_eq!(&after["origins"]["text"], target);
    assert_eq!(&after["origins"]["typography"], target);
    agent.ok(
        "undo_change",
        json!({"document":"studio","key":"revert","base":3,"revision":3}),
    );
    assert_eq!(
        designer.ok("get_component", inspect)["origins"],
        before["origins"]
    );
}

/// Создаёт два ресурса разной ширины для проверки адресации по ID.
fn photo(width: u32) -> String {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use resvg::tiny_skia::Pixmap;
    STANDARD.encode(
        Pixmap::new(width, 10)
            .expect("photo")
            .encode_png()
            .expect("png"),
    )
}

/// Те же четыре пары размеров, что принимает importImage в Penpot.
#[test]
fn importing_a_photo_uses_original_dimensions_or_the_requested_side_and_undoes_in_one_step() {
    let dir = tempfile::tempdir().expect("profile");
    let mut agent = Peer::start(dir.path(), "agent");
    let mut reader = Peer::start(dir.path(), "viewer");
    agent.initialize();
    reader.initialize();
    let specs = [
        ("original", json!({}), 20., 10.),
        ("wide", json!({"width":85}), 85., 42.5),
        ("tall", json!({"height":35}), 70., 35.),
        ("exact", json!({"width":130,"height":108}), 130., 108.),
    ];
    let image = photo(20);
    let mut ops = Vec::new();
    for (id, size, _, _) in &specs {
        let mut op = json!({"op":"import_image","name":"Photo","id":id,"parent":"board","image":image,"x":12,"y":26});
        for (k, v) in size.as_object().expect("dimensions") {
            op[k] = v.clone();
        }
        ops.push(op);
    }
    let input =
        json!({"document":"studio","base":0,"key":"sizes","label":"Pictures","operations":ops});
    assert_eq!(reader.call("apply_change", input.clone())["isError"], true);
    let receipt = agent.ok("apply_change", input.clone());
    assert_eq!(agent.ok("apply_change", input), receipt);
    assert_eq!(receipt["revision"], 1);
    for (id, _, width, height) in specs {
        let layer = reader.ok("get_context", json!({"document":"studio","layer_ids":[id]}));
        assert_eq!(
            layer["layers"][0]["bounds"],
            json!({"x":12.,"y":26.,"width":width,"height":height})
        );
        assert_eq!(layer["layers"][0]["kind"]["fit"], "stretch");
        assert_eq!(
            reader.call(
                "get_image",
                json!({"document":"studio","mode":"fill","page":"sample","layer":id})
            )["content"][0]["data"],
            image
        );
    }
    agent.ok(
        "undo_change",
        json!({"document":"studio","base":1,"key":"undo-images","revision":1}),
    );
    assert_eq!(
        reader.ok("find_layers", json!({"document":"studio","kind":"image"}))["total"],
        0
    );
}

/// Сверено с createShapeFromSvg в Penpot 2.19.6 без последующего изменения координат.
#[test]
fn importing_svg_keeps_the_center_at_the_parent_origin_until_the_designer_moves_it() {
    let dir = tempfile::tempdir().expect("profile");
    let mut agent = Peer::start(dir.path(), "agent");
    agent.initialize();
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="48" height="32"><path d="M4 16L18 26L44 4" stroke="#146aef" stroke-width="4" fill="none"/></svg>"##;
    agent.ok(
        "apply_change",
        json!({"document":"studio","key":"import","base":0,"label":"Add icon","operations":[
            {"op":"create_shape_from_svg","parent":"sample","id":"tick","name":"Done","svg":svg}
        ]}),
    );
    let state = agent.ok(
        "get_context",
        json!({"document":"studio","layer_ids":["tick"]}),
    );
    assert_eq!(
        state["layers"][0]["bounds"],
        json!({"x":-24.,"y":-16.,"width":48.,"height":32.})
    );
}

/// Вставленный SVG остаётся редактируемым после перезапуска, в том числе при повторе запроса.
#[test]
fn importing_svg_from_a_message_preserves_the_path_and_the_embedded_image_across_a_retry() {
    let dir = tempfile::tempdir().expect("profile");
    let image = photo(20);
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="48" height="32"><g><path d="M4 16L18 26L44 4" stroke="#146aef" stroke-width="4" fill="none"/><image href="data:image/png;base64,{image}" width="20" height="10"/></g></svg>"##
    );
    let change = json!({"document":"studio","key":"vector","base":0,"label":"Add icon","operations":[
        {"op":"create_shape_from_svg","parent":"board","id":"tick","name":"Done","svg":svg},
        {"op":"set","id":"tick","fields":{"x":14,"y":23}}
    ]});
    let receipt = {
        let mut agent = Peer::start(dir.path(), "agent");
        agent.initialize();
        agent.ok("apply_change", change.clone())
    };
    let mut agent = Peer::start(dir.path(), "agent");
    agent.initialize();
    assert_eq!(agent.ok("apply_change", change), receipt);
    let state = agent.ok(
        "get_context",
        json!({"document":"studio","layer_ids":["tick"]}),
    );
    assert_eq!(
        state["layers"][0]["bounds"],
        json!({"x":14.,"y":23.,"width":48.,"height":32.})
    );
    let child = |agent: &mut Peer, kind: &str| {
        let page = agent.ok(
            "get_context",
            json!({"document":"studio","within":"tick","kind":kind}),
        );
        page["layers"][0]["id"].clone()
    };
    let picture = child(&mut agent, "image");
    let source = json!({"document":"studio","page":"sample","layer":picture,"mode":"fill"});
    assert_eq!(
        agent.call("get_image", source.clone())["content"][0]["data"],
        image
    );
    let path = child(&mut agent, "path");
    let read = json!({"document":"studio","layer":path});
    let nodes = agent.ok("get_path", read.clone());
    assert_eq!(nodes["contours"][0]["nodes"][1]["point"], json!([14., 22.]));
    agent.ok(
        "apply_change",
        json!({"document":"studio","key":"point","base":1,"label":"Adjust icon","operations":[
            {"op":"edit_path","id":path,"action":{"type":"move","nodes":[[0,1]],"delta":[2,-3]}}
        ]}),
    );
    assert_eq!(
        agent.ok("get_path", read.clone())["contours"][0]["nodes"][1]["point"],
        json!([16., 19.])
    );
    agent.ok(
        "undo_change",
        json!({"document":"studio","base":2,"revision":2,"key":"undo-point"}),
    );
    assert_eq!(agent.ok("get_path", read)["contours"], nodes["contours"]);
    agent.ok(
        "undo_change",
        json!({"document":"studio","base":3,"revision":1,"key":"undo-svg"}),
    );
    assert_eq!(agent.call("get_image", source.clone())["isError"], true);
    agent.ok(
        "undo_change",
        json!({"document":"studio","base":4,"revision":4,"key":"redo-svg"}),
    );
    assert_eq!(child(&mut agent, "path"), path);
    assert_eq!(agent.call("get_image", source)["content"][0]["data"], image);
}

/// Нельзя потерять часть значка или перезаписать слой при ошибке импорта.
#[test]
fn malformed_or_lossy_imports_reject_the_whole_change() {
    let dir = tempfile::tempdir().expect("profile");
    let mut agent = Peer::start(dir.path(), "agent");
    agent.initialize();
    let before = agent.ok(
        "get_context",
        json!({"document":"studio","layer_ids":["a"]}),
    );
    for source in [
        json!({"op":"import_image","parent":"board","name":"Logo","id":"bad","image":photo(18),"width":0}),
        json!({"op":"import_image","parent":"board","name":"Logo","id":"bad","image":photo(18),"height":-1}),
        json!({"op":"import_image","parent":"board","name":"Logo","id":"bad","image":"broken"}),
        json!({"op":"create_shape_from_svg","parent":"board","id":"bad","name":"Icon","svg":"<svg>"}),
        json!({"op":"create_shape_from_svg","parent":"board","id":"bad","name":"Icon","svg":r#"<svg width="48" height="32"><rect width="8" height="8"/><image href="file:///not-an-image" width="20" height="10"/></svg>"#}),
    ] {
        let rejected = agent.call(
            "apply_change",
            json!({"document":"studio","key":"denied","base":0,"label":"Try","operations":[
                {"op":"set","id":"a","fields":{"name":"Changed"}},source
            ]}),
        );
        assert_eq!(rejected["isError"], true);
        assert_eq!(
            agent.ok(
                "get_context",
                json!({"document":"studio","layer_ids":["a"]})
            ),
            before
        );
    }
}

/// Унаследованная верхняя фотография доступна в режиме fill. Обе находятся по источнику.
#[test]
fn the_agent_finds_both_photos_and_can_remove_only_the_top_one_in_a_copy() {
    let dir = tempfile::tempdir().expect("profile");
    let mut agent = Peer::start(dir.path(), "agent");
    agent.initialize();
    agent.ok("apply_change",json!({"document":"studio","key":"photos","base":0,"label":"Pictures","operations":[
        {"op":"add_image","id":"photo-front","image":photo(12)},
        {"op":"add_image","id":"photo-back","image":photo(18)},
        {"op":"insert","parent":"posters","layer":{"id":"photos","name":"Card","kind":{"type":"board","children":[
            {"id":"pane","name":"Pane","kind":{"type":"rectangle"},"bounds":{"x":2,"y":2,"width":72,"height":96},"fill":"#FFFFFF"}
        ]},"component":{"type":"main","id":"card-photos"},"bounds":{"x":16,"y":30,"width":76,"height":100},"fill":"#ECECEC"}},
        {"op":"instantiate","component":"card-photos","id":"photo-copy","parent":"sample","x":10,"y":12},
        {"op":"set","id":"pane","fields":{"fill_image":{"asset":"photo-front","fit":"cover"},"fill_opacity":0.35,
            "additional_fills":[{"color":"#000000","image":{"asset":"photo-back","fit":"stretch"}}]}}
    ]}));
    let second = json!({"document":"studio","asset":"photo-back"});
    let links = agent.ok("find_layers", second.clone());
    assert_eq!(links["total"], 2);
    let id = &links["layers"][1]["id"];
    assert_eq!(links["layers"][1]["kind"]["type"], "image");
    assert_eq!(links["layers"][1]["asset"], "photo-back");
    let first = json!({"document":"studio","kind":"image","asset":"photo-front"});
    assert_eq!(agent.ok("find_layers", first.clone())["total"], 2);
    let fill = json!({"document":"studio","page":"sample","layer":id,"mode":"fill"});
    assert_eq!(
        agent.call("get_image", fill.clone())["content"][0]["data"],
        photo(12)
    );
    let local = json!({"document":"studio","key":"local","base":1,"label":"Tint","operations":[
        {"op":"set","id":id,"fields":{"fill_image":null,"fill":"#146AEF"}}
    ]});
    agent.ok("apply_change", local.clone());
    drop(agent);
    let mut agent = Peer::start(dir.path(), "agent");
    agent.initialize();
    assert_eq!(agent.ok("apply_change", local)["revision"], 2);
    assert_eq!(agent.ok("find_layers", first.clone())["total"], 1);
    let links = agent.ok("find_layers", second);
    assert_eq!(links["total"], 2);
    assert_eq!(links["layers"][1]["kind"]["type"], "rectangle");
    let target = json!({"document":"studio","layer_ids":[id]});
    let state = agent.ok("get_context", target);
    let pane = &state["layers"][0];
    assert_eq!(pane["fill"], "#146AEF");
    assert_eq!(pane["additional_fills"][0]["image"]["asset"], "photo-back");
    assert_eq!(
        agent.call("get_image", fill.clone())["content"][0]["data"],
        photo(18)
    );
    assert_eq!(
        &agent.ok("get_component", json!({"document":"studio","layer":id}))["origins"]["image"],
        id
    );
    agent.ok(
        "undo_change",
        json!({"document":"studio","key":"undo","base":2,"revision":2}),
    );
    assert_eq!(agent.ok("find_layers", first)["total"], 2);
    assert_eq!(
        agent.call("get_image", fill)["content"][0]["data"],
        photo(12)
    );
}

/// После смены ресурса в оригинале поиск находит новый файл и на страницах экземпляров.
#[test]
fn finding_image_uses_respects_inherited_and_local_replacements() {
    let dir = tempfile::tempdir().expect("profile");
    let mut viewer = Peer::start(dir.path(), "agent");
    viewer.initialize();
    viewer.ok("apply_change",json!({"document":"studio","key":"photos","base":0,"label":"Symbols","operations":[
        {"op":"add_image","id":"a1","image":photo(12)},
        {"op":"add_image","id":"a2","image":photo(18)},
        {"op":"insert","parent":"posters","layer":{"id":"logo-master","name":"Logo","kind":{"type":"board","children":[
            {"id":"photo","name":"Photo","kind":{"type":"image","asset":"a1"},"bounds":{"x":2,"y":2,"width":28,"height":28},"fill":"#FFFFFF"}
        ]},"component":{"type":"main","id":"symbol"},"bounds":{"x":16,"y":30,"width":32,"height":32},"fill":"#111122"}},
        {"op":"instantiate","component":"symbol","id":"slot","parent":"sample","x":10,"y":12},
        {"op":"set","id":"photo","fields":{"asset":"a2"}}
    ]}));
    let used = json!({"document":"studio","asset":"a2"});
    let links = viewer.ok("find_layers", used.clone());
    assert_eq!(links["total"], 2);
    assert_eq!(links["layers"][0]["id"], "photo");
    assert_eq!(links["layers"][0]["asset"], "a2");
    assert_eq!(links["layers"][0]["kind"]["type"], "image");
    assert_eq!(
        viewer.ok(
            "get_component",
            json!({"document":"studio","layer":links["layers"][1]["id"]})
        )["origins"]["image"],
        "photo"
    );

    let instance = &links["layers"][1]["id"];
    assert_eq!(links["layers"][1]["page"], "sample");
    viewer.ok(
        "apply_change",
        json!({"document":"studio","key":"local","base":1,"label":"Local","operations":[
            {"op":"set","id":instance,"fields":{"asset":"a1"}}
        ]}),
    );
    assert_eq!(viewer.ok("find_layers", used)["total"], 1);
    let local = viewer.ok("find_layers", json!({"document":"studio","asset":"a1"}));
    assert_eq!(&local["layers"][0]["id"], instance);
    assert_eq!(local["layers"][0]["parent"], "slot");
}

/// Источник заливки другого слоя можно проверить до замены, а затем вернуть прежний снимок.
#[test]
fn the_agent_can_preview_another_layers_image_and_replace_a_single_cropped_layer() {
    let dir = tempfile::tempdir().expect("profile");
    let mut agent = Peer::start(dir.path(), "agent");
    let mut viewer = Peer::start(dir.path(), "viewer");
    agent.initialize();
    viewer.initialize();
    let first = photo(12);
    let second = photo(18);
    let fit = json!({"crop":{"x":0.25,"y":0.125,"width":0.625,"height":0.5}});
    agent.ok("apply_change", json!({"document":"studio","key":"photos","base":0,"label":"Photos","operations":[
        {"op":"add_image","id":"a1","image":first},
        {"op":"add_image","id":"a2","image":second},
        {"op":"insert","parent":"board","layer":{"id":"photo","name":"Photo","kind":{"type":"image","asset":"a1","fit":fit},
        "bounds":{"x":10,"y":20,"width":80,"height":40},"fill":"#FFFFFF"}},
        {"op":"insert","parent":"board","layer":{"id":"reference","name":"Reference","kind":{"type":"image","asset":"a2"},
        "bounds":{"x":100,"y":20,"width":18,"height":10},"fill":"#FFFFFF"}}
    ]}));
    let matches = viewer.ok(
        "find_layers",
        json!({"document":"studio","kind":"image","query":"Reference","revision":1}),
    );
    let other = &matches["layers"][0];
    assert_eq!(other["asset"], "a2");
    let preview =
        json!({"document":"studio","mode":"fill","page":"sample","layer":other["id"],"revision":1});
    assert_eq!(
        viewer.call("get_image", preview.clone())["content"][0]["data"],
        second
    );
    for (field, invalid) in [
        ("page", json!("missing")),
        ("layer", json!("board")),
        ("bounds", json!({"x":0,"y":0,"width":1,"height":1})),
        ("scale", json!(2)),
        ("format", json!("svg")),
    ] {
        let mut args = preview.clone();
        args[field] = invalid;
        assert_eq!(viewer.call("get_image", args)["isError"], true, "{field}");
    }
    let replace = json!({"document":"studio","key":"replace","base":1,"label":"Replace photo","operations":[
        {"op":"set","id":"photo","fields":{"asset":other["asset"]}}
    ]});
    assert_eq!(agent.ok("apply_change", replace)["revision"], 2);
    assert_eq!(viewer.call("get_image", preview)["isError"], true);
    let target = json!({"document":"studio","layer_ids":["photo"]});
    let state = viewer.ok("get_context", target.clone());
    assert_eq!(
        state["layers"][0]["kind"],
        json!({"type":"image","asset":"a2","fit":fit})
    );
    let source = json!({"document":"studio","page":"sample","mode":"fill","layer":"photo"});
    assert_eq!(
        viewer.call("get_image", source.clone())["content"][0]["data"],
        second
    );
    agent.ok(
        "undo_change",
        json!({"document":"studio","key":"undo-photo","base":2,"revision":2}),
    );
    assert_eq!(
        viewer.call("get_image", source)["content"][0]["data"],
        first
    );
    assert_eq!(
        viewer.ok("get_context", target)["layers"][0]["kind"]["fit"],
        fit
    );
    let reference = json!({"document":"studio","page":"sample","mode":"fill","layer":"reference"});
    assert_eq!(
        viewer.call("get_image", reference)["content"][0]["data"],
        second
    );
}

#[test]
fn independent_corner_radii_remain_visible_to_mcp_across_scalar_edits_and_replay() {
    let dir = tempfile::tempdir().expect("profile");
    let mut peer = Peer::start(dir.path(), "agent");
    peer.initialize();
    let subject = json!({"document":"studio","page":"sample","layer_ids":["a"]});
    let before = peer.ok("get_context", subject.clone());
    assert!(before["layers"][0].get("radii").is_none());
    let split = json!({"document":"studio","key":"corners","base":0,"label":"Split corners",
        "operations":[{"op":"set","id":"a","fields":{"radii":[4,8.5,12,16]}}]});
    let receipt = peer.ok("apply_change", split.clone());
    assert_eq!(peer.ok("apply_change", split), receipt);
    let after = peer.ok("get_context", subject.clone());
    assert_eq!(after["layers"][0]["radii"], json!([4.0, 8.5, 12.0, 16.0]));
    peer.ok(
        "apply_change",
        json!({"document":"studio","key":"uniform","base":1,"label":"Merge corners",
        "operations":[{"op":"set","id":"a","fields":{"radius":4}}]}),
    );
    let uniform = peer.ok("get_context", subject.clone());
    assert_eq!(uniform["layers"][0]["radius"], 4.);
    assert!(uniform["layers"][0].get("radii").is_none());
    peer.ok(
        "undo_change",
        json!({"document":"studio","key":"undo","base":2,"revision":2}),
    );
    assert_eq!(
        peer.ok("get_context", subject.clone())["layers"],
        after["layers"]
    );
    peer.ok(
        "undo_change",
        json!({"document":"studio","key":"redo","base":3,"revision":3}),
    );
    assert_eq!(peer.ok("get_context", subject)["layers"], uniform["layers"]);
}

#[test]
fn simultaneous_clients_share_edits_and_a_viewer_cannot_mutate() {
    let dir = tempfile::tempdir().expect("profile");
    let mut agent = Peer::start(dir.path(), "agent");
    let mut viewer = Peer::start(dir.path(), "viewer");
    agent.initialize();
    viewer.initialize();
    let catalog = agent.ok("list_documents", json!({}));
    let id = catalog["documents"][0]["id"].as_str().expect("starter");
    let change = json!({"document":id,"key":"move-24","base":0,"label":"Move 24","operations":[{"op":"move","id":"cover","dx":24,"dy":0}]});
    let target = json!({"document":id,"layer_ids":["cover"]});
    let before = viewer.ok("get_context", target.clone());
    let x = before["layers"][0]["bounds"]["x"].as_f64().expect("x");
    assert_eq!(viewer.call("apply_change", change.clone())["isError"], true);
    let ok = agent.ok("apply_change", change.clone());
    assert_eq!(ok["revision"], 1);
    assert_eq!(agent.ok("apply_change", change), ok);
    drop(agent);
    let after = viewer.ok("get_context", target);
    assert_eq!(after["revision"], 1);
    assert_eq!(after["layers"][0]["bounds"]["x"], x + 24.0);
    assert_eq!(
        viewer.ok("get_history", json!({"document":id}))["history"]
            .as_array()
            .expect("history")
            .len(),
        1
    );
}

#[test]
fn editing_without_a_window_changes_rendered_pixels_comments_and_history_independently() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let dir = tempfile::tempdir().expect("profile");
    let mut agent = Peer::start(dir.path(), "agent");
    agent.initialize();
    let tools = agent.rpc("tools/list", json!({}));
    assert!(
        tools["tools"]
            .as_array()
            .expect("tools")
            .iter()
            .any(|t| t["name"] == "get_image")
    );
    let image_args = json!({"document":"studio","page":"sample","bounds":{"x":80,"y":90,"width":200,"height":180},"scale":0.5});
    let pixel = |agent: &mut Peer| {
        let result = agent.call("get_image", image_args.clone());
        let item = &result["content"][0];
        assert_eq!(item["mimeType"], "image/png", "{result}");
        let bytes = STANDARD
            .decode(item["data"].as_str().expect("base64"))
            .expect("image");
        let pixmap = resvg::tiny_skia::Pixmap::decode_png(&bytes).expect("PNG");
        assert_eq!((pixmap.width(), pixmap.height()), (100, 90));
        pixmap.pixel(8, 40).expect("pixel")
    };
    let before = pixel(&mut agent);
    let note=agent.ok("add_comment",json!({"document":"studio","anchor":{"type":"layer","id":"a","dx":4,"dy":6},"text":"Подвинь вправо","key":"note"}));
    assert_eq!(note["revision"], 0);
    agent.ok("apply_change",json!({"document":"studio","key":"move24","base":0,"label":"Перемещение","operations":[{"op":"move","id":"a","dx":24,"dy":0}]}));
    assert_ne!(before, pixel(&mut agent));
    let thread = &note["thread"];
    agent.ok(
        "reply_to_thread",
        json!({"document":"studio","key":"reply","thread":thread,"text":"Готово"}),
    );
    let read = agent.ok("get_comments", json!({"document":"studio"}));
    assert_eq!(read["threads"][0]["position"], json!([108.0, 96.0]));
    assert_eq!(read["threads"][0]["messages"][1]["text"], "Готово");
    agent.ok(
        "undo_change",
        json!({"document":"studio","key":"undo","base":1,"revision":1}),
    );
    assert_eq!(before, pixel(&mut agent));
}

#[test]
fn desktop_observer_notices_an_agent_commit_and_a_duplicate_does_not_advance_the_cursor() {
    use etch_core::protocol::{Actor, Reply, Request};
    let dir = tempfile::tempdir().expect("profile");
    let mut agent = Peer::start(dir.path(), "agent");
    agent.initialize();
    let mut desktop = etch_server::connect(dir.path().into(), Actor::Designer).expect("desktop");
    let mut state = desktop.read("studio").expect("read");
    let mut watch = desktop.fork().expect("notification connection");
    let Reply::Cursor(initial) = watch
        .request(Request::Watch { observed: u64::MAX })
        .expect("subscribe")
    else {
        panic!("missing cursor");
    };
    let request = json!({"document":"studio","key":"watch","base":0,"label":"Move 24","operations":[{"op":"move","id":"a","dx":24,"dy":0}]});
    let (send, recv) = mpsc::channel();
    let observer = thread::spawn(move || {
        send.send(watch.request(Request::Watch { observed: initial }))
            .expect("deliver notification");
    });
    let receipt = agent.ok("apply_change", request.clone());
    let Reply::Cursor(current) = recv
        .recv_timeout(Duration::from_secs(5))
        .expect("watch signal")
        .expect("watch result")
    else {
        panic!("watch failed");
    };
    assert_eq!(current, initial + 1);
    observer.join().expect("watch");
    assert!(desktop.sync(&mut state).expect("sync"));
    assert_eq!(state.document.layer("a").expect("target").bounds.x, 104.);
    assert_eq!(agent.ok("apply_change", request), receipt);
    assert!(
        matches!(desktop.request(Request::Watch{observed:initial}),Ok(Reply::Cursor(value)) if value==current)
    );
}

#[test]
fn the_agent_can_bind_two_stroke_sides_switch_the_theme_and_undo_without_a_window() {
    let dir = tempfile::tempdir().expect("profile");
    let mut agent = Peer::start(dir.path(), "agent");
    let mut viewer = Peer::start(dir.path(), "viewer");
    agent.initialize();
    viewer.initialize();
    let target = json!({"document":"studio","page":"sample","layer_ids":["a"]});
    let image = json!({"document":"studio","page":"sample","layer":"a"});
    let mut library = agent.ok("get_tokens", json!({"document":"studio"}))["library"].take();
    for (index, line, other) in [(0, 3, 8), (1, 13, 9)] {
        library["sets"][index]["tokens"]["line"] = json!({"type":"number","value":line});
        library["sets"][index]["tokens"]["other"] = json!({"type":"number","value":other});
    }
    let request = json!({"document":"studio","base":0,"key":"side-tokens","label":"Обводка","operations":[
        {"op":"set_tokens","library":library},
        {"op":"set","id":"a","fields":{"stroke":{"width":5,"alignment":"inner",
            "sides":{"right":3,"bottom":8,"left":3}},
            "bindings":{"stroke_width_right":"line","stroke_width_bottom":"other"}}}
    ]});
    assert_eq!(
        viewer.call("apply_change", request.clone())["isError"],
        true
    );
    let receipt = agent.ok("apply_change", request.clone());
    assert_eq!(agent.ok("apply_change", request), receipt);
    let first = viewer.ok("get_context", target.clone());
    let before = viewer.call("get_image", image.clone());
    assert_eq!(
        first["layers"][0]["stroke"]["sides"],
        json!({"right":3.0,"bottom":8.0,"left":3.0})
    );
    let switch = json!({"document":"studio","base":1,"key":"switch-sides","label":"Тема",
        "operations":[{"op":"set_theme","name":"Коралл"}]});
    agent.ok("apply_change", switch);
    let next = viewer.ok("get_context", target.clone());
    assert_eq!(
        next["layers"][0]["stroke"]["sides"],
        json!({"right":13.0,"bottom":9.0,"left":3.0})
    );
    assert_ne!(before, viewer.call("get_image", image.clone()));
    let bad = json!({"document":"studio","base":2,"key":"bad-side","label":"Ошибка","operations":[
        {"op":"set_theme","name":"Ультрафиолет"},
        {"op":"set","id":"logo","fields":{"bindings":{"stroke_width_left":"line"}}}
    ]});
    assert_eq!(agent.call("apply_change", bad)["isError"], true);
    assert_eq!(viewer.ok("get_context", target.clone()), next);
    agent.ok(
        "undo_change",
        json!({"document":"studio","key":"undo-theme","revision":2,"base":2}),
    );
    assert_eq!(viewer.ok("get_context", target)["layers"], first["layers"]);
    assert_eq!(viewer.call("get_image", image), before);
}

#[test]
fn layout_moves_the_comment_and_unmanaged_coordinates_cannot_mask_a_failed_edit() {
    let dir = tempfile::tempdir().expect("profile");
    let mut agent = Peer::start(dir.path(), "agent");
    agent.initialize();
    let tokens = agent.ok("get_tokens", json!({"document":"studio"}));
    assert_eq!(tokens["library"]["active"], "Ультрафиолет");
    let change = json!({"document":"studio","key":"flow","base":0,"label":"Arrange","operations":[
        {"op":"set_theme","name":"Коралл"},
        {"op":"set","id":"board","fields":{"layout":{"type":"flex","direction":"row_reverse","settings":{"justify":"center","align":"center","gap":{"column":20}}}}}
    ]});
    agent.ok("add_comment",json!({"document":"studio","key":"note","anchor":{"type":"layer","id":"a","dx":3,"dy":2},"text":"Check layout"}));
    agent.ok("apply_change", change);
    let read = |agent: &mut Peer| {
        agent.ok("get_comments", json!({"document":"studio"}))["threads"][0]["position"].clone()
    };
    assert_eq!(read(&mut agent), json!([113., 92.]));
    let move_layer = json!({"document":"studio","key":"move","base":1,"label":"Move managed item","operations":[{"op":"move","id":"a","dx":20,"dy":0}]});
    assert_eq!(agent.call("apply_change", move_layer)["isError"], true);
    agent.ok(
        "apply_change",
        json!({"document":"studio","key":"release","base":1,"label":"Pin","operations":[
            {"op":"set","id":"a","fields":{"item":{"absolute":true},"x":130,"y":110}}
        ]}),
    );
    assert_eq!(read(&mut agent), json!([133., 112.]));
    assert_eq!(
        agent.ok("get_tokens", json!({"document":"studio"}))["library"]["active"],
        "Коралл"
    );
}

#[test]
fn vector_nodes_round_trip_through_ordinary_design_history() {
    let dir = tempfile::tempdir().expect("profile");
    let mut peer = Peer::start(dir.path(), "agent");
    peer.initialize();
    let target = json!({"document":"studio","layer":"triangle"});
    peer.ok("apply_change",json!({"document":"studio","base":0,"key":"path","label":"Insert triangle","operations":[
        {"op":"insert","parent":"board","layer":{"id":"triangle","name":"Triangle","kind":{"type":"path","path":{"d":"M10 10L50 10L30 40Z","view_box":{"x":10,"y":10,"width":40,"height":30}}},
          "bounds":{"x":20,"y":30,"width":80,"height":90},"fill":"#234567"}}
    ]}));
    let before = peer.ok("get_path", target.clone());
    assert_eq!(before["contours"][0]["nodes"][1]["point"], json!([80., 0.]));
    assert_eq!(before["contours"][0]["closed"], true);
    peer.ok("apply_change",json!({"document":"studio","base":1,"key":"curve","label":"Edit handles","operations":[
        {"op":"edit_path","id":"triangle","action":{"type":"handle","node":[0,0],"control":"outgoing","point":[12,10]}}
    ]}));
    let current = peer.ok("get_path", target.clone());
    assert_eq!(
        current["contours"][0]["nodes"][0]["outgoing"],
        json!([12., 10.])
    );
    let broken=peer.call("apply_change",json!({"document":"studio","base":2,"key":"lost","label":"Reject invalid edit","operations":[
        {"op":"edit_path","id":"triangle","action":{"type":"corner","nodes":[[0,0]]}},
        {"op":"edit_path","id":"triangle","action":{"type":"move","nodes":[[0,10]],"delta":[4,4]}}
    ]}));
    assert_eq!(broken["isError"], true);
    assert_eq!(peer.ok("get_path", target.clone()), current);
    peer.ok(
        "undo_change",
        json!({"document":"studio","base":2,"revision":2,"key":"back"}),
    );
    assert_eq!(peer.ok("get_path", target)["contours"], before["contours"]);
}

#[test]
fn restoring_a_named_version_is_visible_to_a_second_client_and_does_not_remove_comments() {
    let dir = tempfile::tempdir().expect("profile");
    let mut editor = Peer::start(dir.path(), "designer");
    let mut viewer = Peer::start(dir.path(), "viewer");
    editor.initialize();
    viewer.initialize();
    let save = json!({"document":"studio","key":"named","base":0,"name":"До правок"});
    assert_eq!(viewer.call("save_version", save.clone())["isError"], true);
    let version = editor.ok("save_version", save.clone());
    assert_eq!(version["revision"], 0);
    assert_eq!(editor.ok("save_version", save), version);
    let subject = json!({"document":"studio","layer_ids":["price1"]});
    let original = viewer.ok("get_context", subject.clone())["layers"].clone();
    let changed = editor.ok(
        "apply_change",
        json!({
            "document":"studio","key":"edit","base":0,"label":"Стоимость","operations":[
            {"op":"set","id":"price1","fields":{"text":"200 ₽"}}
        ]}),
    );
    assert_eq!(changed["revision"], 1);
    let later = viewer.ok("get_context", subject.clone())["layers"].clone();
    assert_ne!(original, later);
    editor.ok("add_comment",json!({"document":"studio","key":"note","anchor":{"type":"layer","id":"price1","dx":3,"dy":7},"text":"Проверь цену"}));
    let before = viewer.ok("get_comments", json!({"document":"studio"}));
    let hist = viewer.ok("get_history", json!({"document":"studio"}));
    assert_eq!(hist["versions"][0]["name"], "До правок");
    assert_eq!(hist["versions"][0]["id"], version["sequence"]);
    let mut preview = subject.clone();
    preview["version"] = version["sequence"].clone();
    assert_eq!(viewer.ok("get_context", preview)["layers"], original);
    assert_eq!(viewer.ok("get_context", subject.clone())["layers"], later);
    let mut restore =
        json!({"document":"studio","key":"restore","base":0,"version":version["sequence"]});
    assert_eq!(
        editor.call("restore_version", restore.clone())["isError"],
        true
    );
    restore["base"] = json!(1);
    assert_eq!(
        viewer.call("restore_version", restore.clone())["isError"],
        true
    );
    assert_eq!(editor.ok("restore_version", restore)["revision"], 2);
    assert_eq!(
        viewer.ok("get_context", subject.clone())["layers"],
        original
    );
    assert_eq!(
        viewer.ok("get_comments", json!({"document":"studio"}))["threads"],
        before["threads"]
    );
    editor.ok(
        "undo_change",
        json!({"document":"studio","key":"redo","base":2,"revision":2}),
    );
    assert_eq!(viewer.ok("get_context", subject)["layers"], later);
}

#[test]
fn link_an_external_component_and_accept_only_the_requested_library_revision() {
    let dir = tempfile::tempdir().expect("profile");
    let mut peer = Peer::start(dir.path(), "designer");
    peer.initialize();
    peer.ok(
        "create_document",
        json!({"document":"assets","key":"create","name":"Library","page":"mains"}),
    );
    peer.ok("apply_change",json!({"document":"assets","key":"main","base":0,"label":"Publish card","operations":[
        {"op":"insert","parent":"mains","layer":{"id":"card","name":"Card","kind":{"type":"board","children":[]},
            "component":{"type":"main","id":"card-type"},"bounds":{"x":0,"y":0,"width":200,"height":120},"fill":"#11AA44"}}
    ]}));
    let link = json!({"document":"studio","key":"first","base":0,"source":"assets","revision":1,"mode":"link"});
    let receipt = peer.ok("sync_library", link.clone());
    assert_eq!(peer.ok("sync_library", link), receipt);
    let list = peer.ok("get_components", json!({"document":"studio"}));
    assert_eq!(list["libraries"][0]["source"], "assets");
    assert_eq!(list["libraries"][0]["revision"], 1);
    let local = list["components"]
        .as_array()
        .expect("components")
        .iter()
        .find(|main| main["definition"]["library"] == "assets")
        .expect("linked component");
    peer.ok(
        "apply_change",
        json!({"document":"studio","key":"instance","base":1,"label":"Add card","operations":[
            {"op":"instantiate","id":"copy","parent":"sample","component":local["id"],"x":25,"y":25}
        ]}),
    );
    peer.ok(
        "apply_change",
        json!({"document":"assets","key":"recolor","base":1,"label":"New color","operations":[
            {"op":"set","id":"card","fields":{"fill":"#7700FE"}}
        ]}),
    );
    let read = json!({"document":"studio","page":"sample","layer_ids":["copy"]});
    let mut update = json!({"document":"studio","key":"refresh","base":2,"source":"assets","revision":1,"mode":"update"});
    assert_eq!(peer.call("sync_library", update.clone())["isError"], true);
    assert_eq!(
        peer.ok("get_context", read.clone())["layers"][0]["fill"],
        "#11AA44"
    );
    update["revision"] = 2.into();
    assert_eq!(peer.ok("sync_library", update)["revision"], 3);
    assert_eq!(
        peer.ok("get_context", read.clone())["layers"][0]["fill"],
        "#7700FE"
    );
    assert_eq!(
        peer.ok(
            "unlink_library",
            json!({"document":"studio","key":"local","base":3,"source":"assets"})
        )["revision"],
        4
    );
    assert_eq!(
        peer.ok("get_components", json!({"document":"studio"}))["libraries"],
        json!([])
    );
    assert_eq!(peer.ok("get_context", read)["layers"][0]["fill"], "#7700FE");
    assert_eq!(
        peer.ok("get_components", json!({"document":"assets"}))["revision"],
        2
    );
}

#[test]
fn copied_thread_link_follows_the_original_layer_across_pages_and_reports_orphans() {
    let dir = tempfile::tempdir().expect("profile");
    let mut guest = Peer::start(dir.path(), "commenter");
    let mut peer = Peer::start(dir.path(), "agent");
    guest.initialize();
    peer.initialize();
    let target = json!({"document":"studio"});
    guest.ok("add_comment",json!({"document":"studio","key":"note","anchor":{"type":"layer","id":"a","dx":4,"dy":7},"text":"Проверь цену"}));
    let before = peer.ok("get_comments", target.clone());
    let link = before["threads"][0]["link"]
        .as_str()
        .expect("link")
        .to_owned();
    let args = json!({"link":link});
    let first = peer.ok("get_thread", args.clone());
    assert_eq!(first["document"], "studio");
    assert_eq!(first["page"], "sample");
    assert_eq!(first["layer"]["id"], "a");
    assert_eq!(first["ancestors"][0]["id"], "board");
    assert_eq!(first["thread"]["messages"][0]["text"], "Проверь цену");
    assert_eq!(
        peer.call(
            "get_thread",
            json!({"link":link.replace("/sample/","/posters/")})
        )["isError"],
        true
    );
    peer.ok(
        "apply_change",
        json!({"document":"studio","key":"move-page","base":0,"label":"Move to page","operations":[
            {"op":"reparent","id":"a","parent":"posters","x":104,"y":12}
        ]}),
    );
    let later = peer.ok("get_thread", args.clone());
    assert_eq!(later["revision"], 1);
    assert_eq!(later["page"], "posters");
    assert_eq!(later["position"], json!([108., 19.]));
    assert_eq!(later["ancestors"], json!([]));
    let all = peer.ok("get_comments", target);
    assert_eq!(all["threads"][0]["link"], link);
    assert_eq!(all["threads"][0]["position"], later["position"]);
    peer.ok("apply_change",json!({"document":"studio","key":"remove","base":1,"label":"Delete","operations":[{"op":"delete","id":"a"}]}));
    let missing = peer.ok("get_thread", args);
    assert!(missing["layer"].is_null() && missing["position"].is_null());
    assert_eq!(missing["thread"]["id"], first["thread"]["id"]);
}

#[test]
fn the_agent_can_select_a_project_and_retry_without_creating_a_second_document() {
    let dir = tempfile::tempdir().expect("profile");
    let mut agent = Peer::start(dir.path(), "agent");
    agent.initialize();
    for args in [vec!["init", "Studio"], vec!["project", "design", "Cards"]] {
        let reply = Command::new(env!("CARGO_BIN_EXE_etch"))
            .arg("--profile")
            .arg(dir.path())
            .env_remove("ETCH_DATABASE_URL")
            .arg("team")
            .args(args)
            .output()
            .expect("admin");
        assert!(
            reply.status.success(),
            "{}",
            String::from_utf8_lossy(&reply.stderr)
        );
    }
    assert_eq!(
        agent.ok("list_documents", json!({}))["projects"],
        json!({"design":"Cards"})
    );
    let args = json!({"document":"cards","project":"design","key":"create-one","name":"Cards","page":"examples"});
    let receipt = agent.ok("create_document", args.clone());
    assert_eq!(agent.ok("create_document", args.clone()), receipt);
    let mut wrong = args;
    wrong["project"] = json!("another");
    assert_eq!(agent.call("create_document", wrong)["isError"], true);
    let response = agent.ok("list_documents", json!({}));
    let documents = response["documents"].as_array().expect("list");
    assert_eq!(documents.len(), 2);
    let cards = documents
        .iter()
        .find(|doc| doc["id"] == "cards")
        .expect("new doc");
    assert_eq!(cards["project"], "design");
    assert_eq!(cards["location"], json!({"named":"Cards"}));
    let draft = documents
        .iter()
        .find(|doc| doc["id"] == "studio")
        .expect("draft");
    assert_eq!(draft["location"], "drafts");
    assert!(draft.get("project").is_none());
    let mut viewer = Peer::start(dir.path(), "viewer");
    viewer.initialize();
    assert_eq!(
        viewer.ok("list_documents", json!({}))["projects"],
        json!({})
    );
}

#[test]
fn a_comment_limits_the_price_edit_to_its_own_board_and_the_undo_restores_the_image() {
    let dir = tempfile::tempdir().expect("profile");
    let mut designer = Peer::start(dir.path(), "designer");
    let mut agent = Peer::start(dir.path(), "agent");
    designer.initialize();
    agent.initialize();
    designer.ok(
        "add_comment",
        json!({
            "document":"studio","key":"note","anchor":{"type":"layer","id":"price1","dx":3,"dy":7},
            "text":"Выровняй цены по нижней границе адреса в каждой карточке на этой доске"
        }),
    );
    let notes = designer.ok("get_comments", json!({"document":"studio"}));
    let thread = agent.ok("get_thread", json!({"link":notes["threads"][0]["link"]}));
    let board = &thread["ancestors"][0]["id"];
    let mut prices =
        json!({"document":thread["document"],"within":board,"kind":"text","query":"₽","limit":1});
    let first = agent.ok("get_context", prices.clone());
    assert_eq!(first["total"], 2);
    assert_eq!(first["page"], "posters");
    assert_eq!(first["layers"][0]["id"], thread["layer"]["id"]);
    assert_eq!(first["next_offset"], 1);
    prices["offset"] = first["next_offset"].clone();
    let second = agent.ok("get_context", prices);
    assert_eq!(second["layers"][0]["id"], "price2");
    assert!(second["next_offset"].is_null());
    let addresses = agent.ok(
        "get_context",
        json!({
            "document":"studio", "within":board,"kind":"text","query":"  ·  ","depth":1
        }),
    );
    assert_eq!(addresses["total"], 2);
    let region = json!({"document":"studio","page":thread["page"],"layer":board,"scale":0.5});
    let image = |peer: &mut Peer| {
        let response = peer.call("get_image", region.clone());
        assert_eq!(response["isError"], false);
        response["content"][0]["data"]
            .as_str()
            .expect("PNG")
            .to_owned()
    };
    let before = image(&mut agent);
    let operations = [&first, &second]
        .into_iter()
        .zip(addresses["layers"].as_array().expect("addresses"))
        .map(|(price, address)| {
            let layer = &price["layers"][0];
            let field = |l: &Value, k: &str| l["bounds"][k].as_f64().expect("dimension");
            let y = field(address, "y") + field(address, "height") - field(layer, "height");
            json!({"op":"set","id":layer["id"],"fields":{"y":y}})
        })
        .collect::<Vec<_>>();
    let edit=agent.ok("apply_change",json!({
        "document":"studio","base":first["revision"],"key":"align","label":"Выровнять цены","operations":operations
    }));
    let result = designer.ok(
        "get_context",
        json!({"document":"studio","kind":"text","query":"₽"}),
    );
    assert_eq!(result["total"], 3);
    for (index, address) in addresses["layers"]
        .as_array()
        .expect("addresses")
        .iter()
        .enumerate()
    {
        let bottom = |item: &Value| {
            item["bounds"]["y"].as_f64().expect("y")
                + item["bounds"]["height"].as_f64().expect("height")
        };
        assert!((bottom(&result["layers"][index]) - bottom(address)).abs() < 0.0001);
    }
    assert_eq!(result["layers"][2]["bounds"]["y"], 642.);
    assert_ne!(before, image(&mut designer));
    agent.ok("reply_to_thread",json!({"document":"studio","thread":thread["thread"]["id"],"key":"reply","text":"Обе цены выровнены"}));
    designer.ok("undo_change",json!({"document":"studio","base":result["revision"],"revision":edit["revision"],"key":"undo"}));
    assert_eq!(before, image(&mut agent));
    let note = agent.ok("get_thread", json!({"link":thread["link"]}));
    assert_eq!(note["layer"], thread["layer"]);
    assert_eq!(note["thread"]["messages"][1]["text"], "Обе цены выровнены");
}

#[test]
fn context_search_handles_nested_text_page_space_and_stale_or_ambiguous_targets() {
    let dir = tempfile::tempdir().expect("profile");
    let mut editor = Peer::start(dir.path(), "designer");
    let mut agent = Peer::start(dir.path(), "agent");
    editor.initialize();
    agent.initialize();
    let roots = agent.ok(
        "get_context",
        json!({"document":"studio","depth":1,"summary":true}),
    );
    assert_eq!(roots["total"], 2);
    assert_eq!(roots["layers"][0]["id"], "listing");
    assert_eq!(roots["layers"][1]["kind"]["type"], "board");
    assert!(roots["layers"][0].get("fill").is_none());
    let keyword = json!({"document":"studio", "within":"listing","query":"зВукА","kind":"text"});
    let nested = agent.ok("get_context", keyword.clone());
    assert_eq!(nested["total"], 2);
    assert_eq!(nested["layers"][0]["parent"], "cover");
    let mut direct = keyword;
    direct["depth"] = json!(1);
    let titles = agent.ok("get_context", direct);
    assert_eq!(titles["total"], 1);
    assert_eq!(titles["layers"][0]["id"], "event1");
    let search = json!({"document":"studio","within":"cover","kind":"text",
        "bounds":{"x":35,"y":140,"width":12,"height":10}});
    let before = agent.ok("get_context", search.clone());
    assert_eq!(before["total"], 1);
    assert_eq!(before["layers"][0]["id"], "print-a");
    editor.ok(
        "apply_change",
        json!({"document":"studio","label":"Новое название и текст",
            "base":0,"key":"change","operations":[
            {"op":"set","id":"print-a","fields":{"name":"Заголовок","text":"Тихий вечер"}},
            {"op":"move","id":"cover","dx":75,"dy":0}
        ]}),
    );
    assert_eq!(agent.ok("get_context", search)["total"], 0);
    for term in ["тихий", "ЗАГОЛОВОК"] {
        let result = agent.ok(
            "get_context",
            json!({"document":"studio","within":"cover","query":term}),
        );
        assert_eq!(result["revision"], 1);
        assert_eq!(result["layers"][0]["id"], "print-a");
        assert_eq!(result["layers"][0]["world_bounds"]["x"], 110.);
    }
    let from_another_page = agent.ok(
        "get_context",
        json!({"document":"studio","within":"board","depth":1}),
    );
    assert_eq!(from_another_page["page"], "sample");
    assert_eq!(from_another_page["total"], 2);
    for mut args in [
        json!({"within":"price1"}),
        json!({"within":"absent"}),
        json!({"within":"cover","page":"sample"}),
        json!({"query":"  "}),
        json!({"kind":"label"}),
        json!({"depth":0}),
        json!({"bounds":{"x":0,"y":0,"width":0,"height":1}}),
        json!({"layer_ids":["price1"],"kind":"text"}),
        json!({"layer_ids":["price1","a"],"limit":1}),
        json!({"layer_ids":["stale","a"],"page":"sample","offset":1}),
    ] {
        args["document"] = json!("studio");
        assert_eq!(
            agent.call("get_context", args.clone())["isError"],
            true,
            "{args}"
        );
    }
}

#[test]
fn through_mcp_a_reply_can_be_corrected_and_its_thread_moved_without_losing_the_link() {
    let dir = tempfile::tempdir().expect("profile");
    let mut guest = Peer::start(dir.path(), "commenter");
    let mut agent = Peer::start(dir.path(), "agent");
    let mut reader = Peer::start(dir.path(), "viewer");
    guest.initialize();
    agent.initialize();
    reader.initialize();
    let old = json!({"type":"layer","id":"a","dx":4,"dy":7});
    let target = json!({"document":"studio"});
    let note = guest.ok(
        "add_comment",
        json!({"document":"studio","key":"note","anchor":old,"text":"Проверь цену"}),
    );
    let thread = &note["thread"];
    let notes = reader.ok("get_comments", target.clone());
    let by_link = json!({"link":notes["threads"][0]["link"]});
    agent.ok(
        "reply_to_thread",
        json!({"document":"studio","key":"reply","thread":thread,"text":"Меняю"}),
    );
    let mut edit = json!({"document":"studio","key":"edit","thread":thread,"message":1,"expected":"Меняю","text":"Сверяю"});
    assert_eq!(guest.call("edit_comment", edit.clone())["isError"], true);
    let receipt = agent.ok("edit_comment", edit.clone());
    assert_eq!(receipt["revision"], 0);
    assert_eq!(agent.ok("edit_comment", edit.clone()), receipt);
    edit["key"] = json!("stale");
    assert_eq!(agent.call("edit_comment", edit)["isError"], true);
    let initial = reader.ok("get_thread", by_link.clone());
    assert_eq!(initial["position"], json!([84., 97.]));
    assert_eq!(initial["thread"]["messages"][1]["text"], "Сверяю");
    assert!(initial["thread"]["messages"][1]["edited_at_ms"].is_u64());
    let destination = json!({"type":"point","page":"posters","x":100,"y":110});
    let mut relocate = json!({"document":"studio","key":"relocate","base":0,"thread":thread,"expected":old,"anchor":destination});
    assert_eq!(
        reader.call("move_thread", relocate.clone())["isError"],
        true
    );
    agent.ok("apply_change",json!({"document":"studio","key":"move","base":0,"label":"Сдвиг","operations":[{"op":"move","id":"a","dx":24,"dy":0}]}));
    assert_eq!(guest.call("move_thread", relocate.clone())["isError"], true);
    relocate["base"] = json!(1);
    let receipt = guest.ok("move_thread", relocate.clone());
    assert_eq!(receipt["revision"], 1);
    assert_eq!(guest.ok("move_thread", relocate.clone()), receipt);
    relocate["key"] = json!("stale-anchor");
    relocate["anchor"] = json!({"type":"layer","id":"b","dx":4,"dy":7});
    assert_eq!(agent.call("move_thread", relocate)["isError"], true);
    agent.ok(
        "undo_change",
        json!({"document":"studio","base":1,"revision":1,"key":"back"}),
    );
    let moved = reader.ok("get_thread", by_link.clone());
    assert_eq!(moved["position"], json!([100., 110.]));
    assert_eq!(moved["page"], "posters");
    assert!(moved["layer"].is_null());
    assert_eq!(moved["thread"]["messages"], initial["thread"]["messages"]);
    let after = reader.ok("get_comments", target);
    assert_eq!(after["threads"][0]["link"], by_link["link"]);
    assert_eq!(after["threads"][0]["page"], "posters");
    assert_eq!(after["revision"], 2);
}

#[test]
fn board_grids_round_trip_through_mcp_without_affecting_the_export() {
    let dir = tempfile::tempdir().expect("profile");
    let mut peer = Peer::start(dir.path(), "agent");
    peer.initialize();
    let target = json!({"document":"studio","page":"sample","layer_ids":["board"]});
    let image = json!({"document":"studio","page":"sample","layer":"board","scale":0.25});
    let before = peer.call("get_image", image.clone());
    assert_eq!(before["content"][0]["mimeType"], "image/png");
    let original = peer.ok("get_context", target.clone());
    peer.ok("apply_change",json!({"document":"studio","key":"grid","base":0,"label":"Сетка доски","operations":[
        {"op":"set","id":"board","fields":{"grids":[{"type":"square","size":16,"display":false},
            {"type":"column","size":12,"gutter":8,"margin":24,"align":"stretch","color":"#EF1271"},
            {"type":"row","size":null,"item_length":32,"gutter":8,"align":"left"}]}}
    ]}));
    let read = peer.ok("get_context", target.clone());
    let grids = &read["layers"][0]["grids"];
    assert_eq!(grids[0]["display"], false);
    assert_eq!(grids[1]["color"], "#EF1271");
    assert_eq!(grids[2]["item_length"], 32.);
    assert_eq!(peer.call("get_image", image), before);
    let invalid = peer.call("apply_change",json!({"document":"studio","key":"nonboard","base":1,"label":"Некорректная сетка","operations":[
         {"op":"set","id":"a","fields":{"grids":grids}}
    ]}));
    assert_eq!(invalid["isError"], true);
    peer.ok(
        "undo_change",
        json!({"document":"studio","base":1,"revision":1,"key":"back"}),
    );
    assert_eq!(peer.ok("get_context", target)["layers"], original["layers"]);
}

#[test]
fn joining_and_separating_curves_through_mcp_preserves_both_handles_and_history() {
    let dir = tempfile::tempdir().expect("profile");
    let mut peer = Peer::start(dir.path(), "agent");
    peer.initialize();
    let target = json!({"document":"studio","layer":"curve"});
    peer.ok("apply_change",json!({"document":"studio","base":0,"key":"path","label":"Две кривые","operations":[
        {"op":"insert","parent":"board","layer":{"id":"curve","name":"Curve","kind":{"type":"path","path":{
           "d":"M0 0C5 5 15 10 20 20M20 20C22 30 35 35 40 40","view_box":{"x":0,"y":0,"width":40,"height":40}}},
           "bounds":{"x":20,"y":30,"width":40,"height":40},"fill":"#234567"}}
    ]}));
    let before = peer.ok("get_path", target.clone());
    peer.ok(
        "apply_change",
        json!({"document":"studio","base":1,"key":"join","label":"Соединить","operations":[
            {"op":"edit_path","id":"curve","action":{"type":"join","nodes":[[0,1],[1,0]]}}
        ]}),
    );
    let joined = peer.ok("get_path", target.clone());
    let contours = joined["contours"].as_array().expect("contours");
    assert_eq!(contours.len(), 1);
    let points = contours[0]["nodes"].as_array().expect("nodes");
    assert_eq!(points.len(), 3);
    assert_eq!(points[1]["incoming"], json!([15., 10.]));
    assert_eq!(points[1]["outgoing"], json!([22., 30.]));
    let broken = peer.call(
        "apply_change",
        json!({"document":"studio","base":2,"key":"invalid","label":"Внутренний узел","operations":[
            {"op":"move","id":"curve","dx":5,"dy":1},
            {"op":"edit_path","id":"curve","action":{"type":"join","nodes":[[0,0],[0,1]]}}
        ]}),
    );
    assert_eq!(broken["isError"], true);
    assert_eq!(peer.ok("get_path", target.clone()), joined);
    peer.ok(
        "apply_change",
        json!({"document":"studio","base":2,"key":"cut","label":"Разделить","operations":[
            {"op":"edit_path","id":"curve","action":{"type":"separate","nodes":[[0,1]]}}
        ]}),
    );
    assert_eq!(
        peer.ok("get_path", target.clone())["contours"],
        before["contours"]
    );
    peer.ok(
        "undo_change",
        json!({"document":"studio","base":3,"revision":3,"key":"back"}),
    );
    assert_eq!(
        peer.ok("get_path", target.clone())["contours"],
        joined["contours"]
    );
    peer.ok(
        "undo_change",
        json!({"document":"studio","base":4,"revision":4,"key":"again"}),
    );
    assert_eq!(peer.ok("get_path", target)["contours"], before["contours"]);
}

#[test]
fn pinning_a_footer_in_a_prototype_changes_only_the_viewer_behavior() {
    let dir = tempfile::tempdir().expect("profile");
    let mut peer = Peer::start(dir.path(), "agent");
    peer.initialize();
    let target = json!({"document":"studio","page":"sample","layer_ids":["b"]});
    let before = peer.ok("get_context", target.clone());
    peer.ok(
        "apply_change",
        json!({"document":"studio","key":"pin","base":0,"label":"Подвал","operations":[
            {"op":"set","id":"b","fields":{"constraints_v":"bottom","fixed_scroll":true}}
        ]}),
    );
    let read = peer.ok("get_context", target.clone());
    let footer = &read["layers"][0];
    assert_eq!(footer["fixed_scroll"], true);
    assert_eq!(footer["constraints_v"], "bottom");
    assert_eq!(footer["bounds"], before["layers"][0]["bounds"]);
    peer.ok(
        "undo_change",
        json!({"document":"studio","base":1,"revision":1,"key":"back"}),
    );
    assert_eq!(peer.ok("get_context", target)["layers"], before["layers"]);
}

#[test]
fn same_page_images_follow_a_remote_edit_a_version_preview_and_a_switch_of_documents() {
    let dir = tempfile::tempdir().expect("profile");
    let mut viewer = Peer::start(dir.path(), "viewer");
    let mut agent = Peer::start(dir.path(), "agent");
    viewer.initialize();
    agent.initialize();
    let version = agent.ok(
        "save_version",
        json!({"document":"studio","base":0,"key":"before","name":"Начало"}),
    );
    let image = json!({"document":"studio","page":"sample","bounds":{"x":80,"y":90,"width":200,"height":180},"scale":0.5});
    let png = |viewer: &mut Peer, region: &Value| {
        let response = viewer.call("get_image", region.clone());
        assert_eq!(
            response["content"][0]["mimeType"], "image/png",
            "{response}"
        );
        response["content"][0]["data"].clone()
    };
    let context = json!({"document":"studio","layer_ids":["a"]});
    let first = viewer.ok("get_context", context.clone());
    let initial = png(&mut viewer, &image);
    assert_eq!(first["revision"], 0);
    agent.ok(
        "apply_change",
        json!({"document":"studio","key":"fill","base":0,"label":"Заливка","operations":[
            {"op":"set","id":"a","fields":{"fill":"#7E4703"}}
        ]}),
    );
    let second = png(&mut viewer, &image);
    assert_ne!(second, initial);
    assert_eq!(
        viewer.ok("get_context", context)["layers"][0]["fill"],
        "#7E4703"
    );
    let mut preview = image.clone();
    preview["version"] = version["sequence"].clone();
    assert_eq!(png(&mut viewer, &preview), initial);
    assert_eq!(png(&mut viewer, &image), second);
    agent.ok(
        "create_document",
        json!({"document":"other","page":"sample","name":"Другая копия","key":"other"}),
    );
    let mut another = image.clone();
    another["document"] = json!("other");
    assert_ne!(png(&mut viewer, &another), second);
    assert_eq!(png(&mut viewer, &image), second);
    let mut missing = image;
    missing["page"] = json!("deleted");
    assert_eq!(viewer.call("get_image", missing)["isError"], true);
}

/// Незавершённое действие доступно для последующей настройки без фиктивного ID.
#[test]
fn unassigned_actions_survive_cross_client_undo_and_reject_dangling_targets() {
    let dir = tempfile::tempdir().expect("profile");
    let mut agent = Peer::start(dir.path(), "agent");
    let mut viewer = Peer::start(dir.path(), "viewer");
    let mut designer = Peer::start(dir.path(), "designer");
    agent.initialize();
    viewer.initialize();
    designer.initialize();
    let target = json!({"document":"studio","layer_ids":["a"]});
    let mut change = json!({"document":"studio","base":0,"key":"draft","label":"Черновик","operations":[{
        "op":"set","id":"a","fields":{
            "click":{"action":"open_overlay","target":null,"toggle":true,"placement":{"type":"bottom_right"}},
            "interactions":[{"event":"after_delay","delay_ms":600,"action":{"action":"navigate","preserve_scroll":true}}]
        }
    }]});
    assert_eq!(viewer.call("apply_change", change.clone())["isError"], true);
    let receipt = agent.ok("apply_change", change.clone());
    assert_eq!(agent.ok("apply_change", change.clone()), receipt);
    let saved = viewer.ok("get_context", target.clone());
    let layer = &saved["layers"][0];
    assert_eq!(layer["click"]["action"], "open_overlay");
    assert_eq!(layer["click"]["toggle"], true);
    assert_eq!(layer["click"]["placement"]["type"], "bottom_right");
    assert!(layer["click"].get("target").is_none());
    assert_eq!(
        layer["interactions"],
        change["operations"][0]["fields"]["interactions"]
    );
    change["base"] = json!(1);
    for (index, invalid) in [
        json!({"page":"sample"}),
        json!({"target":""}),
        json!({"target":"gone"}),
        json!({"target":"a"}),
        json!({"target":"event","page":"sample"}),
    ]
    .into_iter()
    .enumerate()
    {
        let mut bad = change.clone();
        bad["key"] = json!(format!("bad-{index}"));
        let fields = &mut bad["operations"][0]["fields"];
        fields["name"] = json!("Недействительно");
        for (k, v) in invalid.as_object().expect("target") {
            fields["interactions"][0]["action"][k] = v.clone();
        }
        assert_eq!(agent.call("apply_change", bad)["isError"], true);
        assert_eq!(viewer.ok("get_context", target.clone()), saved);
    }
    change["key"] = json!("complete");
    change["operations"][0]["fields"]["interactions"][0]["action"]["target"] = json!("board");
    agent.ok("apply_change", change);
    let linked = viewer.ok("get_context", target.clone());
    assert_eq!(
        linked["layers"][0]["interactions"][0]["action"]["target"],
        "board"
    );
    for revision in 2..5 {
        designer.ok("undo_change",json!({"document":"studio","key":format!("undo-{revision}"),"base":revision,"revision":revision}));
        let read = viewer.ok("get_context", target.clone());
        let expected = if revision == 3 { &linked } else { &saved };
        assert_eq!(read["layers"], expected["layers"]);
    }
}

#[test]
fn prototype_urls_preserve_fragments_and_reject_non_web_actions_in_the_whole_transaction() {
    let dir = tempfile::tempdir().expect("profile");
    let mut peer = Peer::start(dir.path(), "designer");
    peer.initialize();
    let target = json!({"document":"studio","layer_ids":["a"]});
    let action = json!({"action":"open_url","url":"https://example.org/help?q=1#size"});
    let mut change = json!({"document":"studio","base":0,"key":"url","label":"Справка","operations":[
        {"op":"set","id":"a","fields":{"name":"К справке","click":action}}
    ]});
    let original = peer.ok("get_context", target.clone());
    let mut invalid = change.clone();
    invalid["operations"][0]["fields"]["click"]["url"] = json!("file:///tmp/design.etch");
    assert_eq!(peer.call("apply_change", invalid)["isError"], true);
    assert_eq!(peer.ok("get_context", target.clone()), original);
    change["key"] = json!("web");
    peer.ok("apply_change", change);
    let linked = peer.ok("get_context", target.clone());
    assert_eq!(linked["layers"][0]["click"], action);
    peer.ok(
        "undo_change",
        json!({"document":"studio","key":"back","base":1,"revision":1}),
    );
    assert_eq!(peer.ok("get_context", target)["layers"], original["layers"]);
}

/// Участие учитывает ответы и локального автора, фильтры применяются до разбиения на страницы.
#[test]
fn comment_participation_includes_replies_and_filters_before_pagination() {
    let dir = tempfile::tempdir().expect("profile");
    let mut guest = Peer::start(dir.path(), "commenter");
    let mut agent = Peer::start(dir.path(), "agent");
    let mut viewer = Peer::start(dir.path(), "viewer");
    guest.initialize();
    agent.initialize();
    viewer.initialize();
    let add = |author: &mut Peer, key: &str, page: &str| {
        author.ok(
            "add_comment",
            json!({"document":"studio","key":key,
            "anchor":{"type":"point","page":page,"x":33,"y":44},"text":"Проверь цену"}),
        )["thread"]
            .clone()
    };
    let other = add(&mut guest, "first", "sample");
    let replied = add(&mut guest, "second", "sample");
    let mine = add(&mut agent, "third", "sample");
    add(&mut agent, "fourth", "posters");
    let first = json!({"document":"studio","mine":true,"summary":true,"limit":1,"page":"sample","query":"ЦЕНУ"});
    let initial = agent.ok("get_comments", first.clone());
    assert_eq!(initial["total"], 1);
    assert_eq!(initial["threads"][0]["id"], mine);
    assert_eq!(viewer.ok("get_comments", first.clone())["total"], 0);
    agent.ok(
        "reply_to_thread",
        json!({"document":"studio","key":"reply","thread":replied,"text":"Проверил"}),
    );
    let now = agent.ok("get_comments", first.clone());
    assert_eq!(now["total"], 2);
    assert_eq!(now["threads"][0]["id"], replied);
    assert_eq!(now["threads"][0]["message_count"], 2);
    assert!(now["threads"][0].get("messages").is_none());
    assert_eq!(now["next_offset"], 1);
    let mut next = first.clone();
    next["offset"] = now["next_offset"].clone();
    next["sequence"] = now["sequence"].clone();
    let last = agent.ok("get_comments", next.clone());
    assert_eq!(last["threads"][0]["id"], mine);
    assert!(last["next_offset"].is_null());
    agent.ok(
        "resolve_thread",
        json!({"document":"studio","key":"closed","thread":replied,"resolved":true}),
    );
    assert_eq!(agent.call("get_comments", next)["isError"], true);
    let mut open = first;
    open["resolved"] = json!(false);
    assert_eq!(agent.ok("get_comments", open.clone())["total"], 1);
    assert_eq!(
        guest.ok("get_comments", open.clone())["threads"][0]["id"],
        other
    );
    open["mine"] = json!(false);
    assert_eq!(viewer.ok("get_comments", open.clone())["total"], 2);
    open["mine"] = json!("true");
    assert_eq!(viewer.call("get_comments", open)["isError"], true);
}

#[test]
fn comment_search_paginates_current_pages_and_rejects_an_outdated_cursor_even_after_only_a_reply() {
    let dir = tempfile::tempdir().expect("profile");
    let mut guest = Peer::start(dir.path(), "commenter");
    let mut peer = Peer::start(dir.path(), "agent");
    guest.initialize();
    peer.initialize();
    let mut ids = Vec::new();
    for (key, anchor, text) in [
        (
            "price",
            json!({"type":"layer","id":"a","dx":5,"dy":2}),
            "Уточнить сумму",
        ),
        (
            "caption",
            json!({"type":"point","page":"sample","x":400,"y":110}),
            "Цена справа",
        ),
        (
            "posters",
            json!({"type":"point","page":"posters","x":0,"y":0}),
            "Цена события",
        ),
        (
            "done",
            json!({"type":"layer","id":"b","dx":6,"dy":1}),
            "Старая цена",
        ),
        (
            "other",
            json!({"type":"point","page":"sample","x":1,"y":2}),
            "Размер подписи",
        ),
    ] {
        let receipt = guest.ok(
            "add_comment",
            json!({"document":"studio","key":key,"anchor":anchor,"text":text}),
        );
        ids.push(receipt["thread"].clone());
    }
    peer.ok(
        "resolve_thread",
        json!({"document":"studio","thread":ids[3],"key":"done","resolved":true}),
    );
    peer.ok(
        "reply_to_thread",
        json!({"document":"studio","thread":ids[0],"key":"answer","text":"Новая цена на афише"}),
    );
    let mut args = json!({"document":"studio","page":"sample","resolved":false,
        "query":"ЦеНа","limit":1,"summary":true});
    let head = peer.ok("get_comments", args.clone());
    assert_eq!(head["total"], 2);
    assert_eq!(head["next_offset"], 1);
    let first = &head["threads"][0];
    assert_eq!(first["id"], ids[0]);
    assert!(first.get("messages").is_none());
    assert_eq!(first["message_count"], 2);
    assert_eq!(first["position"], json!([85., 92.]));
    assert_eq!(head["sequence"], 8);
    args["offset"] = head["next_offset"].clone();
    args["sequence"] = head["sequence"].clone();
    let tail = peer.ok("get_comments", args.clone());
    assert_eq!(tail["threads"][0]["id"], ids[1]);
    assert!(tail["next_offset"].is_null());
    let receipt = guest.ok(
        "reply_to_thread",
        json!({"document":"studio","thread":ids[4],"key":"update","text":"Тоже цена"}),
    );
    assert_eq!(head["revision"], receipt["revision"]);
    assert_eq!(peer.call("get_comments", args.clone())["isError"], true);
    args["sequence"] = receipt["sequence"].clone();
    args["offset"] = json!(0);
    args["limit"] = json!(10);
    args["summary"] = json!(false);
    let fresh = peer.ok("get_comments", args.clone());
    assert_eq!(fresh["total"], 3);
    assert_eq!(fresh["threads"][2]["messages"][1]["text"], "Тоже цена");
    assert_eq!(
        peer.ok("get_comments", json!({"document":"studio","resolved":true}))["threads"][0]["id"],
        ids[3]
    );
    peer.ok(
        "apply_change",
        json!({"document":"studio","key":"move-page","base":0,"label":"Перенос","operations":[
            {"op":"reparent","id":"a","parent":"posters","x":104,"y":12}
        ]}),
    );
    let moved = peer.ok(
        "get_comments",
        json!({"document":"studio","page":"posters"}),
    );
    assert_eq!(moved["total"], 2);
    assert_eq!(moved["threads"][0]["link"], first["link"]);
    assert_eq!(moved["threads"][0]["position"], json!([109., 14.]));
    let all = peer.ok("get_comments", json!({"document":"studio"}));
    assert_eq!(all["threads"].as_array().expect("all comments").len(), 5);
}

#[test]
fn comment_search_rejects_bad_filters_even_when_there_are_no_threads() {
    let dir = tempfile::tempdir().expect("profile");
    let mut peer = Peer::start(dir.path(), "viewer");
    peer.initialize();
    for (field, invalid) in [
        ("limit", json!(0)),
        ("limit", json!(1001)),
        ("page", json!("deleted")),
        ("query", json!("   ")),
    ] {
        let mut bad = json!({"document":"studio"});
        bad[field] = invalid;
        assert_eq!(peer.call("get_comments", bad)["isError"], true);
    }
}

#[test]
fn endpoint_markers_and_temporary_interactions_are_editable_in_one_agent_transaction() {
    let dir = tempfile::tempdir().expect("profile");
    let mut agent = Peer::start(dir.path(), "agent");
    let mut observer = Peer::start(dir.path(), "viewer");
    agent.initialize();
    observer.initialize();
    let region = json!({"document":"studio","page":"posters","bounds":{"x":4,"y":0,"width":200,"height":120},"scale":2});
    let pixels = |reader: &mut Peer| {
        let picture = reader.call("get_image", region.clone());
        assert_eq!(picture["content"][0]["mimeType"], "image/png");
        picture["content"][0]["data"].clone()
    };
    let original = pixels(&mut observer);
    let mut change = json!({"document":"studio","key":"arrow","base":0,
        "label":"Показать экран при нажатии","operations":[
        {"op":"insert","parent":"listing","layer":{
            "id":"callout","name":"Цена","bounds":{"x":30,"y":34,"width":74,"height":12},
            "kind":{"type":"path","path":{"d":"M0 0 L74 12","view_box":{"x":0,"y":0,"width":74,"height":12}}},
            "fill":"#FFFFFF","fill_opacity":0,
            "stroke":{"color":"#000000","opacity":0.5,"width":4,"cap_start":"circle_marker","cap_end":"triangle_arrow"}
        }},
        {"op":"set","id":"print-a","fields":{"interactions":[
            {"event":"mouse_press","action":{"action":"open_overlay","target":"event"}},
            {"event":"mouse_over","action":{"action":"close_overlay","target":"event"}},
            {"event":"mouse_press","action":{"action":"back"}}
        ]}}
    ]});
    let mut bad = change.clone();
    bad["operations"][1]["fields"]["interactions"][2]["action"] =
        json!({"action":"navigate","target":"missing"});
    assert_eq!(agent.call("apply_change", bad)["isError"], true);
    assert_eq!(pixels(&mut observer), original);
    let receipt = agent.ok("apply_change", change.clone());
    assert_eq!(receipt["revision"], 1);
    let updated = pixels(&mut observer);
    assert_ne!(updated, original);
    let target = json!({"document":"studio","layer_ids":["callout","print-a"]});
    let context = observer.ok("get_context", target.clone());
    assert_eq!(context["layers"][0]["stroke"]["cap_start"], "circle_marker");
    assert_eq!(context["layers"][0]["stroke"]["cap_end"], "triangle_arrow");
    assert_eq!(
        context["layers"][1]["interactions"][0]["event"],
        "mouse_press"
    );
    assert_eq!(
        context["layers"][1]["interactions"][1]["event"],
        "mouse_over"
    );
    assert_eq!(
        context["layers"][1]["interactions"][2]["action"]["action"],
        "back"
    );
    let mut stroke = change["operations"][0]["layer"]["stroke"].take();
    stroke["cap_end"] = json!("butt");
    agent.ok(
        "apply_change",
        json!({"document":"studio","key":"remove-end","base":1,"label":"Убрать наконечник",
        "operations":[{"op":"set","id":"callout","fields":{"stroke":stroke}}]}),
    );
    assert_ne!(pixels(&mut observer), updated);
    for (revision, base, expected) in [(2, 2, updated), (1, 3, original)] {
        agent.ok("undo_change",json!({"document":"studio","key":format!("undo-{revision}"),"base":base,"revision":revision}));
        assert_eq!(pixels(&mut observer), expected);
    }
    assert_eq!(observer.call("get_context", target)["isError"], true);
    let context = observer.ok(
        "get_context",
        json!({"document":"studio","layer_ids":["print-a"]}),
    );
    assert_eq!(context["layers"][0]["interactions"], json!([]));
}

#[test]
fn comment_positions_stay_on_the_right_page_for_repeated_moved_and_orphaned_anchors() {
    let dir = tempfile::tempdir().expect("profile");
    let mut agent = Peer::start(dir.path(), "agent");
    agent.initialize();
    for (number, id) in ["a", "b", "a", "board", "price1", "listing", "event"]
        .iter()
        .enumerate()
    {
        agent.ok("add_comment",json!({"document":"studio","key":format!("thread-{number}"),
            "anchor":{"type":"layer","id":id,"dx":number,"dy":5},"text":format!("Comment {number}")}));
    }
    let all = json!({"document":"studio"});
    let original = agent.ok("get_comments", all.clone());
    agent.ok("apply_change",json!({"document":"studio","key":"mixed","base":0,"label":"Перенос и удаление","operations":[
        {"op":"reparent","id":"a","parent":"posters","x":83,"y":12},
        {"op":"delete","id":"b"}
    ]}));
    let posters = agent.ok(
        "get_comments",
        json!({"document":"studio","page":"posters","limit":2}),
    );
    assert_eq!(posters["total"], 5);
    assert_eq!(posters["threads"][0]["position"], json!([83., 17.]));
    assert_eq!(posters["threads"][1]["position"], json!([85., 17.]));
    let sample = agent.ok(
        "get_comments",
        json!({"document":"studio","page":"sample","limit":3}),
    );
    assert_eq!(sample["total"], 2);
    assert_eq!(sample["threads"][0]["id"], original["threads"][1]["id"]);
    assert!(sample["threads"][0]["position"].is_null());
    assert_eq!(sample["threads"][1]["position"], json!([3., 5.]));
    let changed = agent.ok("get_comments", all.clone());
    for (index, thread) in changed["threads"]
        .as_array()
        .expect("all")
        .iter()
        .enumerate()
    {
        let single = agent.ok("get_thread", json!({"link":thread["link"]}));
        assert_eq!(thread["link"], original["threads"][index]["link"]);
        assert_eq!(thread["position"], single["position"]);
        assert_eq!(thread["page"], single["page"]);
    }
    agent.ok(
        "undo_change",
        json!({"document":"studio","key":"restore","base":1,"revision":1}),
    );
    assert_eq!(
        agent.ok("get_comments", all)["threads"],
        original["threads"]
    );
}

#[test]
fn guarded_reads_reject_mixed_geometry_keep_comment_updates_and_check_the_requested_version() {
    let dir = tempfile::tempdir().expect("profile");
    let mut viewer = Peer::start(dir.path(), "viewer");
    let mut agent = Peer::start(dir.path(), "agent");
    viewer.initialize();
    agent.initialize();
    let first = viewer.ok(
        "get_context",
        json!({"document":"studio","page":"sample","limit":1}),
    );
    let mut rest = json!({"document":"studio","page":"sample","offset":first["next_offset"],"revision":first["revision"]});
    let mut preview =
        json!({"document":"studio","page":"sample","layer":"a","revision":first["revision"]});
    let version = agent.ok(
        "save_version",
        json!({"document":"studio","key":"preview","base":0,"name":"До правки"}),
    );
    agent.ok("add_comment",json!({"document":"studio","key":"note","anchor":{"type":"layer","id":"a","dx":2,"dy":2},"text":"Поменяй цвет"}));
    let before = viewer.ok("get_context", rest.clone());
    assert_eq!(before["layers"][0]["id"], "a");
    let png = viewer.call("get_image", preview.clone());
    assert_eq!(png["content"][0]["mimeType"], "image/png", "{png}");
    agent.ok(
        "apply_change",
        json!({"document":"studio","key":"update","base":0,"label":"Новый цвет","operations":[
            {"op":"set","id":"a","fields":{"fill":"#904020"}}
        ]}),
    );
    for (name, args) in [("get_context", &mut rest), ("get_image", &mut preview)] {
        let stale = viewer.call(name, args.clone());
        assert_eq!(stale["isError"], true, "{stale}");
        assert!(
            stale["content"][0]["text"]
                .as_str()
                .expect("error")
                .contains("revision"),
            "{stale}"
        );
        args["version"] = version["sequence"].clone();
    }
    assert_eq!(
        viewer.ok("get_context", rest.clone())["layers"],
        before["layers"]
    );
    assert_eq!(viewer.call("get_image", preview.clone()), png);
    for (name, mut args) in [("get_context", rest), ("get_image", preview)] {
        args["revision"] = json!(1);
        assert_eq!(viewer.call(name, args.clone())["isError"], true);
        args.as_object_mut().expect("args").remove("version");
        let current = viewer.call(name, args);
        assert_ne!(current["isError"], true, "{current}");
        assert_ne!(current, png);
    }
}

#[test]
fn an_agent_can_tell_ancestor_locks_and_hidden_layers_from_clipped_paint() {
    let dir = tempfile::tempdir().expect("profile");
    let mut peer = Peer::start(dir.path(), "agent");
    peer.initialize();
    let ids = json!({"document":"studio","layer_ids":["a","b"]});
    let original = peer.ok("get_context", ids.clone());
    peer.ok(
        "apply_change",
        json!({"document":"studio","key":"clip","base":0,"label":"Частично за доской","operations":[
            {"op":"set","id":"a","fields":{"x":600}},
            {"op":"set","id":"b","fields":{"hidden":true}},
            {"op":"set","id":"board","fields":{"locked":true}}
        ]}),
    );
    for summary in [false, true] {
        let mut read = ids.clone();
        read["summary"] = json!(summary);
        let rows = peer.ok("get_context", read);
        let a = &rows["layers"][0];
        let b = &rows["layers"][1];
        assert_eq!(a["locked"], false);
        assert_eq!(a["effective_locked"], true);
        assert_eq!(a["effective_hidden"], false);
        assert_eq!(
            a["visible_bounds"],
            json!({"x":600.0,"y":90.0,"width":40.0,"height":180.0})
        );
        assert_eq!(b["effective_hidden"], true);
        assert_eq!(b.get("visible_bounds"), Some(&Value::Null));
    }
    peer.ok(
        "undo_change",
        json!({"document":"studio","key":"unlock","base":1,"revision":1}),
    );
    peer.ok(
        "apply_change",
        json!({"document":"studio","key":"outside","base":2,"label":"За доской","operations":[
            {"op":"set","id":"a","fields":{"x":700}}
        ]}),
    );
    let off = peer.ok("get_context", ids.clone());
    assert_eq!(off["layers"][0]["effective_hidden"], false);
    assert_eq!(off["layers"][0].get("visible_bounds"), Some(&Value::Null));
    peer.ok(
        "apply_change",
        json!({"document":"studio","key":"hide","base":3,"label":"Скрыть доску","operations":[
            {"op":"set","id":"board","fields":{"hidden":true}}
        ]}),
    );
    let hidden = peer.ok("get_context", ids);
    let child = &hidden["layers"][1];
    assert_eq!(child["hidden"], false);
    assert_eq!(child["effective_hidden"], true);
    assert_eq!(child.get("visible_bounds"), Some(&Value::Null));
    assert_eq!(child["effective_locked"], false);
    let at_original=peer.ok("get_context",json!({"document":"studio","within":"board","bounds":original["layers"][1]["world_bounds"]}));
    assert_eq!(at_original["total"], 0);
}

#[test]
fn export_presets_round_trip_without_changing_canvas_pixels_or_losing_undo() {
    let dir = tempfile::tempdir().expect("profile");
    let mut agent = Peer::start(dir.path(), "agent");
    let mut reader = Peer::start(dir.path(), "viewer");
    reader.initialize();
    agent.initialize();
    let image = json!({"document":"studio","page":"sample","layer":"a"});
    let png = reader.call("get_image", image.clone());
    assert_eq!(png["content"][0]["mimeType"], "image/png");
    let context = json!({"document":"studio","layer_ids":["a","board"]});
    let before = reader.ok("get_context", context.clone());
    let presets = json!([
        {"format":"png","size":{"scale":2.0},"suffix":"@2x"},
        {"format":"jpeg","size":{"width":320},"quality":88},
        {"format":"webp","size":{"exact":[500,275]},"suffix":"-web"},
        {"format":"svg","size":{"scale":1.0}}
    ]);
    let change = json!({"document":"studio","base":0,"key":"export","label":"Добавить варианты экспорта","operations":[
        {"op":"set","id":"a","fields":{"exports":presets}},
        {"op":"set","id":"board","fields":{"exports":[{"format":"pdf"}]}}
    ]});
    let mut bad = change.clone();
    bad["key"] = json!("unsafe");
    bad["operations"][1]["fields"]["exports"][0]["suffix"] = json!("sub/page");
    assert_eq!(agent.call("apply_change", bad)["isError"], true);
    assert_eq!(reader.ok("get_context", context.clone()), before);
    assert_eq!(agent.ok("apply_change", change)["revision"], 1);
    let after = reader.ok("get_context", context.clone());
    assert_eq!(after["layers"][0]["exports"], presets);
    assert_eq!(
        after["layers"][1]["exports"],
        json!([{"format":"pdf","size":{"scale":1.0}}])
    );
    assert_eq!(reader.call("get_image", image), png);
    agent.ok(
        "undo_change",
        json!({"document":"studio","key":"revert","base":1,"revision":1}),
    );
    assert_eq!(
        reader.ok("get_context", context)["layers"],
        before["layers"]
    );
}

#[test]
fn the_agent_can_change_three_sides_and_undo_without_accepting_invalid_paints() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let dir = tempfile::tempdir().expect("profile");
    let mut agent = Peer::start(dir.path(), "agent");
    let mut viewer = Peer::start(dir.path(), "viewer");
    agent.initialize();
    viewer.initialize();
    let target = json!({"document":"studio","page":"sample","layer_ids":["a"]});
    let image = json!({"document":"studio","page":"sample","layer":"a"});
    let original = viewer.ok("get_context", target.clone());
    let before = viewer.call("get_image", image.clone());
    let stroke = json!({"color":"#202024","width":0,"sides":{"right":3,"bottom":6,"left":3},
        "alignment":"inner","gradient":{"type":"linear","start":[0,0],"end":[1,0],
        "stops":[{"offset":0,"color":"#0033FF"},{"offset":1,"color":"#FF9900"}]}});
    let fields = json!({"fill":"#FFFFFF","radius":0,"stroke":stroke});
    let request = |key: &str, values: &Value| {
        json!({"document":"studio","base":0,"key":key,"label":"Градиент по сторонам",
               "operations":[{"op":"set","id":"a","fields":values}]})
    };
    for (key, name, invalid) in [
        ("width", "sides", json!({"right":3,"bottom":-6,"left":3})),
        (
            "both",
            "image",
            json!({"asset":"photo","keep_aspect_ratio":true}),
        ),
        ("glyph", "glyphs", json!(true)),
    ] {
        let mut bad = fields.clone();
        bad["stroke"][name] = invalid;
        assert_eq!(
            agent.call("apply_change", request(key, &bad))["isError"],
            true
        );
    }
    assert_eq!(viewer.ok("get_context", target.clone()), original);
    agent.ok("apply_change", request("sides", &fields));
    let context = viewer.ok("get_context", target.clone());
    let line = &context["layers"][0]["stroke"];
    assert_eq!(line["width"], 0.);
    assert_eq!(line["sides"]["bottom"], 6.);
    assert_eq!(line["gradient"]["stops"][1]["color"], "#FF9900");
    let response = viewer.call("get_image", image.clone());
    let bytes = STANDARD
        .decode(response["content"][0]["data"].as_str().expect("image"))
        .expect("PNG");
    let bitmap = resvg::tiny_skia::Pixmap::decode_png(&bytes).expect("bitmap");
    let sample = |x, y| bitmap.pixel(x, y).expect("visible pixel");
    let mid_x = bitmap.width() / 2;
    let mid_y = bitmap.height() / 2;
    let white = sample(mid_x, mid_y);
    assert_eq!(white.red(), 255);
    assert_eq!(sample(mid_x, 1), white);
    assert_eq!(sample(mid_x, bitmap.height() - 7), white);
    assert_ne!(sample(mid_x, bitmap.height() - 6), white);
    assert!(sample(1, mid_y).blue() > 240);
    assert!(sample(bitmap.width() - 2, mid_y).red() > 240);
    agent.ok(
        "undo_change",
        json!({"document":"studio","base":1,"revision":1,"key":"undo-sides"}),
    );
    assert_eq!(viewer.call("get_image", image), before);
    assert_eq!(
        viewer.ok("get_context", target)["layers"],
        original["layers"]
    );
}
