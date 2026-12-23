//! What businesses send: a text with a title, a picture, small print and buttons.
//!
//! WhatsApp has had four kinds of these one after the other, and all of them are still in use. Here they become
//! one: an ordinary message with a [`Card`]. Answers are numbered in the order in which they are read, so that
//! the one that is pressed can be made from the original message again.

use serde_json::Value;
use wa::message::{
    ButtonsMessage, ButtonsResponseMessage, DocumentMessage, ImageMessage, InteractiveMessage, InteractiveResponseMessage, ListMessage,
    ListResponseMessage, LocationMessage, OrderMessage, ProductMessage, TemplateButtonReplyMessage, VideoMessage, buttons_message,
    buttons_response_message, interactive_message, interactive_response_message, list_message, list_response_message, template_message,
};
use whatsapp_rust::prelude::*;

use super::convert::{self, Body};
use crate::model::*;

/// Stands where a business does not want its message to be read on a computer.
pub const MASKED: &str = "For your security, this message is only shown on your phone.";

/// The label of a button that came without one.
const UNNAMED: &str = "Continue on your phone";

/// A message as Tern shows it, when it is one of these.
pub fn parse(m: &wa::Message) -> Option<Body> {
    let Reader { mut card, text, file, .. } = read(m)?;
    let mut body = file.as_ref().and_then(convert::body).unwrap_or_default();
    body.text = text;
    if body.text.is_empty() {
        // The text is also what the list of chats, a quote and the search go by.
        body.text = if card.title.is_empty() { std::mem::take(&mut card.footer) } else { std::mem::take(&mut card.title) };
    }
    if body.text.is_empty() && file.is_none() {
        return None;
    }
    body.detail.card = (card != Card::default()).then_some(card);
    Some(body)
}

/// The answers of a message by their number: what each is called, and what is sent for it.
pub fn answers(m: &wa::Message) -> Vec<(String, wa::Message)> {
    read(m.get_base_message()).map(|r| r.answers).unwrap_or_default()
}

/// The words of an answer that somebody pressed.
pub fn answered(m: &wa::Message) -> Option<String> {
    let words = if let Some(r) = m.template_button_reply_message.as_option() {
        clean(&r.selected_display_text)
    } else if let Some(r) = m.buttons_response_message.as_option() {
        match &r.response {
            Some(buttons_response_message::Response::SelectedDisplayText(text)) => text.trim().to_owned(),
            _ => String::new(),
        }
    } else if let Some(r) = m.list_response_message.as_option() {
        lines([clean(&r.title), clean(&r.description)])
    } else {
        clean(&m.interactive_response_message.as_option()?.body.as_option()?.text)
    };
    (!words.is_empty()).then_some(words)
}

/// Puts the file above the text of a card where that of every other message is.
pub fn with_file(m: wa::Message) -> wa::Message {
    read(&m).and_then(|r| r.file).unwrap_or(m)
}

fn read(m: &wa::Message) -> Option<Reader> {
    use template_message::Format;
    let mut r = Reader::default();
    let template = m.template_message.as_option().or_else(|| m.highly_structured_message.as_option()?.hydrated_hsm.as_option());
    if let Some(t) = template {
        match (t.hydrated_template.as_option(), &t.format) {
            (Some(t), _) => r.template(t),
            (None, Some(Format::HydratedFourRowTemplate(t))) => r.template(t),
            (None, Some(Format::InteractiveMessageTemplate(t))) => r.interactive(t),
            _ => return None,
        }
    } else if let Some(b) = m.buttons_message.as_option() {
        r.buttons(b);
    } else if let Some(l) = m.list_message.as_option() {
        r.list(l);
    } else if let Some(i) = m.interactive_message.as_option() {
        r.interactive(i);
    } else if let Some(p) = m.product_message.as_option() {
        r.product(p);
    } else {
        r.order(m.order_message.as_option()?);
    }
    Some(r)
}

#[derive(Default)]
struct Reader {
    card: Card,
    text: String,
    /// The picture, video or document above the text, as a message of its own.
    file: Option<wa::Message>,
    answers: Vec<(String, wa::Message)>,
}

