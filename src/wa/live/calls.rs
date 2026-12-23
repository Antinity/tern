//! Calls: placing and answering them, and everything that happens until they are over.
//!
//! There is one call at a time here. A second one is neither shown nor declined: it goes on ringing on the
//! phone, where it can still be answered, and a line says so.
//!
//! What a stanza or a media event means is decided by [`Running`], which knows nothing of the network; the
//! worker carries out what follows from it.

use std::time::Instant;

use whatsapp_rust::bytes::Bytes;
use whatsapp_rust::types::call::{CallAction, IncomingCall};
use whatsapp_rust::voip::{
    AudioCodec, AudioFormat, CallEvent, CallHandle, EncodedAudioFrame, GroupCallUpdate, TimedVideoFrame, VideoFrame,
    VideoState, VideoUpgradeToken,
};
use whatsapp_rust::wacore::voip_control::MediaCloseReason;
use whatsapp_rust::wacore::voip_control::signaling_plan::peer_selected_codec_from_offer;

use super::*;
use crate::call::audio::{Line, Opus, Ports};
use crate::call::video::{self, Camera, Feed};
use crate::call::{self, Sound};

/// How long a call rings here when the server never says that it ended.
const RING: Duration = Duration::from_secs(60);
/// How long I wait for somebody to answer.
const PATIENCE: Duration = Duration::from_secs(45);
/// An answered call that has no sound by then will not get any.
const CONNECT: Duration = Duration::from_secs(30);
/// How long the window says how a call ended.
const FAREWELL: Duration = Duration::from_millis(2500);

const ALREADY: &str = "You are already in a call. End it before you start another one.";
const VOICE_ONLY: &str = "Group calls have no pictures in Tern yet. This one is a voice call.";

/// Why a call is over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    HungUp,
    Missed,
    Declined,
    Busy,
    NoAnswer,
    AnsweredElsewhere,
    DeclinedElsewhere,
    Lost,
    Failed,
}

impl End {
    pub fn text(self) -> &'static str {
        match self {
            End::HungUp => "Call ended",
            End::Missed => "Missed call",
            End::Declined => "Call declined",
            End::Busy => "On another call",
            End::NoAnswer => "No answer",
            End::AnsweredElsewhere => "Answered on another device",
            End::DeclinedElsewhere => "Declined on another device",
            End::Lost => "The connection was lost",
            End::Failed => "The call could not be connected",
        }
    }

    /// What the reason in the other side's `<terminate>` means, given how far the call had come.
    fn of(reason: Option<&str>, incoming: bool, answered: bool) -> Self {
        match reason {
            Some("accepted_elsewhere") => End::AnsweredElsewhere,
            Some("rejected_elsewhere") => End::DeclinedElsewhere,
            _ if answered => End::HungUp,
            _ if incoming => End::Missed,
            _ => End::NoAnswer,
        }
    }
}

/// The one call there is, and what belongs to it on this computer.
pub struct Running {
    shown: Call,
    entry: CallEntry,
    /// The call's name on the wire; the window's id of a call I make exists before it.
    wire: String,
    /// What rings, until it is answered.
    offer: Option<Arc<IncomingCall>>,
    handle: Option<CallHandle>,
    line: Option<Line>,
    play: Option<async_channel::Sender<Vec<i16>>>,
    /// Decoders for people who send standard Opus, with how loud each was last.
    foreign: HashMap<String, (Opus, f32)>,
    camera: Option<Camera>,
    screen: Option<async_channel::Sender<VideoFrame>>,
    /// Pictures have been agreed on, so my camera only has to join in.
    pictures: bool,
    /// When I last asked for pictures in a voice call, and how often.
    asked: Option<(Instant, u32)>,
    /// Keeps the feed of a call that only watches open.
    idle: Option<async_channel::Sender<TimedVideoFrame>>,
    answered: Option<Instant>,
    media: bool,
    busy: bool,
    tone: Option<Sound>,
}

impl Running {
    fn new(shown: Call, entry: CallEntry, offer: Option<Arc<IncomingCall>>) -> Self {
        Self {
            wire: shown.id.clone(),
            shown,
            entry,
            offer,
            handle: None,
            line: None,
            play: None,
            foreign: HashMap::new(),
            camera: None,
            screen: None,
            pictures: false,
            asked: None,
            idle: None,
            answered: None,
            media: false,
            busy: false,
            tone: None,
        }
    }

    fn is_over(&self) -> bool {
        matches!(self.shown.phase, CallPhase::Ended(_))
    }

    fn is_group(&self) -> bool {
        ChatKind::of(&self.shown.chat) == ChatKind::Group
    }

    /// Lets go of every device and of the network's side.
    fn release(&mut self) {
        (self.offer, self.handle, self.line, self.play, self.tone) = (None, None, None, None, None);
        (self.camera, self.screen, self.idle) = (None, None, None);
        self.foreign.clear();
        call::clear();
    }

    /// The other side does not want pictures.
    fn stay_with_voice(&mut self) {
        (self.camera, self.shown.camera) = (None, false);
        (self.asked, self.pictures) = (None, false);
        call::show_mine(None);
    }

