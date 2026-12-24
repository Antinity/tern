//! Who sees a status. WhatsApp leaves that to whoever posts it: the owner of the account chose on the phone, and every
//! program that posts has to leave out by itself who is not meant to see it.

use whatsapp_rust::protobuf::EnumValue;
use whatsapp_rust::request::IqError;
use whatsapp_rust::wacore::iq::spec::IqSpec;
use whatsapp_rust::wacore::request::InfoQuery;
use whatsapp_rust::wacore_binary::{NodeContent, NodeRef};
use whatsapp_rust::{NodeBuilder, Server, StatusPrivacySetting, StatusSendOptions};

use super::*;

/// How somebody chose who sees their statuses. People are JIDs.
#[derive(Clone, Debug, PartialEq)]
enum Audience {
    Contacts,
    AllBut(Vec<String>),
    Only(Vec<String>),
    /// In a way this Tern does not know.
    Other,
}

/// Asks the server for it. Nothing comes back when the answer says nothing about it.
struct Ask;

impl IqSpec for Ask {
    type Response = Option<Audience>;
    type Error = std::convert::Infallible;

    fn build_iq(&self) -> InfoQuery<'static> {
        let ask = NodeBuilder::new("privacy").build();
        InfoQuery::get("status", Jid::new("", Server::Pn), Some(NodeContent::Nodes(vec![ask])))
    }

    fn parse_response(&self, response: &NodeRef<'_>) -> std::result::Result<Self::Response, Self::Error> {
        Ok(response.get_optional_child("privacy").map(of_server))
    }
}

/// There is a list for every way of choosing that was ever used, and the one in use is marked.
fn of_server(privacy: &NodeRef<'_>) -> Audience {
    let lists = || privacy.get_children_by_tag("list");
    let marked = lists().find(|l| l.attrs().optional_string("default").is_some_and(|d| d == "true"));
    let Some(list) = marked.or_else(|| lists().next()) else { return Audience::Contacts };
    let people = || list.get_children_by_tag("user").filter_map(|u| u.attrs().optional_jid("jid")).map(|j| bare(&j.to_string())).collect();
    match list.attrs().optional_string("type").as_deref() {
        Some("contacts") => Audience::Contacts,
        Some("blacklist" | "denylist") => Audience::AllBut(people()),
        Some("whitelist" | "allowlist") => Audience::Only(people()),
        _ => Audience::Other,
    }
}

/// The same as the phone tells its companions. It knows ways of choosing that the server does not.
fn of_phone(action: &wa::sync_action_value::StatusPrivacyAction) -> Audience {
    use wa::sync_action_value::status_privacy_action::StatusDistributionMode as Mode;
    let people = || action.user_jid.iter().map(|j| bare(j)).collect();
    match action.mode {
        Some(EnumValue::Known(Mode::CONTACTS)) => Audience::Contacts,
        Some(EnumValue::Known(Mode::DENY_LIST)) => Audience::AllBut(people()),
        Some(EnumValue::Known(Mode::ALLOW_LIST)) => Audience::Only(people()),
        _ => Audience::Other,
    }
}

/// Everybody who may see it after all that was said about it, out of the address book `book`. Where the server and the
/// phone say different things one of them is old, and nobody sees more than both allow.
fn choose(said: &[Audience], book: Vec<String>) -> Option<(Vec<String>, StatusPrivacySetting)> {
    let mut chosen = (book, StatusPrivacySetting::Contacts);
    // Somebody on such a list was picked by hand, whether or not this computer knows them as a contact.
    if let Some(Audience::Only(list)) = said.iter().find(|a| matches!(a, Audience::Only(_))) {
        chosen = (list.clone(), StatusPrivacySetting::AllowList);
    }
    for audience in said {
        match audience {
            Audience::Contacts => {}
            Audience::Only(list) => chosen.0.retain(|j| list.contains(j)),
            Audience::AllBut(list) => {
                chosen.0.retain(|j| !list.contains(j));
                if chosen.1 == StatusPrivacySetting::Contacts {
                    chosen.1 = StatusPrivacySetting::DenyList;
                }
            }
            Audience::Other => return None,
        }
    }
    Some(chosen)
}

impl Live {
    /// Everybody who may see a status that is posted now. Where that is not certain nobody does, and this says why.
    pub(super) async fn viewers(&self, client: &Client) -> Result<(Vec<Jid>, StatusPrivacySetting)> {
        let asked = match client.execute(Ask).await {
            Ok(audience) => audience,
            // Nobody has ever chosen anything.
            Err(IqError::ServerError { code: 404, .. }) => Some(Audience::Contacts),
            Err(error) => {
                log::debug!("the audience of a status was not told: {error}");
                None
            }
        };
        let synced = client.status().audience();
        let mut said: Vec<Audience> = asked.into_iter().chain(synced.map(|a| of_phone(&a))).collect();
        if said.is_empty() {
            return Err(anyhow!("WhatsApp did not say who may see your status, so it was not posted."));
        }
        for audience in &mut said {
            if let Audience::AllBut(list) | Audience::Only(list) = audience {
                for jid in list {
                    *jid = self.known_as(client, jid).await;
                }
            }
        }
        let book = self.keep(self.store.address_book()).unwrap_or_default();
        let (mut people, setting) = choose(&said, book)
            .ok_or_else(|| anyhow!("Your phone shows your status to a list that Tern cannot read yet. Post this one on your phone."))?;
        let (me, blocked) = (self.me(), self.keep(self.store.blocked()).unwrap_or_default());
        people.retain(|j| *j != me && !blocked.contains(j));
        let people: Vec<Jid> = people.iter().filter_map(|j| j.parse().ok()).filter(|j: &Jid| j.is_pn() || j.is_lid()).collect();
        if people.is_empty() {
            return Err(anyhow!("Nobody can see your status yet. It is shown to the contacts of your phone, and to whom you chose there."));
        }
        Ok((people, setting))
    }