/// WhatsApp's types can only be filled in after they have been made.
fn made<T: Default>(fill: impl FnOnce(&mut T)) -> T {
    let mut new = T::default();
    fill(&mut new);
    new
}

fn image(v: &ImageMessage) -> wa::Message {
    made(|m: &mut wa::Message| m.image_message = MessageField::some(v.clone()))
}
fn video(v: &VideoMessage) -> wa::Message {
    made(|m: &mut wa::Message| m.video_message = MessageField::some(v.clone()))
}
fn document(v: &DocumentMessage) -> wa::Message {
    made(|m: &mut wa::Message| m.document_message = MessageField::some(v.clone()))
}

fn clean(text: &Option<String>) -> String {
    text.as_deref().unwrap_or_default().trim().to_owned()
}
fn lines<const N: usize>(parts: [String; N]) -> String {
    parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n")
}
fn money(thousandths: Option<i64>, currency: &Option<String>) -> String {
    thousandths.map(|v| format!("{} {:.2}", clean(currency), v as f64 / 1000.).trim().to_owned()).unwrap_or_default()
}

/// Where a button leads. Those for one-time codes have an address with the code in it.
fn web(url: &str) -> Press {
    let known = ["https://", "http://"].iter().any(|p| url.get(..p.len()).is_some_and(|start| start.eq_ignore_ascii_case(p)));
    match code_in(url) {
        Some(code) => Press::Copy(code),
        None if known => Press::Open(url.to_owned()),
        None => Press::Phone,
    }
}

/// The code in `https://www.whatsapp.com/otp/code/?otp_type=COPY_CODE&code=otp482913`, or in the older
/// `https://www.whatsapp.com/otp/copy/482913`.
fn code_in(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    let rest = rest.strip_prefix("www.").unwrap_or(rest).strip_prefix("whatsapp.com/otp/")?;
    let code = match rest.split_once('?') {
        Some((_, query)) => query.split('&').find_map(|p| p.strip_prefix("code="))?,
        None => rest.trim_end_matches('/').rsplit('/').next()?,
    };
    let code = code.strip_prefix("otp").unwrap_or(code);
    (!code.is_empty() && code.len() <= 32 && code.bytes().all(|b| b.is_ascii_alphanumeric())).then(|| code.to_owned())
}

/// The answer to one of the newest kind.
fn native_answer(name: &str, id: &str, label: &str) -> wa::Message {
    use interactive_response_message::{InteractiveResponseMessage as Answer, NativeFlowResponseMessage, body::Format};
    let flow = made(|f: &mut NativeFlowResponseMessage| {
        f.name = Some(name.to_owned());
        f.params_json = Some(serde_json::json!({ "id": id }).to_string());
        f.version = Some(1);
    });
    let answer = made(|a: &mut InteractiveResponseMessage| {
        a.body = MessageField::some(made(|b: &mut interactive_response_message::Body| {
            b.text = Some(label.to_owned());
            b.format = Some(Format::EXTENSIONS_1);
        }));
        a.interactive_response_message = Some(Answer::NativeFlowResponseMessage(Box::new(flow)));
    });
    made(|m: &mut wa::Message| m.interactive_response_message = MessageField::some(answer))
}

impl Reader {
    fn button(&mut self, label: String, does: Press) {
        let label = if label.is_empty() { UNNAMED.to_owned() } else { label };
        self.card.buttons.push(CardButton { label, does });
    }

    /// Notes an answer and returns its number.
    fn answer(&mut self, label: &str, message: wa::Message) -> usize {
        self.answers.push((label.to_owned(), message));
        self.answers.len() - 1
    }

    fn place(&mut self, l: &LocationMessage) {
        if let (Some(lat), Some(lon)) = (l.degrees_latitude, l.degrees_longitude) {
            self.button("Open map".into(), Press::Open(format!("https://www.openstreetmap.org/?mlat={lat}&mlon={lon}#map=16/{lat}/{lon}")));
        }
    }