    /// Somebody answered. The call is on once its sound can travel too.
    fn accept(&mut self) {
        if self.answered.is_none() {
            self.answered = Some(Instant::now());
            self.tone = None;
            self.shown.phase = CallPhase::Connecting;
        }
        self.settle();
    }

    /// The relay is there while the other phone still rings, so neither half alone is a call.
    fn settle(&mut self) {
        if self.answered.is_some() && self.media && self.shown.phase == CallPhase::Connecting {
            self.shown.phase = CallPhase::Active { since: chrono::Utc::now().timestamp_millis() };
        }
    }

    /// Takes in a stanza about this call. Returns how it ended, if it did.
    fn signal(&mut self, action: &CallAction) -> Option<End> {
        let calling = matches!(self.shown.phase, CallPhase::Calling { .. });
        match action {
            CallAction::PreAccept { .. } if calling => {
                self.shown.phase = CallPhase::Calling { rings: true };
                None
            }
            // One member answering or declining a group's call speaks only for that member.
            CallAction::Accept { .. } if calling && !self.is_group() => {
                self.accept();
                None
            }
            // `busy` and `enc` come from one device; the others go on ringing.
            CallAction::Reject { reason, .. } if matches!(reason.as_deref(), Some("busy" | "enc")) => {
                self.busy |= reason.as_deref() == Some("busy");
                None
            }
            CallAction::Reject { .. } if !self.is_group() => {
                Some(if self.offer.is_some() { End::DeclinedElsewhere } else { End::Declined })
            }
            CallAction::Terminate { reason, .. } => {
                Some(End::of(reason.as_deref(), self.shown.incoming, self.answered.is_some()))
            }
            _ => None,
        }
    }

    /// Takes in what the engine says about sound and pictures. Returns how the call ended, if it did.
    fn event(&mut self, event: &CallEvent, me: &[String]) -> Option<End> {
        match event {
            CallEvent::RelayAllocated => {
                self.media = true;
                self.settle();
            }
            CallEvent::MediaConnected => {
                self.media = true;
                self.accept();
            }
            CallEvent::GroupUpdated(update) => self.roster(update, me),
            CallEvent::PeerMuteChanged { muted, .. } if !self.is_group() => self.shown.peer_muted = *muted,
            CallEvent::PeerVideoStateChanged { state, .. } if !self.is_group() => {
                self.shown.peer_camera = !state.is_inactive_for_call_mode() && *state != VideoState::Paused;
                self.pictures |= matches!(state, VideoState::Enabled | VideoState::UpgradeAccept);
                if !self.shown.peer_camera {
                    call::show_theirs(None);
                }
                if matches!(state, VideoState::UpgradeReject | VideoState::UpgradeRejectByTimeout) {
                    self.stay_with_voice();
                }
            }
            CallEvent::VideoKeyframeNeeded => {
                if let Some(camera) = &self.camera {
                    camera.whole_picture();
                }
            }
            CallEvent::ForeignAudio(packet) => self.play_foreign(String::new(), packet),
            CallEvent::ForeignGroupAudio(frame) => {
                let who = frame.device.as_ref().or(frame.sender.as_ref()).map(ToString::to_string).unwrap_or_default();
                self.play_foreign(who, &frame.data);
            }
            CallEvent::AudioReceptionStalled { .. } => {
                if let CallPhase::Active { since } = self.shown.phase {
                    self.shown.phase = CallPhase::Reconnecting { since };
                }
            }
            CallEvent::RelayAllocateFailed(_) | CallEvent::RelayAllocateTimedOut | CallEvent::MediaSetupFailed(_) => {
                return Some(End::Failed);
            }
            CallEvent::RelayReconnectTimedOut => return Some(End::Lost),
            _ => {}
        }
        None
    }

    /// A group's call begins when somebody but me is on it.
    fn roster(&mut self, update: &GroupCallUpdate, me: &[String]) {
        let others = update.participants.iter().filter(|p| p.is_connected()).any(|p| {
            let mine = |jid: &Jid| me.iter().any(|m| user_of(m) == user_of(&jid.to_string()));
            !mine(&p.jid) && !p.pn.as_ref().is_some_and(mine)
        });
        if others && matches!(self.shown.phase, CallPhase::Calling { .. }) {
            self.accept();
        }
    }

    /// The engine only speaks WhatsApp's own codec; standard Opus is decoded here. Of several people the
    /// loudest is heard, since their frames cannot follow each other.
    fn play_foreign(&mut self, who: String, packet: &[u8]) {
        let Some(play) = &self.play else { return };
        if !self.foreign.contains_key(&who)
            && let Ok(opus) = Opus::new()
        {
            self.foreign.insert(who.clone(), (opus, 0.));
        }
        let loudest = self.foreign.values().map(|f| f.1).fold(0., f32::max);
        let Some((opus, loud)) = self.foreign.get_mut(&who) else { return };
        let Some(pcm) = opus.decode(packet) else { return };
        let now = pcm.iter().map(|s| s.unsigned_abs() as f32).sum::<f32>() / pcm.len().max(1) as f32;
        // Falls slowly, so that nobody loses their turn between two words.
        *loud = now.max(*loud * 0.9);
        if *loud >= loudest * 0.9 {
            let _ = play.force_send(pcm);
        }
    }
}

