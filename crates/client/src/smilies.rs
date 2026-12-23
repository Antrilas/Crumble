//! Die eigenen Smilies. In Nachrichten stehen sie als `:happy:`, angezeigt werden sie als Zeichen
//! der Schrift `ui/smilies.ttf`.

use std::ops::RangeInclusive;

/// Name und Kürzel. Die Reihenfolge ist die in `ui/smilies.py`.
pub const SMILIES: [(&str, &str); 40] = [
    ("happy", ":)"),
    ("laugh", ":D"),
    ("tears", ""),
    ("wink", ";)"),
    ("tongue", ":P"),
    ("love", "<3"),
    ("kiss", ":*"),
    ("cool", ""),
    ("sad", ":("),
    ("cry", ":'("),
    ("angry", ">:("),
    ("wow", ":O"),
    ("think", ""),
    ("meh", ":|"),
    ("sleepy", ""),
    ("sick", ""),
    ("party", ""),
    ("shy", ""),
    ("bitten", ""),
    ("milk", ""),
    ("stars", ""),
    ("dizzy", ""),
    ("eyeroll", ""),
    ("googly", ""),
    ("puppy", ""),
    ("suspicious", ""),
    ("dead", "X("),
    ("clown", ":o)"),
    ("pig", ""),
    ("liar", ""),
    ("snotty", ""),
    ("disguise", ""),
    ("look", ""),
    ("stare", ""),
    ("crosseyed", ""),
    ("glare", ""),
    ("tired", ""),
    ("teary", ""),
    ("bloodshot", ""),
    ("cateyes", ""),
];

/// Ein Bereich, den keine andere Schrift belegt.
const FIRST: char = '\u{F0000}';
const RANGE: RangeInclusive<char> = FIRST..='\u{F0027}';

/// Mehr Smilies auf einmal erscheinen nicht groß.
const MAX_BIG: usize = 10;

pub fn character(index: usize) -> char {
    char::from_u32(FIRST as u32 + index as u32).unwrap_or(FIRST)
}

/// Der Smiley am Anfang von `text`: seine Nummer und wie viele Bytes er belegt. `before` ist das
/// Zeichen davor. Kürzel gelten nur zwischen Leerzeichen, sonst träfe es auch `(siehe 1:)`.
pub fn at(text: &str, before: Option<char>) -> Option<(usize, usize)> {
    if let Some(rest) = text.strip_prefix(':')
        && let Some(end) = rest.find(':')
        && let Some(i) = SMILIES.iter().position(|s| s.0 == &rest[..end])
    {
        return Some((i, end + 2));
    }
    if before.is_some_and(|c| !c.is_whitespace()) {
        return None;
    }
    let word = &text[..text.find(char::is_whitespace).unwrap_or(text.len())];
    let is_word = |s: &(&str, &str)| !word.is_empty() && s.1.eq_ignore_ascii_case(word);
    Some((SMILIES.iter().position(is_word)?, word.len()))
}

/// Zerlegt Text an den Smilies.
pub fn split(text: &str) -> Vec<Result<usize, &str>> {
    let (mut parts, mut start, mut i) = (Vec::new(), 0, 0);
    while let Some(c) = text[i..].chars().next() {
        let Some((smiley, length)) = at(&text[i..], text[..i].chars().next_back()) else {
            i += c.len_utf8();
            continue;
        };
        if start < i {
            parts.push(Err(&text[start..i]));
        }
        parts.push(Ok(smiley));
        i += length;
        start = i;
    }
    if start < text.len() {
        parts.push(Err(&text[start..]));
    }
    parts
}

/// Stelle, Länge und Nummer jedes Smileys, gezählt wie Windows in UTF-16.
pub fn positions(text: &str) -> Vec<(i32, i32, usize)> {
    let units = |text: &str| text.encode_utf16().count() as i32;
    let (mut found, mut at, mut i) = (Vec::new(), 0, 0);
    for part in split(text) {
        let bytes = match part {
            Err(text) => text.len(),
            Ok(_) => {
                let before = text[..i].chars().next_back();
                self::at(&text[i..], before).map_or(0, |(_, length)| length)
            }
        };
        let size = units(&text[i..i + bytes]);
        if let Ok(index) = part {
            found.push((at, size, index));
        }
        at += size;
        i += bytes;
    }
    found
}

/// Ob der Text nur aus wenigen Smilies und Emojis besteht.
pub fn is_only_smilies(text: &str) -> bool {
    let mut count = 0;
    let fits = split(text).into_iter().all(|part| match part {
        Ok(_) => {
            count += 1;
            true
        }
        Err(text) => text.chars().all(|c| {
            let is_emoji = matches!(c, '\u{2600}'..='\u{27BF}' | '\u{1F000}'..='\u{1FAFF}');
            count += is_emoji as usize;
            // Verbinder und Zusätze innerhalb eines Emojis.
            is_emoji || c.is_whitespace() || matches!(c, '\u{200D}' | '\u{FE0F}')
        }),
    });
    fits && (1..=MAX_BIG).contains(&count)
}

/// Kein Name und kein Text soll wie ein Smiley aussehen können, ohne einer zu sein.
pub fn is_reserved(c: char) -> bool {
    RANGE.contains(&c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smilies_are_found_in_text() {
        assert_eq!(
            split("hi :) ok:milk::love:! (1:)"),
            [Err("hi "), Ok(0), Err(" ok"), Ok(19), Ok(5), Err("! (1:)")]
        );
        assert_eq!(split(":p"), [Ok(4)]);
        for text in ["12:30:15", ":nope:", "a:)", "", "::"] {
            assert!(split(text).iter().all(Result::is_err), "{text}");
        }
        assert_eq!(positions("👋 :) x:milk:"), [(3, 2, 0), (7, 6, 19)]);
        assert_eq!(character(SMILIES.len() - 1), *RANGE.end());
    }

    #[test]
    fn only_smilies_are_big() {
        for text in [":)", " :milk: 👍🏽 ", "❤️"] {
            assert!(is_only_smilies(text), "{text}");
        }
        for text in ["", " ", ":) ok", "👍 1", &":milk:".repeat(11)] {
            assert!(!is_only_smilies(text), "{text}");
        }
    }
}