    fn template(&mut self, t: &template_message::HydratedFourRowTemplate) {
        use template_message::hydrated_four_row_template::Title;
        use wa::hydrated_template_button::HydratedButton;
        if t.mask_linked_devices == Some(true) {
            self.text = MASKED.to_owned();
            return;
        }
        match &t.title {
            Some(Title::HydratedTitleText(title)) => self.card.title = title.trim().to_owned(),
            Some(Title::ImageMessage(v)) => self.file = Some(image(v)),
            Some(Title::VideoMessage(v)) => self.file = Some(video(v)),
            Some(Title::DocumentMessage(v)) => self.file = Some(document(v)),
            Some(Title::LocationMessage(l)) => self.place(l),
            _ => {}
        }
        self.text = clean(&t.hydrated_content_text);
        self.card.footer = clean(&t.hydrated_footer_text);
        for b in &t.hydrated_buttons {
            match &b.hydrated_button {
                Some(HydratedButton::UrlButton(u)) => self.button(clean(&u.display_text), web(&clean(&u.url))),
                Some(HydratedButton::CallButton(c)) => self.button(clean(&c.display_text), Press::Call(clean(&c.phone_number))),
                Some(HydratedButton::QuickReplyButton(q)) => {
                    let label = clean(&q.display_text);
                    let reply = made(|r: &mut TemplateButtonReplyMessage| {
                        r.selected_id = q.id.clone();
                        r.selected_display_text = Some(label.clone());
                        r.selected_index = b.index;
                    });
                    let n = self.answer(&label, made(|m: &mut wa::Message| m.template_button_reply_message = MessageField::some(reply)));
                    self.button(label, Press::Answer(n));
                }
                _ => {}
            }
        }
    }

    fn buttons(&mut self, b: &ButtonsMessage) {
        use buttons_message::Header;
        match &b.header {
            Some(Header::Text(title)) => self.card.title = title.trim().to_owned(),
            Some(Header::ImageMessage(v)) => self.file = Some(image(v)),
            Some(Header::VideoMessage(v)) => self.file = Some(video(v)),
            Some(Header::DocumentMessage(v)) => self.file = Some(document(v)),
            Some(Header::LocationMessage(l)) => self.place(l),
            _ => {}
        }
        self.text = clean(&b.content_text);
        self.card.footer = clean(&b.footer_text);
        for b in &b.buttons {
            if let Some(flow) = b.native_flow_info.as_option() {
                self.native(&flow.name, &flow.params_json);
                continue;
            }
            let label = b.button_text.as_option().map(|t| clean(&t.display_text)).unwrap_or_default();
            let reply = made(|r: &mut ButtonsResponseMessage| {
                r.selected_button_id = b.button_id.clone();
                r.r#type = Some(buttons_response_message::Type::DISPLAY_TEXT);
                r.response = Some(buttons_response_message::Response::SelectedDisplayText(label.clone()));
            });
            let n = self.answer(&label, made(|m: &mut wa::Message| m.buttons_response_message = MessageField::some(reply)));
            self.button(label, Press::Answer(n));
        }
    }

    fn list(&mut self, l: &ListMessage) {
        self.card.title = clean(&l.title);
        self.text = clean(&l.description);
        self.card.footer = clean(&l.footer_text);
        let mut choices = vec![];
        for section in &l.sections {
            for row in &section.rows {
                let title = clean(&row.title);
                let reply = made(|r: &mut ListResponseMessage| {
                    r.title = Some(title.clone());
                    r.description = row.description.clone();
                    r.list_type = Some(list_response_message::ListType::SINGLE_SELECT);
                    r.single_select_reply =
                        MessageField::some(made(|s: &mut list_response_message::SingleSelectReply| s.selected_row_id = row.row_id.clone()));
                });
                let answer = self.answer(&title, made(|m: &mut wa::Message| m.list_response_message = MessageField::some(reply)));
                choices.push(Choice { group: clean(&section.title), title, about: clean(&row.description), answer });
            }
        }
        // What a shop offers can only be ordered on the phone.
        let does = if choices.is_empty() || l.list_type == Some(list_message::ListType::PRODUCT_LIST) { Press::Phone } else { Press::Choose(choices) };
        self.button(clean(&l.button_text), does);
    }