/// Lets a call run on standard Opus, for a phone that does not know WhatsApp's own codec.
fn in_opus(ports: Ports) -> Result<(async_channel::Receiver<Bytes>, async_channel::Sender<EncodedAudioFrame>)> {
    let (mut out, mut back) = (Opus::new()?, Opus::new()?);
    let (tx, coded) = async_channel::bounded(4);
    tokio::spawn(async move {
        while let Ok(frame) = ports.heard.recv().await {
            if let Some(packet) = out.encode(&frame)
                && tx.send(Bytes::from(packet)).await.is_err()
            {
                break;
            }
        }
    });
    let (sink, frames) = async_channel::bounded::<EncodedAudioFrame>(16);
    tokio::spawn(async move {
        while let Ok(frame) = frames.recv().await {
            if let Some(pcm) = back.decode(&frame.data).filter(|_| frame.codec == AudioCodec::Opus) {
                let _ = ports.play.force_send(pcm);
            }
        }
    });
    Ok((coded, sink))
}

async fn open_line() -> Result<(Line, Ports)> {
    tokio::task::spawn_blocking(|| Line::open(&call::preferences())).await.say("The sound devices did not start. Try again.")?
}

async fn open_camera() -> Result<(Camera, Feed)> {
    tokio::task::spawn_blocking(|| Camera::open(call::preferences().camera)).await.say("The camera did not start. Try again.")?
}

/// Library errors are for the log. What people read is the outermost sentence.
fn sentence(error: &anyhow::Error) -> String {
    log::info!("a device for a call: {error:#}");
    error.to_string()
}

impl Live {
    // ---- the call as it is ----------------------------------------------------------------

    /// Changes the call if it is still this one and not over, and tells the window when that shows.
    fn with_call<T>(&self, id: &str, change: impl FnOnce(&mut Running) -> T) -> Option<T> {
        let mut state = self.state.lock();
        let running = state.call.as_mut().filter(|r| r.shown.id == id && !r.is_over())?;
        let before = running.shown.clone();
        let out = change(running);
        if running.shown != before {
            self.emit(Out::Call(running.shown.clone()));
        }
        Some(out)
    }

    fn id_of(&self, wire: &str) -> Option<String> {
        self.state.lock().call.as_ref().filter(|r| r.wire == wire).map(|r| r.shown.id.clone())
    }

    /// Makes room for a call. A call that has ended and is only still shown gives way.
    fn take_place(&self, running: Running) -> Result<()> {
        let mut state = self.state.lock();
        if let Some(old) = &state.call {
            if !old.is_over() {
                return Err(anyhow!(ALREADY));
            }
            self.emit(Out::CallGone(old.shown.id.clone()));
        }
        state.call = Some(running);
        Ok(())
    }

    fn call_gone(&self, id: &str) {
        if self.state.lock().call.take_if(|r| r.shown.id == id).is_some() {
            self.emit(Out::CallGone(id.to_owned()));
        }
    }

    /// Ends the call here and says why for a moment. What the other side has to hear is sent by whoever
    /// knows that it does not know yet.
    fn finish(self: &Arc<Self>, id: &str, end: End) {
        let Some((entry, had_sound)) = self.with_call(id, |r| {
            r.entry.missed = r.shown.incoming && end == End::Missed;
            let had_sound = r.line.is_some();
            r.release();
            r.shown.phase = CallPhase::Ended(end.text().to_owned());
            (r.shown.camera, r.shown.peer_camera) = (false, false);
            (r.entry.clone(), had_sound)
        }) else {
            return;
        };
        if had_sound {
            call::over();
        }
        self.keep(self.store.log_call(&entry));
        let (app, id) = (self.clone(), id.to_owned());
        tokio::spawn(async move {
            tokio::time::sleep(FAREWELL).await;
            app.call_gone(&id);
        });
    }

    // ---- what I do ------------------------------------------------------------------------

