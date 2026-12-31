use eframe::egui::{self, Context, Pos2, Vec2, ViewportCommand};
use etch_core::{protocol::Snapshot, scene::Camera};
use std::{
    sync::mpsc::Sender,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const ATTEMPTS: usize = 6;
const PERIOD: Duration = Duration::from_secs(10);

/// Input enters through the same hit testing as the live window. Wait two
/// more UI passes after the click before reporting a confirmed selection.
const SELECT: usize = 1;
const SWITCH: usize = 6;

#[derive(Default)]
struct Click {
    target: Option<(String, Pos2)>,
    sent: Option<Instant>,
    confirmed: Option<Instant>,
}

impl Click {
    fn remember(&mut self, id: &str, pos: Pos2) {
        self.target.get_or_insert_with(|| (id.to_owned(), pos));
    }

    fn send(&mut self, input: &mut egui::RawInput) {
        let Some((_, pos)) = self.target else { return };
        if self.sent.is_some() {
            return;
        }
        self.sent = Some(Instant::now());
        input.events.push(egui::Event::PointerMoved(pos));
        for pressed in [true, false] {
            input.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
    }

    fn confirm(&mut self, id: Option<&str>, when: Instant) {
        if self.sent.is_some()
            && self
                .target
                .as_ref()
                .is_some_and(|(key, _)| Some(key.as_str()) == id)
        {
            self.confirmed = Some(when);
        }
    }

    fn print(&self, name: &str, start: Instant) -> Result<(), String> {
        if let Some(sent) = self.sent {
            let confirmed = self
                .confirmed
                .ok_or_else(|| format!("{name} click did not reach its target"))?;
            println!(
                "{name}_ui_ms={:.2} {name}_input_ms={:.2}",
                ms(confirmed - start),
                ms(confirmed - sent)
            );
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub enum Measurement {
    Open(Instant),
    Navigation(Instant),
}

pub struct Report {
    start: Instant,
    selection: Click,
    switch: Click,
    runs: Vec<Vec<Duration>>,
    changes: Vec<(u64, u64, u64)>,
    first: Duration,
    next: Duration,
    area: Vec2,
}

impl Report {
    fn new(start: Instant) -> Self {
        Self {
            start,
            selection: Click::default(),
            switch: Click::default(),
            runs: Vec::new(),
            changes: Vec::new(),
            first: Duration::ZERO,
            next: Duration::ZERO,
            area: Vec2::ZERO,
        }
    }

    pub fn print(mut self) -> Result<(), String> {
        println!(
            "first_ui_ms={:.2} next_ui_ms={:.2} viewport={}x{}",
            ms(self.first),
            ms(self.next),
            self.area.x,
            self.area.y
        );
        self.selection.print("selection", self.start)?;
        self.switch.print("switch", self.start)?;
        println!("panels,run,frames,p50_ms,p95_ms,p99_ms,max_ms");
        for (i, samples) in self.runs.iter_mut().enumerate() {
            samples.sort_unstable();
            let [p50, p95, p99, longest] =
                [50, 95, 99, 100].map(|p| ms(samples[(samples.len() * p).div_ceil(100) - 1]));
            println!(
                "{},{},{},{p50:.2},{p95:.2},{p99:.2},{longest:.2}",
                i < ATTEMPTS,
                i % ATTEMPTS,
                samples.len()
            );
        }
        if !self.changes.is_empty() {
            println!("revision,server_to_ui_ms,ui_unix_ms");
            for (revision, age, time) in self.changes {
                println!("{revision},{age},{time}");
            }
        }
        Ok(())
    }
}

fn ms(value: Duration) -> f64 {
    value.as_secs_f64() * 1000.
}

fn camera(area: Vec2, seconds: f32, (x, y): (f32, f32)) -> Camera {
    let zoom = 1. + seconds.min(2.).min(10. - seconds) / 4.;
    let pan = (seconds - 2.).min(8. - seconds).max(0.) * 100.;
    Camera {
        x: pan.mul_add(1.5, x) - area.x / (2. * zoom),
        y: y + pan - area.y / (2. * zoom),
        zoom,
    }
}

pub struct Route {
    pub interact: bool,
    center: Option<(f32, f32)>,
    round: Option<Instant>,
    previous: Instant,
    frames: Vec<Duration>,
    report: Report,
    revision: u64,
    result: Option<Sender<Report>>,
}

impl Route {
    pub fn new(
        mode: Measurement,
        center: (f32, f32),
        revision: u64,
        result: Sender<Report>,
    ) -> Self {
        let (start, center) = match mode {
            Measurement::Open(start) => (start, None),
            Measurement::Navigation(start) => (start, Some(center)),
        };
        Self {
            interact: center.is_none(),
            center,
            round: None,
            previous: start,
            frames: Vec::with_capacity(2400),
            report: Report::new(start),
            revision,
            result: Some(result),
        }
    }

    pub fn layer(&mut self, id: &str, pos: Pos2) {
        if self.interact && self.frames.len() == SELECT {
            self.report.selection.remember(id, pos);
        }
    }

    pub fn page(&mut self, id: &str, pos: Pos2) {
        if self.interact && self.frames.len() == SWITCH {
            self.report.switch.remember(id, pos);
        }
    }

    pub fn input(&mut self, input: &mut egui::RawInput) {
        input.events.clear();
        input.dropped_files.clear();
        input
            .events
            .push(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
        if self.interact {
            match self.frames.len() {
                SELECT => self.report.selection.send(input),
                SWITCH => self.report.switch.send(input),
                _ => (),
            }
        }
    }

    pub fn tick(
        &mut self,
        ctx: &Context,
        snapshot: &Snapshot,
        page: usize,
        selection: &[String],
    ) -> bool {
        if ctx.current_pass_index() == 0 {
            let now = Instant::now();
            let round = self.round.get_or_insert(now);
            if now == *round {
                self.report.first = now - self.report.start;
            } else {
                if self.report.next.is_zero() {
                    self.report.next = now - self.report.start;
                }
                self.frames.push(now - self.previous);
            }
            self.previous = now;
            if self.frames.len() == SELECT + 3 {
                self.report
                    .selection
                    .confirm(selection.first().map(String::as_str), now);
            }
            if self.frames.len() == SWITCH + 3 && selection.is_empty() {
                self.report
                    .switch
                    .confirm(Some(&snapshot.document.pages[page].id), now);
            }
            if self.center.is_some() && now.duration_since(*round) >= PERIOD {
                self.report.runs.push(std::mem::replace(
                    &mut self.frames,
                    Vec::with_capacity(2400),
                ));
                *round = now;
            }
            self.observe_edits(snapshot);
            if self.result.is_none()
                || self.report.runs.len() == 2 * ATTEMPTS
                || (self.center.is_none() && self.frames.len() >= 30)
            {
                if let Some(result) = self.result.take() {
                    let report = std::mem::replace(&mut self.report, Report::new(now));
                    if result.send(report).is_err() {
                        eprintln!("Etch measurement receiver closed");
                    }
                }
                ctx.send_viewport_cmd(ViewportCommand::Close);
            } else {
                ctx.request_repaint();
            }
        }
        self.report.runs.len() < ATTEMPTS
    }

    fn observe_edits(&mut self, snapshot: &Snapshot) {
        if snapshot.revision == self.revision {
            return;
        }
        if let Ok(time) = SystemTime::now().duration_since(UNIX_EPOCH)
            && let Ok(now) = u64::try_from(time.as_millis())
        {
            for change in snapshot
                .history
                .iter()
                .rev()
                .take_while(|c| c.revision > self.revision)
            {
                self.report.changes.push((
                    change.revision,
                    now.saturating_sub(change.timestamp_ms),
                    now,
                ));
            }
        }
        self.revision = snapshot.revision;
    }

    pub fn position(&mut self, area: Vec2) -> Option<Camera> {
        if self.report.runs.is_empty() {
            self.report.area = area;
        }
        let seconds = self.round.map_or(0., |start| {
            self.previous.duration_since(start).as_secs_f32()
        });
        Some(camera(area, seconds, self.center?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::vec2;

    #[test]
    fn route_matches_the_reference_viewboxes_with_and_without_chrome() {
        let area = vec2(964., 1000.);
        let camera = |area, seconds| super::camera(area, seconds, (4160., 2560.));
        let first = camera(area, 0.);
        assert_eq!(
            first,
            Camera {
                x: 3678.,
                y: 2060.,
                zoom: 1.
            }
        );
        assert_eq!(camera(area, 10.), first);
        let middle = camera(area, 5.);
        assert!((middle.x - 4288.667).abs() < 0.001);
        assert!((middle.y - 2526.667).abs() < 0.001);
        assert_eq!(middle.zoom, 1.5);
        assert_eq!(
            camera(vec2(1600., 1000.), 0.),
            Camera {
                x: 3360.,
                y: 2060.,
                zoom: 1.
            }
        );
    }
}