    fn interactive(&mut self, i: &InteractiveMessage) {
        use interactive_message::InteractiveMessage as Kind;
        use interactive_message::header::Media;
        if let Some(h) = i.header.as_option() {
            self.card.title = lines([clean(&h.title), clean(&h.subtitle)]);
            match &h.media {
                Some(Media::ImageMessage(v)) => self.file = Some(image(v)),
                Some(Media::VideoMessage(v)) => self.file = Some(video(v)),
                Some(Media::DocumentMessage(v)) => self.file = Some(document(v)),
                Some(Media::LocationMessage(l)) => self.place(l),
                Some(Media::ProductMessage(p)) => {
                    self.file = p.product.as_option().and_then(|p| p.product_image.as_option()).map(image);
                }
                _ => {}
            }
        }
        self.text = i.body.as_option().map(|b| clean(&b.text)).unwrap_or_default();
        self.card.footer = i.footer.as_option().map(|f| clean(&f.text)).unwrap_or_default();
        match &i.interactive_message {
            Some(Kind::NativeFlowMessage(flow)) => flow.buttons.iter().for_each(|b| self.native(&b.name, &b.button_params_json)),
            Some(Kind::CarouselMessage(c)) => c.cards.iter().for_each(|c| self.turned_over(c)),
            Some(_) => self.button("Open the shop".into(), Press::Phone),
            None => {}
        }
    }

    /// One of several cards side by side. They are shown below each other, with what works without answering:
    /// an answer would have to say which card it is for, and businesses do not agree on how.
    fn turned_over(&mut self, card: &InteractiveMessage) {
        let mut one = Self::default();
        one.interactive(card);
        self.file = self.file.take().or(one.file);
        let words = lines([one.card.title, one.text]);
        if !words.is_empty() {
            self.text = [std::mem::take(&mut self.text), words].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n\n");
        }
        self.card.buttons.extend(one.card.buttons.into_iter().filter(|b| matches!(b.does, Press::Open(_) | Press::Copy(_) | Press::Call(_))));
    }

    /// A button of the newest kind, which says what it does in JSON.
    fn native(&mut self, name: &Option<String>, params: &Option<String>) {
        let params: Value = params.as_deref().and_then(|p| serde_json::from_str(p).ok()).unwrap_or_default();
        let field = |of: &Value, key: &str| of.get(key).and_then(Value::as_str).unwrap_or_default().trim().to_owned();
        let label = field(&params, "display_text");
        let list = |of: &Value, key: &str| of.get(key).and_then(Value::as_array).cloned().unwrap_or_default();
        match name.as_deref().unwrap_or_default() {
            name @ "quick_reply" if !field(&params, "id").is_empty() => {
                let n = self.answer(&label, native_answer(name, &field(&params, "id"), &label));
                self.button(label, Press::Answer(n));
            }
            "cta_url" => self.button(label, web(&field(&params, "url"))),
            "cta_copy" if !field(&params, "copy_code").is_empty() => self.button(label, Press::Copy(field(&params, "copy_code"))),
            "cta_call" if !field(&params, "phone_number").is_empty() => self.button(label, Press::Call(field(&params, "phone_number"))),
            name @ "single_select" => {
                let mut choices = vec![];
                for section in list(&params, "sections") {
                    for row in list(&section, "rows") {
                        let (title, id) = (field(&row, "title"), field(&row, "id"));
                        if !title.is_empty() && !id.is_empty() {
                            let answer = self.answer(&title, native_answer(name, &id, &title));
                            choices.push(Choice { group: field(&section, "title"), title, about: field(&row, "description"), answer });
                        }
                    }
                }
                self.button(field(&params, "title"), if choices.is_empty() { Press::Phone } else { Press::Choose(choices) });
            }
            // Forms, payments, orders and whatever comes next.
            _ => self.button(if label.is_empty() { field(&params, "title") } else { label }, Press::Phone),
        }
    }