    pub async fn place_call(self: &Arc<Self>, chat: String, video: bool) -> Result<()> {
        let client = self.client()?;
        let group = match ChatKind::of(&chat) {
            ChatKind::Group => true,
            ChatKind::Direct if chat != self.me() => false,
            _ => return Err(anyhow!("Only people and groups can be called.")),
        };
        let peer = parse_jid(&chat)?;
        if group && video {
            self.emit(Out::Notice(VOICE_ONLY.into()));
        }
        let video = video && !group;
        let id = format!("TERN{:016X}", rand::random::<u64>());
        let entry = CallEntry { id: id.clone(), chat: chat.clone(), ts: now(), video, from_me: true, missed: false };
        let mut shown = Call::incoming(id.clone(), chat.clone(), self.name(&chat), video);
        (shown.incoming, shown.phase, shown.camera) = (false, CallPhase::Calling { rings: false }, video);
        self.take_place(Running::new(shown.clone(), entry.clone(), None))?;

        // Nobody's phone should ring for a call that cannot be spoken in.
        let devices = async {
            let camera = if video { Some(open_camera().await?) } else { None };
            anyhow::Ok((open_line().await?, camera))
        };
        let ((line, ports), camera) = match devices.await {
            Ok(devices) => devices,
            Err(error) => {
                self.state.lock().call.take_if(|r| r.shown.id == id);
                return Err(anyhow!(sentence(&error)));
            }
        };
        self.keep(self.store.log_call(&entry));
        self.emit(Out::Call(shown));
        let screen = video.then(|| self.screen(&id));
        let play = ports.play.clone();
        let (camera, feed) = camera.unzip();
        self.with_call(&id, |r| {
            (r.line, r.play, r.camera, r.screen, r.pictures) = (Some(line), Some(play), camera, screen.clone(), video);
        });

        let voip = client.voip();
        let placed = if group {
            voip.group_call_by_id(&peer).audio(ports.heard, ports.play).start().await
        } else {
            let call = voip.call(&peer).audio(ports.heard, ports.play);
            match (feed, screen) {
                (Some(feed), Some(screen)) => call.video(feed, screen).start().await,
                _ => call.start().await,
            }
        };
        match placed {
            Ok(handle) => {
                let update = handle.group_state().and_then(|g| g.snapshot().cloned());
                self.attach(&id, handle).await;
                if let Some(update) = update {
                    self.on_media(&id, &CallEvent::GroupUpdated(Box::new(update)));
                }
                let (app, wait) = (self.clone(), id);
                tokio::spawn(async move {
                    tokio::time::sleep(PATIENCE).await;
                    let waiting = app.with_call(&wait, |r| matches!(r.shown.phase, CallPhase::Calling { .. }).then_some((r.handle.clone(), r.busy)));
                    if let Some(Some((handle, busy))) = waiting {
                        app.finish(&wait, if busy { End::Busy } else { End::NoAnswer });
                        terminate(handle).await;
                    }
                });
            }
            Err(error) => {
                log::warn!("a call could not be placed: {error}");
                self.finish(&id, End::Failed);
            }
        }
        Ok(())
    }

    pub async fn answer_call(self: &Arc<Self>, id: String, video: bool) -> Result<()> {
        let client = self.client()?;
        // The phase changes at once, so that a second click finds nothing to answer.
        let Some(Some((offer, offered))) = self.with_call(&id, |r| {
            let offer = r.offer.clone().filter(|_| r.shown.phase == CallPhase::Ringing)?;
            r.shown.phase = CallPhase::Connecting;
            Some((offer, r.shown.video && !r.is_group()))
        }) else {
            return Ok(());
        };
        let (line, ports) = match open_line().await {
            Ok(devices) => devices,
            Err(error) => {
                self.with_call(&id, |r| r.shown.phase = CallPhase::Ringing);
                return Err(anyhow!(sentence(&error)));
            }
        };
        let pictures = video && offered;
        let camera = if pictures {
            open_camera().await.inspect_err(|e| self.emit(Out::Notice(format!("{} You are not seen in this call.", sentence(e))))).ok()
        } else {
            None
        };
        let (camera, feed) = camera.unzip();
        let (feed, idle) = feed.map_or_else(watching, |feed| (feed, None));
        let (seen, screen, play) = (camera.is_some(), pictures.then(|| self.screen(&id)), ports.play.clone());
        let still = self.with_call(&id, |r| {
            (r.line, r.play, r.camera, r.screen, r.idle, r.pictures) = (Some(line), Some(play), camera, screen.clone(), idle, pictures);
            (r.shown.camera, r.shown.peer_camera) = (seen, pictures);
            r.entry.missed = false;
            r.entry.clone()
        });
        // The caller may have given up while the devices started.
        let Some(entry) = still else { return Ok(()) };

        let voip = client.voip();
        let call = voip.accept(&offer);
        let call = if peer_selected_codec_from_offer(&offer, AudioFormat::MLOW_16KHZ_60MS) == Some(AudioCodec::Opus) {
            let (source, sink) = in_opus(ports)?;
            call.encoded_audio(AudioFormat::OPUS_16KHZ_60MS, source, sink)
        } else {
            call.audio(ports.heard, ports.play)
        };
        let accepted = match screen {
            Some(screen) => call.video(feed, screen).start().await,
            None => call.start().await,
        };
        match accepted {
            Ok(handle) => {
                self.keep(self.store.log_call(&entry));
                self.with_call(&id, |r| {
                    r.offer = None;
                    r.accept();
                });
                self.attach(&id, handle.clone()).await;
                if pictures && !seen {
                    quietly("the camera was not announced as off", handle.stop_video().await);
                }
            }
            Err(error) => {
                log::warn!("a call could not be answered: {error}");
                self.finish(&id, End::Failed);
            }
        }
        Ok(())
    }

    /// Declines what rings, and hangs up what does not.
    pub async fn end_call(self: &Arc<Self>, id: String) -> Result<()> {
        let Some((offer, handle)) = self.with_call(&id, |r| {
            let ringing = r.shown.phase == CallPhase::Ringing;
            (r.offer.clone().filter(|_| ringing), r.handle.clone())
        }) else {
            self.call_gone(&id);
            return Ok(());
        };
        if let Some(offer) = offer {
            let entry = self.with_call(&id, |r| CallEntry { missed: false, ..r.entry.clone() });
            // I know what I just did: a popup that is declined goes away at once.
            self.call_gone(&id);
            if let Some(entry) = entry {
                self.keep(self.store.log_call(&entry));
            }
            return self.client()?.voip().reject(&offer).await.say("The call could not be declined. It may already have ended.");
        }
        self.finish(&id, End::HungUp);
        terminate(handle).await;
        Ok(())
    }

