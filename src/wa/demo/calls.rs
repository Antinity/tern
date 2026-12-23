//! Calls of the offline account: the same steps as real ones, on a clock instead of a network.

use std::path::Path;

use anyhow::Result;
use tokio::time::Instant;

use super::*;
use crate::call::{self, Frame};

const FPS: f32 = 15.;
const FAREWELL: f32 = 2.5;
const ALREADY: &str = "You are already in a call. End it before you start another one.";

/// The call that goes on, with what the ringback needs.
pub struct Running {
    shown: Call,
    sound: Option<call::Sound>,
}

impl Demo {
    /// Pictures of the interface are taken in silence, and so are tests.
    fn is_loud(&self) -> bool {
        !self.mode.still && !cfg!(test)
    }

    fn with_call<T>(&self, id: &str, change: impl FnOnce(&mut Running) -> T) -> Option<T> {
        let mut state = self.state.lock();
        let running = state.call.as_mut().filter(|r| r.shown.id == id && !matches!(r.shown.phase, CallPhase::Ended(_)))?;
        let before = running.shown.clone();
        let out = change(running);
        if running.shown != before {
            self.events.emit(Event::Call(running.shown.clone()));
        }
        Some(out)
    }

    /// Moves a call on after a pause, unless it has ended or gone another way meanwhile.
    fn call_step(self: &Arc<Self>, id: &str, after: f32, step: impl FnOnce(&Arc<Demo>, &mut Running) + Send + 'static) {
        let id = id.to_owned();
        self.later(after, move |demo| {
            demo.with_call(&id, |r| step(demo, r));
            Ok(())
        });
    }

    fn begin(&self, shown: Call) -> bool {
        let mut state = self.state.lock();
        if let Some(old) = &state.call {
            if !matches!(old.shown.phase, CallPhase::Ended(_)) {
                return false;
            }
            self.events.emit(Event::CallGone(old.shown.id.clone()));
        }
        self.events.emit(Event::Call(shown.clone()));
        state.call = Some(Running { shown, sound: None });
        true
    }

    /// Somebody calls a few seconds after the start.
    pub fn ring(self: &Arc<Self>, video: bool) {
        let Some(noor) = self.script.people.get("noor") else { return };
        let shown = Call::incoming(CALLER.into(), noor.jid.clone(), noor.name.clone(), video);
        self.later(6., move |demo| {
            if demo.begin(shown) {
                demo.later(30., |demo| {
                    let rings = demo.with_call(CALLER, |r| r.shown.phase == CallPhase::Ringing);
                    if rings == Some(true) { demo.finish(CALLER, "Missed call", true) } else { Ok(()) }
                });
            }
            Ok(())
        });
    }

    pub fn place_call(self: &Arc<Self>, chat: String, video: bool) -> Result<()> {
        let id = format!("DEMO{:016X}", number());
        let mut shown = Call::incoming(id.clone(), chat.clone(), self.store.name_of(&chat), video);
        if let Some(chat) = self.store.chat(ME, &chat)? {
            shown.name = chat.name;
        }
        (shown.incoming, shown.phase, shown.camera) = (false, CallPhase::Calling { rings: false }, video);
        if !self.begin(shown) {
            self.events.emit(Event::Error(ALREADY.into()));
            return Ok(());
        }
        if video {
            self.show_me(&id);
        }
        self.call_step(&id, 1., |demo, r| {
            r.shown.phase = CallPhase::Calling { rings: true };
            r.sound = demo.is_loud().then(call::ringback);
        });
        let connected = id.clone();
        self.later(4., move |demo| {
            demo.connect(&connected);
            Ok(())
        });
        Ok(())
    }

    pub fn answer_call(self: &Arc<Self>, id: &str, video: bool) {
        let camera = self.with_call(id, |r| {
            let ringing = r.shown.phase == CallPhase::Ringing;
            r.shown.camera |= ringing && video && r.shown.video;
            ringing.then_some(r.shown.camera)
        });
        let Some(Some(camera)) = camera else { return };
        if camera {
            self.show_me(id);
        }
        self.connect(id);
    }