    fn product(&mut self, p: &ProductMessage) {
        if let Some(item) = p.product.as_option() {
            self.file = item.product_image.as_option().map(image);
            self.card.title = clean(&item.title);
            let price = money(item.sale_price_amount1000.filter(|v| *v > 0).or(item.price_amount1000), &item.currency_code);
            self.text = lines([price, clean(&item.description), clean(&p.body)]);
            if let does @ Press::Open(_) = web(&clean(&item.url)) {
                self.button("Open in the browser".into(), does);
            }
        }
        self.card.footer = clean(&p.footer);
    }

    fn order(&mut self, o: &OrderMessage) {
        let items = match o.item_count.unwrap_or(0) {
            0 => String::new(),
            1 => "1 item".to_owned(),
            n => format!("{n} items"),
        };
        let total = money(o.total_amount1000, &o.total_currency_code);
        self.card.title = Some(clean(&o.order_title)).filter(|t| !t.is_empty()).unwrap_or_else(|| "Order".into());
        self.text = lines([[items, total].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(", "), clean(&o.message)]);
        self.button("See the order".into(), Press::Phone);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn template(fill: impl FnOnce(&mut template_message::HydratedFourRowTemplate)) -> wa::Message {
        let t = made(|t: &mut wa::message::TemplateMessage| t.hydrated_template = MessageField::some(made(fill)));
        made(|m: &mut wa::Message| m.template_message = MessageField::some(t))
    }
    fn url_button(label: &str, url: &str) -> wa::HydratedTemplateButton {
        use wa::hydrated_template_button::{HydratedButton, HydratedURLButton};
        let button = made(|b: &mut HydratedURLButton| (b.display_text, b.url) = (Some(label.into()), Some(url.into())));
        made(|b: &mut wa::HydratedTemplateButton| b.hydrated_button = Some(HydratedButton::UrlButton(Box::new(button))))
    }
    fn native(name: &str, params: &str) -> wa::Message {
        use interactive_message::{NativeFlowMessage, native_flow_message::NativeFlowButton};
        let flow = made(|f: &mut NativeFlowMessage| {
            f.buttons = vec![made(|b: &mut NativeFlowButton| (b.name, b.button_params_json) = (Some(name.into()), Some(params.into())))]
        });
        let message = made(|i: &mut InteractiveMessage| {
            i.body = MessageField::some(made(|b: &mut interactive_message::Body| b.text = Some("Hello".into())));
            i.interactive_message = Some(interactive_message::InteractiveMessage::NativeFlowMessage(Box::new(flow)));
        });
        made(|m: &mut wa::Message| m.interactive_message = MessageField::some(message))
    }
    fn shown(m: &wa::Message) -> Body {
        // As it arrives: written and read again.
        match convert::parse(&convert::decode(&convert::encode(m)).unwrap()) {
            convert::Parsed::Message(b) => b,
            other => panic!("{other:?}"),
        }
    }
    fn only(m: &wa::Message) -> CardButton {
        let mut buttons = shown(m).detail.card.unwrap().buttons;
        assert_eq!(buttons.len(), 1);
        buttons.remove(0)
    }

    #[test]
    fn a_template_has_a_title_small_print_and_buttons() {
        use template_message::hydrated_four_row_template::Title;
        use wa::hydrated_template_button::{HydratedButton, HydratedQuickReplyButton};
        let quick = made(|b: &mut HydratedQuickReplyButton| (b.display_text, b.id) = (Some("Track it".into()), Some("track-7".into())));
        let m = template(|t| {
            t.title = Some(Title::HydratedTitleText("On its way".into()));
            t.hydrated_content_text = Some("Your parcel comes *today*.".into());
            t.hydrated_footer_text = Some("Parcel service".into());
            t.hydrated_buttons = vec![
                url_button("See the map", "https://example.com/map"),
                made(|b: &mut wa::HydratedTemplateButton| (b.index, b.hydrated_button) = (Some(4), Some(HydratedButton::QuickReplyButton(Box::new(quick))))),
            ];
        });
        let b = shown(&m);
        assert_eq!((b.kind, b.text.as_str()), (Kind::Text, "Your parcel comes *today*."));
        let card = b.detail.card.unwrap();
        assert_eq!((card.title.as_str(), card.footer.as_str()), ("On its way", "Parcel service"));
        assert_eq!(card.buttons[0].does, Press::Open("https://example.com/map".into()));
        assert_eq!(card.buttons[1], CardButton { label: "Track it".into(), does: Press::Answer(0) });
        // The answer says which button it was, by all of its names.
        let (label, answer) = answers(&m).remove(0);
        let reply = answer.template_button_reply_message.as_option().unwrap();
        assert_eq!((label.as_str(), reply.selected_id.as_deref(), reply.selected_index), ("Track it", Some("track-7"), Some(4)));
        assert_eq!(answered(&answer).as_deref(), Some("Track it"));
    }

    #[test]
    fn a_code_is_copied_and_no_strange_address_is_opened() {
        let press = |url: &str| only(&template(|t| (t.hydrated_content_text, t.hydrated_buttons) = (Some("Your code".into()), vec![url_button("Copy code", url)]))).does;
        assert_eq!(press("https://www.whatsapp.com/otp/code/?otp_type=COPY_CODE&code_expiration_minutes=10&code=otp482913"), Press::Copy("482913".into()));
        assert_eq!(press("https://www.whatsapp.com/otp/copy/482913"), Press::Copy("482913".into()));
        assert_eq!(press("HTTPS://example.com/otp/copy/482913"), Press::Open("HTTPS://example.com/otp/copy/482913".into()));
        for url in ["file:///c:/windows/system32/calc.exe", "javascript:alert(1)", "tel:123", ""] {
            assert_eq!(press(url), Press::Phone, "{url}");
        }
    }

    #[test]
    fn what_only_the_phone_may_show_stays_there() {
        let m = template(|t| (t.hydrated_content_text, t.mask_linked_devices) = (Some("Your code is 1234".into()), Some(true)));
        let b = shown(&m);
        assert_eq!((b.text.as_str(), b.detail.card), (MASKED, None));
        let mask = made(|p: &mut wa::message::PlaceholderMessage| p.r#type = Some(wa::message::placeholder_message::PlaceholderType::MASK_LINKED_DEVICES));
        let b = shown(&made(|m: &mut wa::Message| m.placeholder_message = MessageField::some(mask)));
        assert_eq!((b.kind, b.text.as_str()), (Kind::Unsupported, MASKED));
    }

    #[test]
    fn a_picture_above_the_text_is_a_picture_with_a_caption() {
        use template_message::hydrated_four_row_template::Title;
        let photo = made(|i: &mut ImageMessage| (i.mimetype, i.width, i.height, i.media_key) = (Some("image/jpeg".into()), Some(800), Some(600), Some(vec![7; 32])));
        let m = template(|t| (t.title, t.hydrated_content_text) = (Some(Title::ImageMessage(Box::new(photo))), Some("New bikes".into())));
        let b = shown(&m);
        assert_eq!((b.kind, b.text.as_str()), (Kind::Image, "New bikes"));
        assert_eq!(b.detail.media.unwrap().width, 800);
        // The download finds it where that of every photo is.
        assert_eq!(with_file(m).image_message.as_option().and_then(|i| i.media_key.clone()), Some(vec![7; 32]));
        let plain = wa::Message::text("just text");
        assert_eq!(with_file(plain.clone()), plain);
    }

    #[test]
    fn old_buttons_and_lists_are_answered_in_their_own_way() {
        use buttons_message::{Button, button::ButtonText};
        let button = |id: &str, label: &str| {
            made(|b: &mut Button| {
                b.button_id = Some(id.into());
                b.button_text = MessageField::some(made(|t: &mut ButtonText| t.display_text = Some(label.into())));
            })
        };
        let buttons = made(|b: &mut ButtonsMessage| (b.content_text, b.buttons) = (Some("Shall we?".into()), vec![button("y", "Yes"), button("n", "No")]));
        let m = made(|m: &mut wa::Message| m.buttons_message = MessageField::some(buttons));
        let no = answers(&m).remove(1).1;
        assert_eq!(no.buttons_response_message.as_option().unwrap().selected_button_id.as_deref(), Some("n"));
        assert_eq!(shown(&no).text, "No");

        use list_message::{Row, Section};
        let row = |id: &str, title: &str, about: &str| made(|r: &mut Row| (r.row_id, r.title, r.description) = (Some(id.into()), Some(title.into()), Some(about.into())));
        let list = made(|l: &mut ListMessage| {
            (l.title, l.description, l.button_text) = (Some("Repairs".into()), Some("When?".into()), Some("Choose a time".into()));
            l.sections = vec![made(|s: &mut Section| (s.title, s.rows) = (Some("Today".into()), vec![row("a", "10:00", "one place left"), row("b", "15:30", "")]))];
        });
        let m = made(|m: &mut wa::Message| m.list_message = MessageField::some(list));
        let Press::Choose(choices) = only(&m).does else { panic!("a list") };
        assert_eq!(choices[0], Choice { group: "Today".into(), title: "10:00".into(), about: "one place left".into(), answer: 0 });
        let picked = answers(&m).remove(choices[1].answer).1;
        let reply = picked.list_response_message.as_option().unwrap();
        assert_eq!(reply.single_select_reply.as_option().unwrap().selected_row_id.as_deref(), Some("b"));
        assert_eq!(shown(&picked).text, "15:30");
    }

    #[test]
    fn the_newest_kind_says_what_it_does_in_json() {
        let does = |name: &str, params: &str| only(&native(name, params)).does;
        assert_eq!(does("cta_copy", r#"{"display_text":"Copy","copy_code":"CEDAR20"}"#), Press::Copy("CEDAR20".into()));
        assert_eq!(does("cta_url", r#"{"display_text":"Open","url":"https://example.com"}"#), Press::Open("https://example.com".into()));
        assert_eq!(does("cta_call", r#"{"display_text":"Call","phone_number":"+31612345678"}"#), Press::Call("+31612345678".into()));
        assert_eq!(does("quick_reply", r#"{"display_text":"Yes","id":"yes"}"#), Press::Answer(0));
        // Broken, incomplete or unknown: a button that says to use the phone.
        for (name, params) in [("quick_reply", "{broken"), ("quick_reply", r#"{"display_text":"Yes"}"#), ("cta_copy", "{}"), ("galaxy_message", "{}"), ("", "")] {
            assert_eq!(does(name, params), Press::Phone, "{name} {params}");
        }
        let m = native("single_select", r#"{"title":"Size","sections":[{"title":"Bikes","rows":[{"title":"54","id":"m"},{"title":"no id"},{"title":"58","description":"long legs","id":"l"}]}]}"#);
        let Press::Choose(choices) = only(&m).does else { panic!("a list") };
        assert_eq!((choices.len(), choices[1].about.as_str()), (2, "long legs"));
        let answer = answers(&m).remove(choices[1].answer).1;
        let interactive_response_message::InteractiveResponseMessage::NativeFlowResponseMessage(flow) =
            answer.interactive_response_message.as_option().unwrap().interactive_response_message.clone().unwrap()
        else {
            panic!("an answer")
        };
        assert_eq!((flow.name.as_deref(), flow.params_json.as_deref()), (Some("single_select"), Some(r#"{"id":"l"}"#)));
        assert_eq!(shown(&answer).text, "58");
    }

    #[test]
    fn products_and_orders_say_what_they_are() {
        let item = made(|p: &mut wa::message::product_message::ProductSnapshot| {
            (p.title, p.currency_code, p.price_amount1000) = (Some("City bike".into()), Some("EUR".into()), Some(449_500));
        });
        let product = made(|p: &mut ProductMessage| p.product = MessageField::some(item));
        let b = shown(&made(|m: &mut wa::Message| m.product_message = MessageField::some(product)));
        assert_eq!((b.text.as_str(), b.detail.card.unwrap().title.as_str()), ("EUR 449.50", "City bike"));
        let order = made(|o: &mut OrderMessage| (o.item_count, o.total_amount1000, o.total_currency_code) = (Some(3), Some(12_000), Some("EUR".into())));
        assert_eq!(shown(&made(|m: &mut wa::Message| m.order_message = MessageField::some(order))).text, "3 items, EUR 12.00");
    }
}