    pub async fn mute_call(&self, id: String, on: bool) -> Result<()> {
        let handle = self.with_call(&id, |r| {
            r.shown.muted = on;
            if let Some(line) = &r.line {
                line.mute(on);
            }
            r.handle.clone()
        });
        // Before there is a handle the wish is kept, and `attach` passes it on.
        let Some(Some(handle)) = handle else { return Ok(()) };
        if let Err(error) = handle.set_muted(on).await {
            log::info!("muting was not announced: {error}");
            if !on {
                // The library keeps the microphone off when it cannot tell the other side that it is on.
                self.with_call(&id, |r| {
                    r.shown.muted = true;
                    if let Some(line) = &r.line {
                        line.mute(true);
                    }
                });
                return Err(anyhow!("Your microphone could not be turned on again. Try once more in a moment."));
            }
        }
        Ok(())
    }

    pub async fn camera_call(self: &Arc<Self>, id: String, on: bool) -> Result<()> {
        let found = self.with_call(&id, |r| {
            if !on {
                (r.camera, r.shown.camera, r.asked) = (None, false, None);
                call::show_mine(None);
            }
            (r.handle.clone(), r.is_group(), r.camera.is_some())
        });
        let Some((handle, group, running)) = found else { return Ok(()) };
        if group {
            return Err(anyhow!("Group calls have no pictures in Tern yet."));
        }
        let Some(handle) = handle else {
            return if on { Err(anyhow!("The camera can be turned on once the call is connected.")) } else { Ok(()) };
        };
        if !on {
            quietly("the camera was not announced as off", handle.stop_video().await);
            return Ok(());
        }
        if running {
            return Ok(());
        }
        let (camera, feed) = open_camera().await.map_err(|e| anyhow!(sentence(&e)))?;
        let screen = self.screen(&id);
        let joins = self.with_call(&id, |r| {
            (r.camera, r.shown.camera, r.screen) = (Some(camera), true, Some(screen.clone()));
            std::mem::replace(&mut r.pictures, true)
        });
        let sent = match joins {
            Some(true) => handle.resume_video(feed, screen).await,
            Some(false) => handle.start_video(feed, screen).await,
            None => return Ok(()),
        };
        if let Err(error) = sent {
            log::warn!("the camera could not join the call: {error}");
            self.with_call(&id, |r| {
                r.stay_with_voice();
                r.pictures = joins == Some(true);
            });
            return Err(anyhow!("Your camera could not be added to this call. Try again in a moment."));
        }
        if joins == Some(false) {
            self.with_call(&id, |r| r.asked = Some((Instant::now(), 0)));
        }
        Ok(())
    }

    /// Ends a call before the connection it runs on goes away.
    pub async fn abandon_call(self: &Arc<Self>) {
        let found = self.state.lock().call.as_ref().filter(|r| !r.is_over()).map(|r| (r.shown.id.clone(), r.handle.clone()));
        if let Some((id, handle)) = found {
            self.finish(&id, if handle.is_some() { End::HungUp } else { End::Lost });
            let _ = tokio::time::timeout(Duration::from_secs(2), terminate(handle)).await;
            self.call_gone(&id);
        }
    }

    // ---- what the library says ------------------------------------------------------------

    /// Where the other side's pictures go. Asks for a whole one whenever the thread is lost.
    fn screen(self: &Arc<Self>, id: &str) -> async_channel::Sender<VideoFrame> {
        let (app, id) = (Arc::downgrade(self), id.to_owned());
        video::show(move || {
            let handle = app.upgrade().and_then(|app| app.with_call(&id, |r| r.handle.clone())?);
            if let Some(handle) = handle {
                handle.request_peer_keyframe(whatsapp_rust::voip::KeyframeUrgency::Immediate);
            }
        })
    }

    /// Follows a call that the library has taken on.
    async fn attach(self: &Arc<Self>, id: &str, handle: CallHandle) {
        let muted = self.with_call(id, |r| {
            (r.wire, r.handle) = (handle.call_id().to_owned(), Some(handle.clone()));
            r.shown.muted
        });
        let Some(muted) = muted else {
            // Hung up while it was being placed.
            return terminate(Some(handle)).await;
        };
        if muted {
            quietly("muting was not announced", handle.set_muted(true).await);
        }
        if let Some(mut events) = handle.take_events() {
            let (app, id) = (self.clone(), id.to_owned());
            tokio::spawn(async move {
                while let Ok(event) = events.recv().await {
                    app.on_media(&id, &event);
                }
            });
        }
        let (app, id) = (self.clone(), id.to_owned());
        tokio::spawn(async move { app.watch(&id, handle).await });
    }

