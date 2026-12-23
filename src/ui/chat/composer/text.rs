//! What the composer knows about text, without any interface: markup, mentions and the words that
//! open a popup.

use std::ops::Range;

use crate::model::user_of;

/// The longest message WhatsApp accepts, in characters.
pub const LIMIT: usize = 65_536;
/// Below this the length of a message is nobody's concern.
pub const COUNT_FROM: usize = 4_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    Mention,
    Emoji,
    Snippet,
}

/// The word before the cursor that asks for a popup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
    pub kind: Trigger,
    /// Byte offset of the `@`, `:` or `/`.
    pub start: usize,
    pub text: String,
}

pub fn query(text: &str, cursor: usize, group: bool) -> Option<Query> {
    let before = text.get(..cursor)?;
    if let Some(rest) = before.strip_prefix('/')
        && !rest.contains(char::is_whitespace)
    {
        return Some(Query { kind: Trigger::Snippet, start: 0, text: rest.to_owned() });
    }
    let opens = |at: usize| before[..at].chars().next_back().is_none_or(|c| c.is_whitespace() || "([{\"'*_~".contains(c));
    // A shortcode may follow anything but a word or a number: "nice 😊:thumbs", but not "at 10:pm".
    if let Some(at) = before.rfind(':')
        && before[..at].chars().next_back().is_none_or(|c| !c.is_alphanumeric())
    {
        let word = &before[at + 1..];
        // Two letters, so that ":)" and "see: a" are left alone.
        if word.chars().count() >= 2
            && word.chars().next().is_some_and(char::is_alphabetic)
            && word.chars().all(|c| c.is_alphanumeric() || "_+-".contains(c))
        {
            return Some(Query { kind: Trigger::Emoji, start: at, text: word.to_owned() });
        }
    }
    let at = before.rfind('@').filter(|&at| group && opens(at))?;
    let word = &before[at + 1..];
    // Names have spaces, but a sentence that began with a mention is not a name any more.
    let is_name = word.chars().count() <= 30 && !word.contains('\n') && !word.starts_with(' ') && word.matches(' ').count() <= 2;
    is_name.then(|| Query { kind: Trigger::Mention, start: at, text: word.to_owned() })
}

/// What a snippet can leave open, written in braces, and what is put there when it is used.
pub const BLANKS: [(&str, &str); 5] = [
    ("name", "The first name of the person, or the name of the group"),
    ("time", "What time it is then"),
    ("date", "The date of that day"),
    ("clipboard", "The text you copied last"),
    ("cursor", "Where you go on writing"),
];

/// Where the blanks of a snippet are, and which ones. Other braces are only braces.
pub fn blanks(text: &str) -> Vec<(Range<usize>, &'static str)> {
    let at = |start: usize| {
        let rest = &text[start + 1..];
        let close = rest.find('}')?;
        let (name, _) = BLANKS.iter().find(|(name, _)| rest[..close].eq_ignore_ascii_case(name))?;
        Some((start..start + close + 2, *name))
    };
    text.match_indices('{').filter_map(|(start, _)| at(start)).collect()
}

/// A snippet with its blanks filled in.
#[derive(Debug, Default, PartialEq)]
pub struct Filled {
    pub text: String,
    /// Where the cursor goes, if the snippet says so.
    pub cursor: Option<usize>,
    /// What was put in.
    pub put: Vec<Range<usize>>,
}

/// All at once, so that braces in what is put in stay what they are.
pub fn fill(text: &str, with: impl Fn(&str) -> String) -> Filled {
    let (mut out, mut from) = (Filled::default(), 0);
    for (range, name) in blanks(text) {
        out.text.push_str(&text[from..range.start]);
        from = range.end;
        let start = out.text.len();
        if name == "cursor" {
            out.cursor.get_or_insert(start);
        } else {
            out.text.push_str(&with(name));
            out.put.push(start..out.text.len());
        }
    }
    out.text.push_str(&text[from..]);
    out
}

