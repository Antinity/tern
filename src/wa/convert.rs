//! Reads WhatsApp's protobuf messages into Tern's own types, and builds outgoing ones.

use whatsapp_rust::prelude::*;

use super::card;
use crate::model::*;

/// What a protobuf message turns out to be.
#[derive(Debug, Clone, PartialEq)]
pub enum Parsed {
    Message(Body),
    Edit { id: String, text: String },
    Revoke { id: String },
    React { id: String, emoji: String },
    Pin { id: String, on: bool },
    Vote { poll: String, creator: Option<String>, payload: Vec<u8>, iv: Vec<u8> },
    Ephemeral(u32),
    /// Key exchange and other traffic people never see.
    Ignore,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Body {
    pub kind: Kind,
    pub text: String,
    pub detail: Detail,
    pub thumb: Option<Vec<u8>>,
}

/// Stands for the name in [`Detail::mentions`] when the person is known only by a hidden id.
pub const HIDDEN: &str = "@lid";

fn s(v: &Option<String>) -> String {
    v.clone().unwrap_or_default()
}

pub fn decode(raw: &[u8]) -> Option<wa::Message> {
    wa::Message::decode(&mut &*raw).ok()
}

pub fn encode(m: &wa::Message) -> Vec<u8> {
    m.encode_to_vec()
}

pub fn parse(message: &wa::Message) -> Parsed {
    let m = message.get_base_message();
    if let Some(p) = m.protocol_message.as_option() {
        use wa::message::protocol_message::Type;
        let id = p.key.as_option().map(|k| s(&k.id)).unwrap_or_default();
        return match p.r#type {
            Some(Type::REVOKE) => Parsed::Revoke { id },
            Some(Type::MESSAGE_EDIT) => match p.edited_message.as_option().map(parse) {
                Some(Parsed::Message(b)) => Parsed::Edit { id, text: b.text },
                _ => Parsed::Ignore,
            },
            Some(Type::EPHEMERAL_SETTING) => Parsed::Ephemeral(p.ephemeral_expiration.unwrap_or(0)),
            _ => Parsed::Ignore,
        };
    }
    if let Some(r) = m.reaction_message.as_option() {
        return Parsed::React { id: r.key.as_option().map(|k| s(&k.id)).unwrap_or_default(), emoji: s(&r.text) };
    }
    if let Some(p) = m.pin_in_chat_message.as_option() {
        use wa::message::pin_in_chat_message::Type;
        let on = p.r#type == Some(Type::PIN_FOR_ALL);
        return Parsed::Pin { id: p.key.as_option().map(|k| s(&k.id)).unwrap_or_default(), on };
    }
    if let Some(v) = m.poll_update_message.as_option() {
        let (Some(key), Some(vote)) = (v.poll_creation_message_key.as_option(), v.vote.as_option()) else {
            return Parsed::Ignore;
        };
        return Parsed::Vote {
            poll: s(&key.id),
            creator: key.participant.clone(),
            payload: vote.enc_payload.clone().unwrap_or_default(),
            iv: vote.enc_iv.clone().unwrap_or_default(),
        };
    }
    match body(m) {
        Some(mut b) => {
            if message.is_view_once() {
                b = Body { kind: Kind::ViewOnce, ..Default::default() };
            }
            context(m, &mut b);
            Parsed::Message(b)
        }
        None if silent(m) => Parsed::Ignore,
        None => Parsed::Message(Body { kind: Kind::Unsupported, ..Default::default() }),
    }
}

/// Traffic that carries nothing to show.
fn silent(m: &wa::Message) -> bool {
    m.sender_key_distribution_message.is_set()
        || m.keep_in_chat_message.is_set()
        || m.enc_reaction_message.is_set()
        || m.message_history_notice.is_set()
        || m.message_history_bundle.is_set()
        || m.placeholder_message.is_set()
        || m.sticker_sync_rmr_message.is_set()
        || m.album_message.is_set()
        || m.group_root_key_share.is_set()
        || *m == wa::Message::default()
        || (m.message_context_info.is_set()
            && *m == {
                let mut only = wa::Message::default();
                only.message_context_info = m.message_context_info.clone();
                only
            })
}