    /// Notices what no event tells: that sound is back, that pictures have begun, that it is all over.
    async fn watch(self: Arc<Self>, id: &str, handle: CallHandle) {
        let mut heard = 0;
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        loop {
            tokio::select! {
                _ = handle.wait_ended() => break,
                _ = tick.tick() => {}
            }
            let packets = handle.media_stats().rtp_received;
            let more = packets > std::mem::replace(&mut heard, packets);
            self.ask_again(id, &handle).await;
            let end = self.with_call(id, |r| {
                if let CallPhase::Reconnecting { since } = r.shown.phase
                    && more
                {
                    r.shown.phase = CallPhase::Active { since };
                }
                r.shown.peer_camera |= call::theirs().is_some();
                // The answer may have come before the call had its name here.
                if handle.media_connected() {
                    r.media = true;
                    r.accept();
                }
                let late = r.answered.is_some_and(|a| a.elapsed() > CONNECT) && r.shown.phase == CallPhase::Connecting;
                late.then_some(End::Failed)
            });
            match end {
                None => return,
                Some(None) => {}
                Some(Some(end)) => {
                    self.finish(id, end);
                    return terminate(Some(handle)).await;
                }
            }
        }
        // The stanza that says why takes another way here and may be a little slower.
        tokio::time::sleep(Duration::from_millis(400)).await;
        let end = self.with_call(id, |r| match (r.answered.is_some(), r.shown.incoming) {
            (true, _) => End::HungUp,
            (false, true) => End::Missed,
            (false, false) if r.busy => End::Busy,
            (false, false) => End::NoAnswer,
        });
        if let Some(end) = end {
            self.finish(id, end);
        }
    }

    /// The library takes back a wish for pictures after five seconds, which is less than a person needs to
    /// find the button. So it is made again for a while, and then my camera goes off.
    async fn ask_again(&self, id: &str, handle: &CallHandle) {
        let Some((mine, _)) = handle.video_states() else { return };
        let again = self.with_call(id, |r| {
            let (when, times) = r.asked?;
            match mine {
                VideoState::Enabled => r.asked = None,
                VideoState::UpgradeRequest | VideoState::UpgradeRequestV2 if times < 6 => {
                    if when.elapsed() > Duration::from_secs(4) {
                        r.asked = Some((Instant::now(), times + 1));
                        return Some(true);
                    }
                }
                _ if when.elapsed() > Duration::from_secs(4) => {
                    r.stay_with_voice();
                    self.emit(Out::Notice(format!("{} did not turn on video, so your camera is off again.", r.shown.name)));
                }
                _ => {}
            }
            None
        });
        if again.flatten().is_some() {
            quietly("pictures were not asked for again", handle.re_request_video_upgrade().await);
        }
    }

    fn on_media(self: &Arc<Self>, id: &str, event: &CallEvent) {
        let me = {
            let me = self.me.read();
            [me.jid.clone(), me.lid.clone()]
        };
        if let Some(Some(end)) = self.with_call(id, |r| r.event(event, &me)) {
            let handle = self.with_call(id, |r| r.handle.clone()).flatten();
            self.finish(id, end);
            tokio::spawn(terminate(handle));
            return;
        }
        match event {
            CallEvent::PeerVideoStateChanged { state, upgrade_token: Some(token), .. } if state.is_upgrade_request() => {
                self.watch_them(id, *token);
            }
            CallEvent::Closed(reason) if !matches!(reason, MediaCloseReason::Local) => {
                log::info!("the sound of a call closed: {reason:?}");
                let (app, id) = (self.clone(), id.to_owned());
                tokio::spawn(async move {
                    // As in `watch`: a hang-up that is on its way is the better reason.
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    app.finish(&id, End::Lost);
                });
            }
            CallEvent::AudioCodecSwitched { to: AudioCodec::Opus, .. } => {
                // Only a call that is answered can start in Opus; one that is placed cannot change to it.
                let name = self.with_call(id, |r| (!r.shown.incoming).then(|| r.shown.name.clone())).flatten();
                if let Some(name) = name {
                    self.emit(Out::Notice(format!("{name} uses an older version of WhatsApp and may not hear you. Ask them to call you instead.")));
                }
            }
            CallEvent::AudioSilent { dominant_reason, .. } => log::warn!("nothing is heard in a call: {dominant_reason:?}"),
            _ => {}
        }
    }

    /// The other side turned its camera on in a voice call: shows it, and leaves mine off.
    fn watch_them(self: &Arc<Self>, id: &str, token: VideoUpgradeToken) {
        let screen = self.screen(id);
        let (feed, idle) = watching();
        let handle = self.with_call(id, |r| {
            (r.screen, r.pictures, r.idle) = (Some(screen.clone()), true, idle);
            r.handle.clone()
        });
        let Some(Some(handle)) = handle else { return };
        let (app, id) = (self.clone(), id.to_owned());
        tokio::spawn(async move {
            if let Err(error) = handle.accept_video(token, feed, screen).await {
                log::info!("their pictures could not be taken: {error}");
                app.with_call(&id, |r| (r.pictures, r.shown.peer_camera) = (false, false));
            } else if app.with_call(&id, |r| r.camera.is_none()) == Some(true) {
                quietly("the camera was not announced as off", handle.stop_video().await);
            }
        });
    }

