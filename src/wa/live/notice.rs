//! Sentences for group changes, shown centred in the conversation.

/// What happened to a group, with people already turned into names.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Change<'a> {
    Created,
    Added,
    Joined,
    Removed,
    Left,
    Promoted,
    Demoted,
    Subject(&'a str),
    Description { removed: bool },
    Locked(bool),
    Announce(bool),
    Ephemeral(u32),
    LinkReset,
    Pinned,
    Photo { removed: bool },
}

/// `Maya added Tom and You` and so on. `actor` is empty when the server did not say who.
pub fn sentence(actor: &str, people: &[String], change: Change) -> String {
    let who = if actor.is_empty() { "An admin" } else { actor };
    // "You" reads oddly in the middle of a sentence with a capital.
    let people = join(&people.iter().map(|p| if p == "You" { "you".to_owned() } else { p.clone() }).collect::<Vec<_>>());
    match change {
        Change::Created => format!("{who} created this group"),
        Change::Added => format!("{who} added {people}"),
        Change::Joined => format!("{} joined", first_upper(&people)),
        Change::Removed => format!("{who} removed {people}"),
        Change::Left => format!("{} left", first_upper(&people)),
        Change::Promoted => format!("{who} made {people} an admin"),
        Change::Demoted => format!("{who} removed {people} as admin"),
        Change::Subject(name) => format!("{who} changed the group name to “{name}”"),
        Change::Description { removed: true } => format!("{who} removed the group description"),
        Change::Description { removed: false } => format!("{who} changed the group description"),
        Change::Locked(true) => format!("{who} let only admins edit the group info"),
        Change::Locked(false) => format!("{who} let everyone edit the group info"),
        Change::Announce(true) => format!("{who} let only admins send messages"),
        Change::Announce(false) => format!("{who} let everyone send messages"),
        Change::Ephemeral(0) => format!("{who} turned off disappearing messages"),
        Change::Ephemeral(s) => format!("{who} set messages to disappear after {}", span(s)),
        Change::LinkReset => format!("{who} reset the invite link"),
        Change::Pinned => format!("{who} pinned a message"),
        Change::Photo { removed: true } => format!("{who} removed the group photo"),
        Change::Photo { removed: false } => format!("{who} changed the group photo"),
    }
}

fn join(people: &[String]) -> String {
    match people {
        [] => "someone".into(),
        [one] => one.clone(),
        [first @ .., last] if people.len() <= 4 => format!("{} and {last}", first.join(", ")),
        [a, b, c, rest @ ..] => format!("{a}, {b}, {c} and {} others", rest.len()),
        _ => people.join(", "),
    }
}

fn first_upper(text: &str) -> String {
    match text.strip_prefix("you") {
        Some(rest) if rest.is_empty() || rest.starts_with([' ', ',']) => format!("You{rest}"),
        _ if text == "someone" => "Someone".into(),
        _ => text.to_owned(),
    }
}

fn span(seconds: u32) -> String {
    let (n, unit) = match seconds {
        s if s >= 86_400 => (s / 86_400, "day"),
        s if s >= 3_600 => (s / 3_600, "hour"),
        s => (s.div_ceil(60), "minute"),
    };
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn people(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    #[test]
    fn sentences_read_well() {
        assert_eq!(sentence("Maya", &people(&["Tom"]), Change::Added), "Maya added Tom");
        assert_eq!(sentence("You", &people(&["Tom", "Ana"]), Change::Removed), "You removed Tom and Ana");
        assert_eq!(sentence("", &people(&["You"]), Change::Added), "An admin added you");
        assert_eq!(sentence("", &people(&["You"]), Change::Left), "You left");
        assert_eq!(sentence("", &people(&["Young"]), Change::Left), "Young left");
        assert_eq!(sentence("Maya", &[], Change::Ephemeral(604_800)), "Maya set messages to disappear after 7 days");
        assert_eq!(sentence("Maya", &[], Change::Ephemeral(86_400)), "Maya set messages to disappear after 1 day");
    }

    #[test]
    fn long_lists_are_cut() {
        assert_eq!(sentence("Maya", &people(&["A", "B", "C", "D"]), Change::Added), "Maya added A, B, C and D");
        assert_eq!(sentence("Maya", &people(&["A", "B", "C", "D", "E"]), Change::Added), "Maya added A, B, C and 2 others");
    }
}