/// How somebody is addressed: with the first word of the name that has letters in it. A number is no name.
pub fn addressed(name: &str) -> &str {
    name.split_whitespace().find(|word| word.chars().any(char::is_alphabetic)).unwrap_or_default()
}

/// Replacements, last one first, so that applying them in order keeps the offsets right.
pub type Edits = Vec<(Range<usize>, String)>;

/// Puts `mark` around the selection, or takes it away when it is already there. Returns what to
/// change and what is selected afterwards.
pub fn toggle(text: &str, sel: Range<usize>, mark: &str) -> (Edits, Range<usize>) {
    let n = mark.len();
    // WhatsApp only sees a mark that touches the word.
    let picked = &text[sel.clone()];
    let (start, end) = if picked.trim().is_empty() {
        (sel.start, sel.end)
    } else {
        (sel.start + picked.len() - picked.trim_start().len(), sel.end - (picked.len() - picked.trim_end().len()))
    };
    let picked = &text[start..end];
    if text[..start].ends_with(mark) && text[end..].starts_with(mark) {
        return (vec![(end..end + n, String::new()), (start - n..start, String::new())], start - n..end - n);
    }
    if picked.len() > 2 * n && picked.starts_with(mark) && picked.ends_with(mark) {
        return (vec![(end - n..end, String::new()), (start..start + n, String::new())], start..end - 2 * n);
    }
    (vec![(end..end, mark.into()), (start..start, mark.into())], start + n..end + n)
}

/// Makes list items of the selected lines, or plain lines again when all of them already are.
pub fn toggle_list(text: &str, sel: Range<usize>) -> (Edits, Range<usize>) {
    const ITEM: &str = "- ";
    let first = text[..sel.start].rfind('\n').map_or(0, |i| i + 1);
    let last = text[sel.end..].find('\n').map_or(text.len(), |i| sel.end + i);
    let mut starts = vec![first];
    starts.extend(text[first..last].match_indices('\n').map(|(i, _)| first + i + 1));
    let off = starts.iter().all(|&s| text[s..].starts_with(ITEM));
    let mut edits: Edits = vec![];
    let (mut start, mut end) = (sel.start as isize, sel.end as isize);
    let by = if off { -(ITEM.len() as isize) } else { ITEM.len() as isize };
    for (i, &s) in starts.iter().enumerate() {
        if off {
            edits.push((s..s + ITEM.len(), String::new()));
        } else if text[s..].starts_with(ITEM) {
            continue;
        } else {
            edits.push((s..s, ITEM.into()));
        }
        if i == 0 {
            start += by;
        }
        end += by;
    }
    edits.reverse();
    let start = start.max(first as isize) as usize;
    (edits, start..(end.max(start as isize) as usize))
}

/// The text as WhatsApp wants it, with `@digits` where a person is shown, and who they are.
pub fn outgoing(text: &str, spans: &[(Range<usize>, String)]) -> (String, Vec<String>) {
    let mut out = String::with_capacity(text.len());
    let mut who: Vec<String> = vec![];
    let mut at = 0;
    for (range, jid) in spans {
        if range.start < at || text.get(range.clone()).is_none() {
            continue;
        }
        out.push_str(&text[at..range.start]);
        out.push('@');
        out.push_str(user_of(jid));
        at = range.end;
        if !who.contains(jid) {
            who.push(jid.clone());
        }
    }
    out.push_str(&text[at..]);
    (out.trim().to_owned(), who)
}

/// The other way round, for editing: `@digits` becomes `@Name` where the name is known.
pub fn incoming(text: &str, mentions: &[(String, String)]) -> (String, Vec<(Range<usize>, String)>) {
    let mut out = String::with_capacity(text.len());
    let mut spans = vec![];
    let mut rest = text;
    while let Some(at) = rest.find('@') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        match mentions.iter().find(|(user, name)| digits > 0 && user == &rest[..digits] && !name.is_empty()) {
            Some((user, name)) => {
                let from = out.len();
                out.push('@');
                out.push_str(name);
                spans.push((from..out.len(), user.clone()));
                rest = &rest[digits..];
            }
            None => out.push('@'),
        }
    }
    out.push_str(rest);
    (out, spans)
}