    fn connect(self: &Arc<Self>, id: &str) {
        self.with_call(id, |r| (r.shown.phase, r.sound) = (CallPhase::Connecting, None));
        self.call_step(id, 0.8, |demo, r| {
            r.shown.phase = CallPhase::Active { since: chrono::Utc::now().timestamp_millis() };
            // A video call that was answered without a camera is a voice call.
            r.shown.peer_camera = r.shown.video && r.shown.camera;
            demo.clone().talk(r.shown.clone());
        });
        if !self.mode.still {
            self.call_step(id, 14., |_, r| r.shown.peer_muted = true);
            self.call_step(id, 21., |_, r| r.shown.peer_muted = false);
        }
    }

    pub fn end_call(self: &Arc<Self>, id: &str) -> Result<()> {
        let ringing = self.with_call(id, |r| r.shown.phase == CallPhase::Ringing);
        match ringing {
            Some(true) => {
                self.finish(id, "Call declined", false)?;
                self.gone(id);
                Ok(())
            }
            Some(false) => self.finish(id, "Call ended", false),
            None => {
                self.gone(id);
                Ok(())
            }
        }
    }

    pub fn mute_call(&self, id: &str, on: bool) {
        self.with_call(id, |r| r.shown.muted = on);
    }

    pub fn camera_call(self: &Arc<Self>, id: &str, on: bool) {
        let changed = self.with_call(id, |r| std::mem::replace(&mut r.shown.camera, on) != on);
        if changed == Some(true) && on {
            self.show_me(id);
            // The other side follows.
            self.call_step(id, 1.5, |demo, r| {
                if r.shown.camera && !r.shown.peer_camera && matches!(r.shown.phase, CallPhase::Active { .. }) {
                    r.shown.peer_camera = true;
                    demo.show_them(r.shown.clone());
                }
            });
        }
    }

    fn gone(&self, id: &str) {
        if self.state.lock().call.take_if(|r| r.shown.id == id).is_some() {
            self.events.emit(Event::CallGone(id.to_owned()));
        }
    }

    /// Ends the call, files it and leaves a line in its chat.
    fn finish(self: &Arc<Self>, id: &str, why: &str, missed: bool) -> Result<()> {
        let Some(call) = self.with_call(id, |r| {
            let before = r.shown.clone();
            r.shown.phase = CallPhase::Ended(why.to_owned());
            (r.shown.camera, r.shown.peer_camera, r.sound) = (false, false, None);
            before
        }) else {
            return Ok(());
        };
        call::clear();
        let what = if call.video { "video call" } else { "voice call" };
        let text = match call.phase {
            CallPhase::Active { since } => {
                if self.is_loud() {
                    call::over();
                }
                let seconds = (chrono::Utc::now().timestamp_millis() - since).max(0) / 1000;
                format!("V{} · {}", &what[1..], if seconds < 60 { format!("{seconds} sec") } else { format!("{} min", seconds / 60) })
            }
            _ if missed => format!("Missed {what}"),
            _ if call.incoming => format!("Declined {what}"),
            _ => format!("Unanswered {what}"),
        };
        let mut m = self.draft(&call.chat, Kind::Call, &text)?;
        (m.from_me, m.status) = (!call.incoming, Delivery::Read);
        if call.incoming {
            m.sender = call.chat.clone();
        }
        let entry = CallEntry { id: m.id.clone(), chat: call.chat.clone(), ts: m.ts, video: call.video, from_me: !call.incoming, missed };
        self.store.insert(&m, false, false)?;
        self.store.log_call(&entry)?;
        self.changed(&call.chat);
        let id = id.to_owned();
        self.later(FAREWELL, move |demo| {
            demo.gone(&id);
            Ok(())
        });
        Ok(())
    }

    // ---- sound and pictures ---------------------------------------------------------------

    /// Levels that rise and fall as when two people take turns.
    fn talk(self: Arc<Self>, call: Call) {
        if call.peer_camera {
            self.show_them(call.clone());
        }
        let still = self.mode.still;
        tokio::spawn(async move {
            let since = Instant::now();
            loop {
                let t = if still { 1.3 } else { since.elapsed().as_secs_f32() };
                let on = self.with_call(&call.id, |r| (r.shown.muted, r.shown.peer_muted));
                let Some((muted, peer_muted)) = on else { return };
                let (mine, theirs) = levels(t);
                call::set_my_level(if muted { 0. } else { mine });
                call::set_their_level(if peer_muted { 0. } else { theirs });
                sleep(seconds(1. / FPS)).await;
            }
        });
    }