pub(super) fn body(m: &wa::Message) -> Option<Body> {
    let mut b = Body::default();
    if let Some(t) = m.conversation.as_ref().filter(|t| !t.is_empty()) {
        b.text = t.clone();
    } else if let Some(t) = m.extended_text_message.as_option() {
        b.text = s(&t.text);
        if let Some(url) = t.matched_text.as_ref().filter(|_| t.title.is_some() || t.description.is_some()) {
            b.detail.link = Some(Link { url: url.clone(), title: s(&t.title), description: s(&t.description) });
        }
        b.thumb = t.jpeg_thumbnail.clone();
    } else if let Some(i) = m.image_message.as_option() {
        b.kind = Kind::Image;
        b.text = s(&i.caption);
        b.thumb = i.jpeg_thumbnail.clone();
        b.detail.media = Some(Media {
            mime: s(&i.mimetype),
            size: i.file_length.unwrap_or(0),
            width: i.width.unwrap_or(0),
            height: i.height.unwrap_or(0),
            ..Default::default()
        });
    } else if let Some(v) = m.video_message.as_option().or(m.ptv_message.as_option()) {
        b.kind = if v.gif_playback == Some(true) { Kind::Gif } else { Kind::Video };
        b.text = s(&v.caption);
        b.thumb = v.jpeg_thumbnail.clone();
        b.detail.media = Some(Media {
            mime: s(&v.mimetype),
            size: v.file_length.unwrap_or(0),
            width: v.width.unwrap_or(0),
            height: v.height.unwrap_or(0),
            seconds: v.seconds.unwrap_or(0),
            ..Default::default()
        });
    } else if let Some(a) = m.audio_message.as_option() {
        b.kind = if a.ptt == Some(true) { Kind::Voice } else { Kind::Audio };
        b.detail.media = Some(Media {
            mime: s(&a.mimetype),
            size: a.file_length.unwrap_or(0),
            seconds: a.seconds.unwrap_or(0),
            waveform: a.waveform.clone().unwrap_or_default(),
            ..Default::default()
        });
    } else if let Some(d) = m.document_message.as_option() {
        b.kind = Kind::Document;
        b.text = s(&d.caption);
        b.thumb = d.jpeg_thumbnail.clone();
        b.detail.media = Some(Media {
            mime: s(&d.mimetype),
            size: d.file_length.unwrap_or(0),
            pages: d.page_count.unwrap_or(0),
            file_name: d.file_name.clone().or(d.title.clone()).unwrap_or_else(|| "Document".into()),
            ..Default::default()
        });
    } else if let Some(st) = m.sticker_message.as_option() {
        b.kind = Kind::Sticker;
        b.thumb = st.png_thumbnail.clone();
        b.detail.media = Some(Media {
            mime: s(&st.mimetype),
            size: st.file_length.unwrap_or(0),
            width: st.width.unwrap_or(0),
            height: st.height.unwrap_or(0),
            animated: st.is_animated.unwrap_or(false),
            ..Default::default()
        });
    } else if let Some(l) = m.location_message.as_option() {
        b.kind = Kind::Location;
        b.thumb = l.jpeg_thumbnail.clone();
        b.detail.location = Some(Location {
            lat: l.degrees_latitude.unwrap_or(0.),
            lon: l.degrees_longitude.unwrap_or(0.),
            name: s(&l.name),
            address: s(&l.address),
        });
        b.text = s(&l.name);
    } else if let Some(l) = m.live_location_message.as_option() {
        b.kind = Kind::Location;
        b.thumb = l.jpeg_thumbnail.clone();
        b.detail.location = Some(Location {
            lat: l.degrees_latitude.unwrap_or(0.),
            lon: l.degrees_longitude.unwrap_or(0.),
            name: "Live location".into(),
            address: s(&l.caption),
        });
        b.text = "Live location".into();
    } else if let Some(c) = m.contact_message.as_option() {
        b.kind = Kind::Contact;
        b.text = s(&c.display_name);
        b.detail.contacts = vec![card(&s(&c.display_name), &s(&c.vcard))];
    } else if let Some(c) = m.contacts_array_message.as_option() {
        b.kind = Kind::Contact;
        b.text = s(&c.display_name);
        b.detail.contacts = c.contacts.iter().map(|c| card(&s(&c.display_name), &s(&c.vcard))).collect();
    } else if let Some(p) = m
        .poll_creation_message
        .as_option()
        .or(m.poll_creation_message_v2.as_option())
        .or(m.poll_creation_message_v3.as_option())
        .or(m.poll_creation_message_v5.as_option())
    {
        b.kind = Kind::Poll;
        b.text = s(&p.name);
        b.detail.poll = Some(Poll {
            options: p.options.iter().map(|o| s(&o.option_name)).collect(),
            selectable: p.selectable_options_count.unwrap_or(0),
        });
    } else if let Some(e) = m.event_message.as_option() {
        b.kind = Kind::Event;
        b.text = s(&e.name);
        b.detail.event_at = e.start_time;
        b.detail.link = e.description.as_ref().map(|d| Link {
            url: s(&e.join_link),
            title: e.location.as_option().map(|l| s(&l.name)).unwrap_or_default(),
            description: d.clone(),
        });
    } else if let Some(g) = m.group_invite_message.as_option() {
        b.kind = Kind::Invite;
        b.text = s(&g.group_name);
        b.thumb = g.jpeg_thumbnail.clone();
        b.detail.link =
            Some(Link { url: s(&g.invite_code), title: s(&g.group_name), description: s(&g.caption) });
    } else if let Some(p) = m.placeholder_message.as_option() {
        use wa::message::placeholder_message::PlaceholderType;
        if p.r#type != Some(PlaceholderType::MASK_LINKED_DEVICES) {
            return None;
        }
        (b.kind, b.text) = (Kind::Unsupported, card::MASKED.to_owned());
    } else if let Some(card) = card::parse(m) {
        return Some(card);
    } else {
        b.text = card::answered(m)?;
    }
    if b.kind == Kind::Text && b.text.is_empty() {
        return None;
    }
    Some(b)
}