/// Finds the people named in a draft again; a draft is kept as plain text.
pub fn relink(text: &str, people: &[(String, String)]) -> Vec<(Range<usize>, String)> {
    let mut people: Vec<_> = people.iter().filter(|(name, _)| !name.is_empty()).collect();
    // "@Anna Maria" must not become "@Anna" and a loose word.
    people.sort_by_key(|(name, _)| std::cmp::Reverse(name.len()));
    let mut spans = vec![];
    let mut from = 0;
    while let Some(at) = text[from..].find('@').map(|i| from + i) {
        let rest = &text[at + 1..];
        let hit = people.iter().find(|(name, _)| {
            rest.strip_prefix(name.as_str()).is_some_and(|after| !after.starts_with(char::is_alphanumeric))
        });
        from = at + 1;
        if let Some((name, jid)) = hit {
            from += name.len();
            spans.push((at..from, jid.clone()));
        }
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(text: &str, (edits, sel): (Edits, Range<usize>)) -> (String, Range<usize>) {
        let mut out = text.to_owned();
        for (range, with) in edits {
            out.replace_range(range, &with);
        }
        (out, sel)
    }

    #[test]
    fn markup_goes_on_and_comes_off_again() {
        let (text, sel) = apply("a word here", toggle("a word here", 2..6, "*"));
        assert_eq!((text.as_str(), &text[sel.clone()]), ("a *word* here", "word"));
        assert_eq!(apply(&text, toggle(&text, sel, "*")), ("a word here".into(), 2..6));
        // The marks themselves were selected.
        assert_eq!(apply("a *word* b", toggle("a *word* b", 2..8, "*")), ("a word b".into(), 2..6));
    }

    #[test]
    fn markup_hugs_the_word_and_nests() {
        assert_eq!(apply("one two ", toggle("one two ", 3..8, "_")).0, "one _two_ ");
        assert_eq!(apply("*b*", toggle("*b*", 1..2, "_")).0, "*_b_*");
        assert_eq!(apply("", toggle("", 0..0, "`")), ("``".into(), 1..1));
        assert_eq!(apply("``", toggle("``", 1..1, "`")), (String::new(), 0..0));
        assert_eq!(apply("dé jà", toggle("dé jà", 0..3, "~")).0, "~dé~ jà");
    }

    #[test]
    fn lists_toggle_every_selected_line() {
        let (text, sel) = apply("one\ntwo\nthree", toggle_list("one\ntwo\nthree", 1..5));
        assert_eq!((text.as_str(), sel.clone()), ("- one\n- two\nthree", 3..9));
        assert_eq!(apply(&text, toggle_list(&text, sel)), ("one\ntwo\nthree".into(), 1..5));
        assert_eq!(apply("- a\nb", toggle_list("- a\nb", 0..5)).0, "- a\n- b");
        assert_eq!(apply("", toggle_list("", 0..0)), ("- ".into(), 2..2));
        assert_eq!(apply("- ", toggle_list("- ", 0..0)), (String::new(), 0..0));
    }

    #[test]
    fn mentions_become_numbers_and_people() {
        let text = "hi @Maya Vries, ask @Tom ";
        let spans = vec![(3..14, "316@s.whatsapp.net".to_owned()), (20..24, "99@lid".to_owned())];
        assert_eq!(outgoing(text, &spans), ("hi @316, ask @99".into(), vec!["316@s.whatsapp.net".into(), "99@lid".into()]));
        assert_eq!(outgoing("  ", &[]), (String::new(), vec![]));
        // The same person twice is told once.
        let twice = vec![(0..2, "1@lid".to_owned()), (3..5, "1@lid".to_owned())];
        assert_eq!(outgoing("@A @A", &twice), ("@1 @1".into(), vec!["1@lid".into()]));
    }

    #[test]
    fn numbers_become_names_for_editing() {
        let known = vec![("316".to_owned(), "Maya".to_owned())];
        let (text, spans) = incoming("hi @316 and @31, a@b", &known);
        assert_eq!(text, "hi @Maya and @31, a@b");
        assert_eq!(spans, vec![(3..8, "316".to_owned())]);
        assert_eq!(outgoing(&text, &spans).0, "hi @316 and @31, a@b");
    }

    #[test]
    fn drafts_find_their_people_again() {
        let people = vec![("Anna".to_owned(), "1".to_owned()), ("Anna Maria".to_owned(), "2".to_owned())];
        assert_eq!(relink("@Anna Maria, @Anna and @Annabel", &people), vec![(0..11, "2".into()), (13..18, "1".into())]);
    }

    fn find(text: &str, group: bool) -> Option<(Trigger, usize, String)> {
        query(text, text.len(), group).map(|q| (q.kind, q.start, q.text))
    }

    #[test]
    fn blanks_are_filled_once_and_other_braces_stay() {
        let with = |name: &str| match name {
            "name" => "Lena".to_owned(),
            "clipboard" => "{name} {cursor}".into(),
            other => format!("<{other}>"),
        };
        let full = |text: &str| fill(text, with);
        assert_eq!(full("Hi {name}, it is {TIME}.").text, "Hi Lena, it is <time>.");
        assert_eq!(full("{clipboard}!").text, "{name} {cursor}!", "what was copied is not a snippet");
        for plain in ["", "no blanks", "{", "}", "{}", "{ name }", "{names}", "{name", "fn main() { name }", "é{ß}"] {
            assert_eq!(full(plain), Filled { text: plain.into(), ..Default::default() });
        }
        let two = full("Dear {name},\n{cursor}\n{cursor}Bye {{name}}");
        assert_eq!((two.text.as_str(), two.cursor), ("Dear Lena,\n\nBye {Lena}", Some(11)));
        assert_eq!(two.put.iter().map(|r| &two.text[r.clone()]).collect::<Vec<_>>(), ["Lena", "Lena"]);
        assert_eq!(BLANKS.map(|(name, _)| blanks(&format!("{{{name}}}")).len()), [1; 5]);
    }

    #[test]
    fn people_are_addressed_by_their_first_name() {
        for (name, first) in [("Lena Vos", "Lena"), ("🏔 Tomasz Zieliński", "Tomasz"), ("+31 6 1234", ""), ("مريم خليل", "مريم"), ("", "")] {
            assert_eq!(addressed(name), first);
        }
    }

    #[test]
    fn popups_open_for_the_right_words() {
        assert_eq!(find("hey @ma", true), Some((Trigger::Mention, 4, "ma".into())));
        assert_eq!(find("@", true), Some((Trigger::Mention, 0, String::new())));
        assert_eq!(find("@Maya de", true), Some((Trigger::Mention, 0, "Maya de".into())));
        assert_eq!(find("hey @ma", false), None);
        assert_eq!(find("mail@ma", true), None);
        assert_eq!(find("ok :sm", false), Some((Trigger::Emoji, 3, "sm".into())));
        for not in ["ok :s", "at 10:30", "see: this", ":) ok", "http://a", ":-) "] {
            assert_eq!(find(not, false), None, "{not}");
        }
        assert_eq!(find("/ad", false), Some((Trigger::Snippet, 0, "ad".into())));
        assert_eq!(find("/", false), Some((Trigger::Snippet, 0, String::new())));
        assert_eq!(find("/ad now", false), None);
        assert_eq!(find("and/or", false), None);
    }

    #[test]
    fn the_word_at_the_cursor_counts_not_the_end() {
        assert_eq!(query(":smile later", 6, false).map(|q| q.text), Some("smile".into()));
        assert_eq!(query("é", 1, false), None);
    }
}