    pub fn on_call(self: &Arc<Self>, incoming: &IncomingCall) {
        let wire = incoming.action.call_id();
        if let Some(id) = self.id_of(wire) {
            if let Some(Some(end)) = self.with_call(&id, |r| {
                let end = r.signal(&incoming.action);
                if r.shown.phase == (CallPhase::Calling { rings: true }) && r.tone.is_none() && r.line.is_some() {
                    r.tone = Some(call::ringback());
                }
                end
            }) {
                self.finish(&id, end);
            }
            return;
        }
        let (video, pn, group) = match &incoming.action {
            CallAction::Offer { is_video, caller_pn, group_jid, .. } => (*is_video, caller_pn.as_ref(), group_jid.as_ref()),
            CallAction::Terminate { reason, .. } => return self.settle_elsewhere(wire, End::of(reason.as_deref(), true, false)),
            CallAction::Reject { .. } => return self.settle_elsewhere(wire, End::DeclinedElsewhere),
            _ => return,
        };
        let creator = incoming.action.call_creator();
        self.learn(creator, pn);
        let from = self.canonical(creator);
        if from == self.me() {
            return;
        }
        let chat = group.map(|g| self.canonical(g)).unwrap_or_else(|| from.clone());
        let ts = incoming.timestamp.map_or_else(now, |t| t.as_secs());
        let entry = CallEntry { id: wire.to_owned(), chat: chat.clone(), ts, video, from_me: false, missed: true };
        // Filed as missed until it is answered or declined, so a crash cannot lose it.
        self.keep(self.store.log_call(&entry));
        if incoming.offline || incoming.is_stale_offer() {
            return;
        }
        let known = group.is_some() || self.store.contact(&from).ok().flatten().is_some();
        let name = incoming.notify.clone().filter(|_| !known).unwrap_or_else(|| self.name(&chat));
        let shown = Call::incoming(wire.to_owned(), chat, name, video);
        let running = Running::new(shown.clone(), entry.clone(), Some(Arc::new(incoming.clone())));
        if self.take_place(running).is_err() {
            // Declining here would silence the phone too, where the call can still be taken.
            self.emit(Out::Notice(format!("{} is calling as well. You can answer on your phone.", shown.name)));
            self.state.lock().elsewhere.insert(entry.id.clone(), entry);
            return;
        }
        self.emit(Out::Call(shown));
        let (app, id) = (self.clone(), wire.to_owned());
        tokio::spawn(async move {
            tokio::time::sleep(RING).await;
            if app.with_call(&id, |r| r.shown.phase == CallPhase::Ringing) == Some(true) {
                app.finish(&id, End::Missed);
            }
        });
    }

    /// How a call ended that was never shown here, because another one was going on.
    fn settle_elsewhere(&self, wire: &str, end: End) {
        if let Some(entry) = self.state.lock().elsewhere.remove(wire) {
            self.keep(self.store.log_call(&CallEntry { missed: end == End::Missed, ..entry }));
        }
    }

    /// One of my other devices dealt with a call.
    pub fn call_dealt_with(self: &Arc<Self>, from: &Jid, wire: &str, ts: i64, declined: bool) {
        let end = if declined { End::DeclinedElsewhere } else { End::AnsweredElsewhere };
        match self.id_of(wire) {
            Some(id) => self.finish(&id, end),
            None => {
                self.state.lock().elsewhere.remove(wire);
                let entry = CallEntry { id: wire.to_owned(), chat: self.canonical(from), ts, video: false, from_me: false, missed: false };
                self.keep(self.store.log_call(&entry));
            }
        }
    }

    pub fn call_missed(self: &Arc<Self>, from: &Jid, wire: &str, ts: i64) {
        if let Some(id) = self.id_of(wire) {
            // The library says so of every call that ends before it is answered here.
            if self.with_call(&id, |r| r.shown.phase == CallPhase::Ringing) == Some(true) {
                self.finish(&id, End::Missed);
            }
            return;
        }
        let known = self.state.lock().elsewhere.remove(wire);
        let entry = known.unwrap_or_else(|| CallEntry { id: wire.to_owned(), chat: self.canonical(from), ts, video: false, from_me: false, missed: true });
        self.keep(self.store.log_call(&entry));
    }
}

/// A feed that never shows anything, and what keeps it open.
fn watching() -> (Feed, Option<async_channel::Sender<TimedVideoFrame>>) {
    let (idle, feed) = async_channel::bounded(1);
    (Feed(feed), Some(idle))
}

async fn terminate(handle: Option<CallHandle>) {
    if let Some(handle) = handle {
        let told = handle.terminate().await;
        log::info!("a call was ended: {told:?}");
    }
}