    /// The address somebody has in the archive, whichever of the two they are called by.
    async fn known_as(&self, client: &Client, jid: &str) -> String {
        let here = self.store.canonical(jid);
        let Some(lid) = here.parse::<Jid>().ok().filter(Jid::is_lid) else { return here };
        let pair = client.get_lid_pn_entry(&lid).await.ok().flatten();
        pair.map_or(here, |pair| Jid::pn(&*pair.phone_number).to_string())
    }

    /// Deletes a status for everybody who got it.
    pub(super) async fn recall(&self, status: &Message) -> Result<()> {
        const REFUSED: &str = "Your status could not be deleted. Delete it on your phone.";
        let client = self.client()?;
        let mut people: Vec<Jid> = status.detail.shown_to.iter().filter_map(|j| j.parse().ok()).collect();
        // It was posted on the phone, or by an older Tern.
        if people.is_empty() {
            people = self.viewers(&client).await.say(REFUSED)?.0;
        }
        let id = MessageId::new(&status.id).say(REFUSED)?;
        client.status().revoke(id, &people, StatusSendOptions::default()).await.say(REFUSED)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use whatsapp_rust::StatusPrivacySetting as Setting;

    const A: &str = "15550000002@s.whatsapp.net";
    const B: &str = "15550000003@s.whatsapp.net";
    const C: &str = "15550000004@s.whatsapp.net";

    fn all(of: &[&str]) -> Vec<String> {
        of.iter().map(|j| j.to_string()).collect()
    }

    #[test]
    fn a_status_is_shown_to_nobody_it_was_kept_from() {
        let book = all(&[A, B]);
        assert_eq!(choose(&[Audience::Contacts], book.clone()), Some((book.clone(), Setting::Contacts)));
        assert_eq!(choose(&[Audience::AllBut(all(&[B]))], book.clone()), Some((all(&[A]), Setting::DenyList)));
        // Somebody who was picked by hand sees it, contact or not, and nobody else does.
        assert_eq!(choose(&[Audience::Only(all(&[C]))], book.clone()), Some((all(&[C]), Setting::AllowList)));
        // The two sources disagree: the narrower one counts, in either order.
        for (one, other) in [(Audience::Contacts, Audience::Only(all(&[A]))), (Audience::Only(all(&[A])), Audience::Contacts)] {
            assert_eq!(choose(&[one, other], book.clone()), Some((all(&[A]), Setting::AllowList)));
        }
        let both = [Audience::Only(all(&[A, B])), Audience::AllBut(all(&[B]))];
        assert_eq!(choose(&both, book.clone()), Some((all(&[A]), Setting::AllowList)));
        assert_eq!(choose(&[Audience::Contacts, Audience::Other], book), None, "a way of choosing that is not understood is not guessed");
    }

    #[test]
    fn what_the_server_and_the_phone_say_is_read() {
        let user = |jid: &str| NodeBuilder::new("user").attr("jid", jid.parse::<Jid>().unwrap()).build();
        let list = |kind: &'static str, chosen: bool, people: &[&str]| {
            let list = NodeBuilder::new("list").attr("type", kind).children(people.iter().map(|j| user(j)).collect::<Vec<_>>());
            if chosen { list.attr("default", "true").build() } else { list.build() }
        };
        let read = |lists: Vec<whatsapp_rust::wacore_binary::Node>| {
            let answer = NodeBuilder::new("iq").children([NodeBuilder::new("privacy").children(lists).build()]).build();
            Ask.parse_response(&answer.as_node_ref()).unwrap()
        };
        assert_eq!(read(vec![list("contacts", true, &[]), list("blacklist", false, &[A])]), Some(Audience::Contacts));
        assert_eq!(read(vec![list("whitelist", false, &[A]), list("blacklist", true, &[A, B])]), Some(Audience::AllBut(all(&[A, B]))));
        assert_eq!(read(vec![list("whitelist", true, &[B])]), Some(Audience::Only(all(&[B]))));
        assert_eq!(read(vec![list("closefriends", true, &[])]), Some(Audience::Other));
        assert_eq!(read(vec![]), Some(Audience::Contacts), "that is how every account begins");
        let empty = NodeBuilder::new("iq").build();
        assert_eq!(Ask.parse_response(&empty.as_node_ref()).unwrap(), None);

        use wa::sync_action_value::status_privacy_action::StatusDistributionMode as Mode;
        let phone = |mode: Option<Mode>| {
            let mut action = wa::sync_action_value::StatusPrivacyAction::default();
            action.mode = mode.map(Into::into);
            action.user_jid = vec![A.into()];
            of_phone(&action)
        };
        assert_eq!(phone(Some(Mode::CONTACTS)), Audience::Contacts);
        assert_eq!(phone(Some(Mode::DENY_LIST)), Audience::AllBut(all(&[A])));
        assert_eq!(phone(Some(Mode::ALLOW_LIST)), Audience::Only(all(&[A])));
        assert_eq!((phone(Some(Mode::CLOSE_FRIENDS)), phone(Some(Mode::CUSTOM_LIST)), phone(None)), (Audience::Other, Audience::Other, Audience::Other));
    }
}