    fn show_them(self: &Arc<Self>, call: Call) {
        let person = self.script.people.values().find(|p| p.jid == call.chat);
        let name = person.map(|p| p.avatar.clone()).filter(|a| media::bytes(&format!("photo/{a}.jpg")).is_some());
        // A phone held upright.
        self.film(&call.id, name.unwrap_or_else(|| "owl".into()), (540, 720), |r| r.shown.peer_camera, call::show_theirs);
    }

    fn show_me(self: &Arc<Self>, id: &str) {
        self.film(id, "goat".into(), (640, 360), |r| r.shown.camera, call::show_mine);
    }

    /// Lets a camera wander slowly over a photo for as long as `on` says so.
    fn film(self: &Arc<Self>, id: &str, photo: String, size: (u32, u32), on: fn(&Running) -> bool, show: fn(Option<Frame>)) {
        let (demo, id) = (self.clone(), id.to_owned());
        tokio::spawn(async move {
            let scene = tokio::task::spawn_blocking(move || Scene::load(Path::new(&format!("photo/{photo}.jpg")), size)).await;
            let Ok(Some(scene)) = scene else { return };
            let since = Instant::now();
            while demo.with_call(&id, |r| on(r)) == Some(true) {
                let t = if demo.mode.still { 0. } else { since.elapsed().as_secs_f32() };
                show(Some(scene.at(t)));
                sleep(seconds(1. / FPS)).await;
            }
            show(None);
        });
    }
}

/// Mine and theirs at `t` seconds.
fn levels(t: f32) -> (f32, f32) {
    let voice = |t: f32| (0.55 + 0.25 * (t * 9.1).sin() + 0.2 * (t * 23.7).sin() * (t * 3.3).cos()).clamp(0., 1.);
    // Seven seconds each, with a little of both at the turn.
    let turn = (t * std::f32::consts::TAU / 14.).sin();
    let share = |v: f32| (v * 3. + 0.5).clamp(0.02, 1.);
    (voice(t + 40.) * share(-turn), voice(t) * share(turn))
}

/// A photo a little larger than the picture that is taken of it.
struct Scene {
    size: (usize, usize),
    width: usize,
    room: (usize, usize),
    bgra: Vec<u8>,
}

impl Scene {
    fn load(photo: &Path, size: (u32, u32)) -> Option<Self> {
        let photo = image::load_from_memory(&media::bytes(photo.to_str()?)?).ok()?;
        let (w, h) = (size.0 * 6 / 5, size.1 * 6 / 5);
        let mut large = photo.resize_to_fill(w, h, image::imageops::FilterType::Triangle).to_rgba8();
        for p in large.pixels_mut() {
            p.0.swap(0, 2);
        }
        let room = ((w - size.0) as usize, (h - size.1) as usize);
        Some(Self { size: (size.0 as usize, size.1 as usize), width: w as usize, room, bgra: large.into_raw() })
    }

    fn at(&self, t: f32) -> Frame {
        let place = |room: usize, speed: f32| (room as f32 * (0.5 + 0.5 * (t * speed).sin())) as usize;
        let (x, y) = (place(self.room.0, 0.31), place(self.room.1, 0.23));
        let (w, h) = self.size;
        let mut out = Vec::with_capacity(w * h * 4);
        for row in y..y + h {
            out.extend_from_slice(&self.bgra[(row * self.width + x) * 4..][..w * 4]);
        }
        Frame::new(w as u32, h as u32, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_move_and_stay_in_range() {
        let all: Vec<_> = (0..300).map(|i| levels(i as f32 / 15.)).collect();
        assert!(all.iter().all(|l| (0. ..=1.).contains(&l.0) && (0. ..=1.).contains(&l.1)));
        for side in [|l: &(f32, f32)| l.0, |l: &(f32, f32)| l.1] {
            assert!(all.iter().any(|l| side(l) > 0.7) && all.iter().any(|l| side(l) < 0.05));
        }
    }

    #[test]
    fn the_scene_wanders_within_the_photo() {
        let scene = Scene::load(Path::new("photo/owl.jpg"), (540, 720)).unwrap();
        for t in 0..60 {
            let f = scene.at(t as f32);
            assert_eq!((f.width, f.height, f.bgra.len()), (540, 720, 540 * 720 * 4));
        }
        assert!(scene.at(0.).bgra != scene.at(3.).bgra);
    }
}
