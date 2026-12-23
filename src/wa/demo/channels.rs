//! The channels of the offline account: posts that come while one is read, older ones, and one to find.

use std::path::Path;
use std::sync::Arc;

use anyhow::Result;

use super::seed::{ChatScript, ME};
use super::{Demo, media};
use crate::model::*;
use crate::store::NewMessage;
use crate::wa::live::channel_code;
use crate::wa::{Command, Event};

impl Demo {
    /// Does what a command asks for when it is about a channel, and gives every other one back.
    pub(super) fn handle_channel(self: &Arc<Self>, command: Command) -> Result<Option<Command>> {
        let is = |jid: &str| ChatKind::of(jid) == ChatKind::Channel;
        match command {
            Command::FindChannel(query) => self.later(0.7, move |demo| {
                let found = Ok(demo.find_channel(&query)?);
                demo.events.emit(Event::ChannelFound { query, found });
                Ok(())
            }),
            Command::FollowChannel(channel) => self.later(0.5, move |demo| {
                let Some(script) = demo.script.channels().find(|c| c.jid == channel) else { return Ok(()) };
                demo.store.follow(&script.facts(), None)?;
                demo.file_posts(script, "", false)?;
                if let Some(name) = script.option("avatar") {
                    let path = media::place(&demo.dir, "avatar", &format!("avatar/{name}.jpg"), &format!("{name}.jpg"))?;
                    demo.store.set_avatar(&channel, Some(&path.to_string_lossy()), Some(name))?;
                }
                demo.events.emit(Event::Chats);
                demo.events.emit(Event::OpenChat(channel));
                Ok(())
            }),
            Command::UnfollowChannel(channel) => {
                // Pictures and files stay in the temporary folder, where other chats may use the same.
                self.store.unfollow(&channel)?;
                self.changed(&channel);
            }
            Command::Open(channel) if is(&channel) => {
                self.state.lock().open = channel.clone();
                if !self.mode.still {
                    self.later(6., move |demo| demo.go_on(&channel));
                }
            }
            Command::Older(channel) if is(&channel) => self.later(1., move |demo| {
                let script = demo.script.channels().find(|c| c.jid == channel);
                let found = script.map(|s| demo.file_posts(s, "old", false)).transpose()?.is_some_and(|n| n > 0);
                demo.events.emit(Event::Older { chat: channel, found });
                Ok(())
            }),
            Command::React { chat, id, emoji } if is(&chat) => {
                self.store.react_to_post(&chat, &id, ME, &emoji, now())?;
                self.changed(&chat);
            }
            Command::Vote { chat, id, options } if is(&chat) => {
                self.store.vote_on_post(&chat, &id, ME, &options, now())?;
                self.changed(&chat);
            }
            other => return Ok(Some(other)),
        }
        Ok(None)
    }

    /// A link to one of my channels leads there, and any other to the one that I do not follow yet.
    fn find_channel(&self, query: &str) -> Result<Option<FoundChannel>> {
        let Some(code) = channel_code(query) else { return Ok(None) };
        let named = self.script.channels().find(|c| c.option("link") == Some(&code));
        let Some(script) = named.or_else(|| self.script.channels().find(|c| c.is_found())) else { return Ok(None) };
        let picture = script.option("avatar").and_then(|name| media::bytes(&format!("avatar/{name}.jpg"))).map(Arc::new);
        Ok(Some(FoundChannel { facts: script.facts(), picture, followed: self.store.follows(&script.jid)? }))
    }

    /// Files the posts with this flag; says how many were not there before.
    fn file_posts(&self, script: &ChatScript, flag: &str, live: bool) -> Result<usize> {
        let mut posts = posts(script, flag, &self.dir)?;
        if live {
            posts.iter_mut().for_each(|(m, _)| m.ts = now());
        }
        let (fresh, _) = self.store.file_posts(&script.jid, &posts, live)?;
        if !fresh.is_empty() {
            self.changed(&script.jid);
        }
        if live {
            for id in &fresh {
                self.events.emit(Event::Arrived { chat: script.jid.clone(), id: id.clone(), mentions_me: false });
            }
        }
        Ok(fresh.len())
    }

    /// Somebody posts while the channel is on screen, and others go on liking what was there.
    fn go_on(self: &Arc<Self>, channel: &str) -> Result<()> {
        let there = self.state.lock().open == channel;
        let Some(script) = self.script.channels().find(|c| c.jid == channel).filter(|_| there) else { return Ok(()) };
        for m in self.store.page_before(channel, None, 3)? {
            let more = 1 + m.ts as u64 % 4;
            self.store.update_detail(channel, &m.id, |d| {
                let Some(post) = &mut d.post else { return };
                post.reactions.iter_mut().take(1).for_each(|r| r.1 += more);
                post.views = post.views.map(|v| v + 9 * more);
            })?;
        }
        self.changed(channel);
        self.file_posts(script, "next", true).map(|_| ())
    }
}

fn posts(script: &ChatScript, flag: &str, dir: &Path) -> Result<Vec<(NewMessage, bool)>> {
    Ok(script.posts(flag, dir)?.into_iter().map(|m| (m, false)).collect())
}