fn quietly<E: std::fmt::Display>(what: &str, result: std::result::Result<(), E>) {
    if let Err(error) = result {
        log::info!("{what}: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::call::FRAME;

    const MAYA: &str = "15550000002@s.whatsapp.net";

    fn running(chat: &str, incoming: bool) -> Running {
        let mut shown = Call::incoming("C".into(), chat.into(), "Maya".into(), false);
        shown.incoming = incoming;
        if !incoming {
            shown.phase = CallPhase::Calling { rings: false };
        }
        let entry = CallEntry { id: "C".into(), chat: chat.into(), ts: 1, video: false, from_me: !incoming, missed: incoming };
        Running::new(shown, entry, None)
    }
    fn creator() -> Jid {
        MAYA.parse().unwrap()
    }
    fn reject(reason: Option<&str>) -> CallAction {
        CallAction::Reject { call_id: "C".into(), call_creator: creator(), reason: reason.map(Into::into) }
    }
    fn accept() -> CallAction {
        CallAction::Accept { call_id: "C".into(), call_creator: creator(), audio: vec![] }
    }

    #[test]
    fn a_call_rings_connects_and_is_on() {
        let mut r = running(MAYA, false);
        // The relay comes first and says nothing about anybody answering.
        assert_eq!(r.event(&CallEvent::RelayAllocated, &[]), None);
        assert_eq!(r.shown.phase, CallPhase::Calling { rings: false });
        r.signal(&CallAction::PreAccept { call_id: "C".into(), call_creator: creator(), audio: vec![] });
        assert_eq!(r.shown.phase, CallPhase::Calling { rings: true });
        r.signal(&accept());
        let CallPhase::Active { since } = r.shown.phase else { panic!("{:?}", r.shown.phase) };
        r.event(&CallEvent::AudioReceptionStalled { silent_for_ms: 3000 }, &[]);
        assert_eq!(r.shown.phase, CallPhase::Reconnecting { since });
        assert_eq!(r.event(&CallEvent::RelayReconnectTimedOut, &[]), Some(End::Lost));
    }

    #[test]
    fn an_answer_waits_for_its_sound() {
        let mut r = running(MAYA, false);
        r.signal(&accept());
        assert_eq!(r.shown.phase, CallPhase::Connecting);
        r.event(&CallEvent::MediaConnected, &[]);
        assert!(matches!(r.shown.phase, CallPhase::Active { .. }));
        // Told twice, the clock does not start again.
        let before = r.shown.phase.clone();
        r.event(&CallEvent::MediaConnected, &[]);
        assert_eq!(r.shown.phase, before);
    }

    #[test]
    fn one_busy_device_does_not_end_the_call() {
        let mut r = running(MAYA, false);
        assert_eq!(r.signal(&reject(Some("busy"))), None);
        assert!(r.busy);
        assert_eq!(r.signal(&reject(None)), Some(End::Declined));
    }

    #[test]
    fn a_member_declining_leaves_the_group_ringing() {
        let mut r = running("1-2@g.us", false);
        assert_eq!(r.signal(&reject(None)), None);
        r.signal(&accept());
        assert_eq!(r.shown.phase, CallPhase::Calling { rings: false });
    }

    #[test]
    fn the_other_side_is_shown_as_it_is() {
        let mut r = running(MAYA, true);
        r.event(&CallEvent::PeerMuteChanged { participant: creator(), muted: true }, &[]);
        assert!(r.shown.peer_muted);
        let state = |state| CallEvent::PeerVideoStateChanged {
            source: creator(),
            call_creator: creator(),
            state,
            orientation: None,
            upgrade_token: None,
        };
        for (s, on) in [(VideoState::Enabled, true), (VideoState::Paused, false), (VideoState::UpgradeRequestV2, true), (VideoState::Stopped, false)] {
            r.event(&state(s), &[]);
            assert_eq!(r.shown.peer_camera, on, "{s:?}");
        }
    }

    #[test]
    fn reasons_become_sentences() {
        let of = |reason, incoming, answered| End::of(reason, incoming, answered);
        assert_eq!(of(Some("accepted_elsewhere"), true, false), End::AnsweredElsewhere);
        assert_eq!(of(Some("rejected_elsewhere"), true, false), End::DeclinedElsewhere);
        assert_eq!(of(None, true, false), End::Missed);
        assert_eq!(of(Some("timeout"), false, false), End::NoAnswer);
        // A conversation that took place was no unanswered call, whatever the reason says.
        assert_eq!(of(Some("timeout"), false, true), End::HungUp);
        for end in [End::HungUp, End::Missed, End::Declined, End::Busy, End::NoAnswer, End::AnsweredElsewhere, End::DeclinedElsewhere, End::Lost, End::Failed] {
            let text = end.text();
            assert!(text.len() <= 32 && text.starts_with(char::is_uppercase) && !text.ends_with('.'), "{text}");
        }
    }

    #[tokio::test]
    async fn opus_travels_both_ways() {
        let (said, heard) = async_channel::unbounded();
        let (play, played) = async_channel::unbounded();
        let (coded, sink) = in_opus(Ports { heard, play }).unwrap();
        for _ in 0..3 {
            said.send((0..FRAME).map(|i| ((i as f32 * 0.2).sin() * 9000.) as i16).collect()).await.unwrap();
            let packet = coded.recv().await.unwrap();
            assert!(!packet.is_empty() && packet.len() < 400);
            let frame = EncodedAudioFrame::builder()
                .format(AudioFormat::OPUS_16KHZ_60MS)
                .codec(AudioCodec::Opus)
                .data(packet)
                .payload_type(120)
                .sequence_number(1)
                .timestamp(0)
                .marker(false)
                .build();
            sink.send(frame).await.unwrap();
            assert_eq!(played.recv().await.unwrap().len(), FRAME);
        }
    }
}
