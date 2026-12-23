//! How well a name fits what was typed.

use std::ops::Range;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Match {
    pub score: i32,
    /// The matched characters as byte ranges of the text, for drawing them marked.
    pub ranges: Vec<Range<usize>>,
}

/// Accents rarely get typed: "zielinski" should find "Zieliński".
fn fold(c: char) -> char {
    let c = c.to_lowercase().next().unwrap_or(c);
    match c {
        'à'..='å' | 'ā' | 'ă' | 'ą' => 'a',
        'ç' | 'ć' | 'č' => 'c',
        'ď' | 'đ' => 'd',
        'è'..='ë' | 'ē' | 'ė' | 'ę' | 'ě' => 'e',
        'ğ' => 'g',
        'ì'..='ï' | 'ī' | 'ı' => 'i',
        'ł' => 'l',
        'ñ' | 'ń' | 'ň' => 'n',
        'ò'..='ö' | 'ø' | 'ō' | 'ő' => 'o',
        'ř' => 'r',
        'ś' | 'š' | 'ş' | 'ș' => 's',
        'ť' | 'ț' | 'ţ' => 't',
        'ù'..='ü' | 'ū' | 'ů' | 'ű' => 'u',
        'ý' | 'ÿ' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        c => c,
    }
}

/// `None` when `query` does not fit. The start of the text beats the start of a word, which beats the
/// middle of one, which beats letters that are merely in order.
pub fn score(text: &str, query: &str) -> Option<Match> {
    let want: Vec<char> = query.chars().filter(|c| !c.is_whitespace()).map(fold).collect();
    let spaced: Vec<char> = query.trim().chars().map(fold).collect();
    if want.is_empty() {
        return None;
    }
    let have: Vec<(usize, char)> = text.char_indices().map(|(i, c)| (i, fold(c))).collect();
    let starts = |i: usize| i == 0 || !have[i - 1].1.is_alphanumeric();
    let ends = |i: usize| have.get(i + 1).map_or(text.len(), |c| c.0);
    // Between equals the shorter text is the closer one.
    let long = (have.len() as i32).min(60);

    let mut whole: Option<(i32, usize)> = None;
    for i in 0..(have.len() + 1).saturating_sub(spaced.len()) {
        if have[i..i + spaced.len()].iter().map(|c| c.1).eq(spaced.iter().copied()) {
            let s = match i {
                0 => 1000,
                i if starts(i) => 800,
                _ => 500,
            };
            if whole.is_none_or(|(best, _)| s > best) {
                whole = Some((s, i));
            }
        }
    }
    if let Some((s, i)) = whole {
        return Some(Match { score: s - long, ranges: vec![have[i].0..ends(i + spaced.len() - 1)] });
    }

    // Letters in order, going to the next word's start when it has the letter: "kb" finds "Klaas de Boer".
    let mut at = vec![];
    let mut from = 0;
    for &c in &want {
        let next = at.last().is_some_and(|&l: &usize| have.get(l + 1).is_some_and(|h| h.1 == c));
        let i = if next {
            from
        } else {
            let word = (from..have.len()).find(|&i| have[i].1 == c && starts(i));
            word.or_else(|| (from..have.len()).find(|&i| have[i].1 == c))?
        };
        at.push(i);
        from = i + 1;
    }
    let runs = at.windows(2).filter(|w| w[1] == w[0] + 1).count() as i32;
    let words = at.iter().filter(|&&i| starts(i)).count() as i32;
    // Scattered letters fit almost anything, so most must continue a run or begin a word.
    if !starts(at[0]) || (runs + words) * 4 < want.len() as i32 * 3 {
        return None;
    }
    let mut ranges: Vec<Range<usize>> = vec![];
    for &i in &at {
        match ranges.last_mut() {
            Some(r) if r.end == have[i].0 => r.end = ends(i),
            _ => ranges.push(have[i].0..ends(i)),
        }
    }
    Some(Match { score: 200 + 12 * words + 6 * runs - long, ranges })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn points(text: &str, query: &str) -> i32 {
        score(text, query).map_or(i32::MIN, |m| m.score)
    }

    #[test]
    fn prefix_beats_word_start_beats_middle_beats_scattered() {
        let q = "ma";
        assert!(points("Mam", q) > points("Sofia Marchetti", q));
        assert!(points("Sofia Marchetti", q) > points("Kwame", q));
        assert!(points("Kwame", "wam") > points("Wild and mild", "wam"));
        assert!(points("Mam", q) > points("Mateus Carvalho", q));
    }

    #[test]
    fn letters_of_words_match_and_are_marked() {
        let m = score("Tomasz Zieliński", "tz").unwrap();
        assert_eq!(m.ranges, vec![0..1, 7..8]);
        assert!(score("Keyboard shortcuts", "keysh").is_some());
        assert!(score("Appearance studio", "xq").is_none());
        assert!(score("Hendrik Bakker (landlord)", "erod").is_none());
    }

    #[test]
    fn accents_and_case_do_not_matter() {
        let m = score("Tomasz Zieliński", "ZIELIN").unwrap();
        assert_eq!(&"Tomasz Zieliński"[m.ranges[0].clone()], "Zieliń");
        assert!(score("Ödön", "odon").is_some());
    }

    #[test]
    fn nothing_and_too_much_do_not_match() {
        assert!(score("Lena", "  ").is_none());
        assert!(score("Lena", "lena vos").is_none());
        assert!(score("", "a").is_none());
    }
}