fn context(m: &wa::Message, b: &mut Body) {
    let Some(c) = m.context_info() else { return };
    b.detail.forwarded = c.is_forwarded == Some(true);
    b.detail.ephemeral = c.expiration.unwrap_or(0);
    // Names are filled in later; until then this says which kind of id it is.
    let kind = |j: &String| if j.ends_with("@lid") { HIDDEN.to_owned() } else { String::new() };
    b.detail.mentions = c.mentioned_jid.iter().map(|j| (user_of(j).to_owned(), kind(j))).collect();
    if c.non_jid_mentions.is_some_and(|m| m & ALL != 0) {
        b.detail.mentions.push((user_of(EVERYONE).to_owned(), user_of(EVERYONE).to_owned()));
    }
    if let Some(id) = c.stanza_id.as_ref().filter(|i| !i.is_empty()) {
        let quoted = c.quoted_message.as_option().map(parse);
        let (kind, text) = match quoted {
            Some(Parsed::Message(q)) => (q.kind, q.text),
            _ => (Kind::Text, String::new()),
        };
        b.detail.quote = Some(Quote {
            id: id.clone(),
            sender: c.participant.as_deref().map(bare).unwrap_or_default(),
            kind,
            text,
            ..Default::default()
        });
    }
}

/// The name and first phone number of a vCard.
fn card(name: &str, vcard: &str) -> ContactCard {
    let mut phone = String::new();
    for line in vcard.lines() {
        let Some((key, value)) = line.split_once(':') else { continue };
        if key.contains("TEL") && phone.is_empty() {
            phone = match key.split_once("waid=") {
                Some((_, id)) => format!("+{}", id.chars().take_while(char::is_ascii_digit).collect::<String>()),
                None => value.trim().to_owned(),
            };
        }
    }
    ContactCard { name: name.to_owned(), phone }
}

pub fn vcard(name: &str, phone: &str) -> String {
    let digits: String = phone.chars().filter(char::is_ascii_digit).collect();
    // A line break would let a name add fields of its own.
    let name = name.replace(['\r', '\n'], " ").replace(';', "\\;");
    format!("BEGIN:VCARD\nVERSION:3.0\nN:;{name};;;\nFN:{name}\nTEL;type=CELL;waid={digits}:+{digits}\nEND:VCARD")
}

/// Among the mentions that are not of a person, the one of everybody.
const ALL: u32 = 1;

/// Says whom a message names.
pub fn name_people(c: &mut wa::ContextInfo, people: &[String]) {
    c.mentioned_jid = people.iter().filter(|p| *p != EVERYONE).cloned().collect();
    if people.iter().any(|p| p == EVERYONE) {
        c.non_jid_mentions = Some(ALL);
    }
}

/// Reply and mention context for an outgoing message.
pub fn outgoing_context(quote: Option<(&Message, Option<wa::Message>)>, mentions: &[String], ephemeral: u32) -> Option<wa::ContextInfo> {
    if quote.is_none() && mentions.is_empty() && ephemeral == 0 {
        return None;
    }
    let mut c = wa::ContextInfo::default();
    if let Some((m, raw)) = quote {
        c.stanza_id = Some(m.id.clone());
        c.participant = Some(m.sender.clone());
        let quoted = raw.map(|r| r.prepare_for_quote()).unwrap_or_else(|| Box::new(wa::Message::text(m.text.clone())));
        c.quoted_message = MessageField::from_box(quoted);
        if m.chat == STATUS_CHAT {
            c.remote_jid = Some(STATUS_CHAT.into());
        }
    }
    name_people(&mut c, mentions);
    if ephemeral > 0 {
        c.expiration = Some(ephemeral);
    }
    Some(c)
}

/// Whether the text contains a web address worth a preview.
pub fn first_url(text: &str) -> Option<String> {
    text.split_whitespace()
        .map(|w| w.trim_matches(|c: char| "()<>[]\"'.,!?;".contains(c)))
        .find(|w| (w.starts_with("https://") || w.starts_with("http://")) && w.len() > 10)
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn some(p: Parsed) -> Body {
        match p {
            Parsed::Message(b) => b,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn text_quotes_and_mentions() {
        let original = Message {
            id: "Q".into(),
            chat: "1@s.whatsapp.net".into(),
            sender: "1@s.whatsapp.net".into(),
            sender_name: String::new(),
            from_me: false,
            ts: 0,
            kind: Kind::Text,
            text: "before".into(),
            status: Delivery::Read,
            starred: false,
            pinned: false,
            deleted: false,
            edited: false,
            detail: Detail::default(),
            reactions: vec![],
            votes: vec![],
            has_thumb: false,
        };
        let c = outgoing_context(Some((&original, None)), &["2@s.whatsapp.net".into()], 86_400).unwrap();
        let raw = encode(&wa::Message::text_with_context("hi @2", c));
        let b = some(parse(&decode(&raw).unwrap()));
        assert_eq!(b.text, "hi @2");
        assert_eq!(b.detail.mentions, vec![("2".to_owned(), String::new())]);
        assert_eq!(b.detail.ephemeral, 86_400);
        let q = b.detail.quote.unwrap();
        assert_eq!((q.id.as_str(), q.text.as_str()), ("Q", "before"));
    }

    #[test]
    fn everybody_is_named_with_a_flag_and_not_as_a_person() {
        let c = outgoing_context(None, &[EVERYONE.into(), "2@s.whatsapp.net".into()], 0).unwrap();
        assert_eq!((c.mentioned_jid.as_slice(), c.non_jid_mentions), (["2@s.whatsapp.net".to_owned()].as_slice(), Some(1)));
        let b = some(parse(&wa::Message::text_with_context("@all look, @2", c)));
        assert_eq!(b.detail.mentions, [("2".to_owned(), String::new()), ("all".to_owned(), "all".to_owned())]);
    }

    #[test]
    fn view_once_never_shows_its_content() {
        let mut image = wa::message::ImageMessage::default();
        image.view_once = Some(true);
        image.jpeg_thumbnail = Some(vec![1, 2]);
        let mut m = wa::Message::default();
        m.image_message = MessageField::some(image);
        let b = some(parse(&m));
        assert_eq!((b.kind, b.thumb), (Kind::ViewOnce, None));
    }

    #[test]
    fn key_traffic_is_silent_and_new_kinds_are_not() {
        assert_eq!(parse(&wa::Message::default()), Parsed::Ignore);
        let mut m = wa::Message::default();
        // An empty sub-message compares equal to a missing one, so it needs some content.
        let mut invoice = wa::message::InvoiceMessage::default();
        invoice.note = Some("1".into());
        m.invoice_message = MessageField::some(invoice);
        assert_eq!(some(parse(&m)).kind, Kind::Unsupported);
    }

    #[test]
    fn vcards_cannot_be_injected() {
        let v = vcard("Eve\nTEL:123", "+31 6 1234");
        assert_eq!(v.matches("\nTEL").count(), 1);
        assert_eq!(card("Eve", &v).phone, "+3161234");
    }

    #[test]
    fn finds_links() {
        assert_eq!(first_url("see (https://example.com/a)."), Some("https://example.com/a".into()));
        assert_eq!(first_url("http://"), None);
    }
}
