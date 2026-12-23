//! Das Markdown des Chats: fett, kursiv, durchgestrichen, Überschriften, Listen und Adressen.
//!
//! Anders als üblich bleibt jeder Zeilenumbruch einer. Editor und Anzeige nutzen beide diese
//! Zeilen, darum sieht beim Schreiben alles so aus wie nachher im Chat.

use crate::smilies;

/// Überschrift „4“: eine Nachricht nur aus Smilies.
pub const BIG: u8 = 4;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Kind {
    #[default]
    Text,
    /// Stufe 1 bis 3.
    Heading(u8),
    Bullet,
    Number(u32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    pub text: String,
    pub style: Style,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    pub kind: Kind,
    pub spans: Vec<Span>,
}

/// Ein Stück einer Nachricht in einheitlicher Schriftgröße.
#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    /// 0 ist normaler Text.
    pub heading: u8,
    /// Für `StyledText::from_markdown`, alles Übrige ist maskiert.
    pub markdown: String,
}

impl Line {
    pub fn text(&self) -> String {
        self.spans.iter().map(|s| &s.text[..]).collect()
    }

    pub fn push(&mut self, text: &str, style: Style) {
        match self.spans.last_mut() {
            _ if text.is_empty() => {}
            Some(last) if last.style == style => last.text.push_str(text),
            _ => self.spans.push(Span {
                text: text.into(),
                style,
            }),
        }
    }
}

pub fn parse(markdown: &str) -> Vec<Line> {
    markdown.split('\n').map(parse_line).collect()
}

fn parse_line(line: &str) -> Line {
    let line = line.trim_end_matches('\r');
    let (kind, rest) = prefix(line);
    Line {
        kind,
        spans: parse_spans(rest),
    }
}

fn prefix(line: &str) -> (Kind, &str) {
    for (mark, kind) in [
        ("# ", Kind::Heading(1)),
        ("## ", Kind::Heading(2)),
        ("### ", Kind::Heading(3)),
        ("- ", Kind::Bullet),
        ("* ", Kind::Bullet),
    ] {
        if let Some(rest) = line.strip_prefix(mark) {
            return (kind, rest);
        }
    }
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    if (1..=6).contains(&digits)
        && let Some(rest) = line[digits..].strip_prefix(". ")
    {
        return (Kind::Number(line[..digits].parse().unwrap_or(1)), rest);
    }
    (Kind::Text, line)
}

#[derive(Clone, Copy, PartialEq)]
enum Mark {
    Bold,
    Italic,
    Strike,
}

enum Piece<'a> {
    Text(&'a str),
    /// Zeichen, die einen Stil an- oder ausschalten, und ob es ein Gegenstück gibt.
    Mark(Mark, &'a str, bool),
}

fn parse_spans(text: &str) -> Vec<Span> {
    let mut pieces: Vec<Piece> = Vec::new();
    // Offene Marken: Art, benutztes Zeichen und Stelle in `pieces`.
    let mut open: Vec<(Mark, char, usize)> = Vec::new();
    let (mut i, mut start) = (0, 0);
    while let Some(c) = text[i..].chars().next() {
        let before = text[..i].chars().next_back();
        let is_start = !before.is_some_and(char::is_alphanumeric);
        if is_start && let Some(length) = url_length(&text[i..]) {
            i += length;
            continue;
        }
        if c == '\\' && text[i + 1..].starts_with(|c: char| c.is_ascii_punctuation()) {
            pieces.push(Piece::Text(&text[start..i]));
            start = i + 1;
            i += 2;
            continue;
        }
        let run = text[i..].chars().take_while(|other| *other == c).count();
        let is_open = |mark| open.iter().any(|o| o.0 == mark && o.1 == c);
        let mark = match (c, run) {
            ('~', 2..) => Mark::Strike,
            ('*' | '_', 1..) if is_open(Mark::Bold) && run >= 2 => Mark::Bold,
            ('*' | '_', 1..) if is_open(Mark::Italic) => Mark::Italic,
            ('*' | '_', 2..) => Mark::Bold,
            ('*' | '_', 1) => Mark::Italic,
            _ => {
                i += c.len_utf8();
                continue;
            }
        };
        let length = if mark == Mark::Italic { 1 } else { 2 };
        // Bei `***` zählt, was hinter allen Zeichen steht.
        let after = text[i + run..].chars().next();
        let first = text[..i].trim_end_matches(c).chars().next_back();
        // Unterstriche mitten im Wort gehören zum Wort.
        let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
        let space = |c: Option<char>| c.is_none_or(char::is_whitespace);
        let position = open.iter().rposition(|o| o.0 == mark && o.1 == c);
        if let Some(position) = position
            && !space(first)
            && !(c == '_' && word(after))
        {
            pieces.push(Piece::Text(&text[start..i]));
            let (_, _, opener) = open.remove(position);
            if let Piece::Mark(_, _, matched) = &mut pieces[opener] {
                *matched = true;
            }
            pieces.push(Piece::Mark(mark, &text[i..i + length], true));
        } else if position.is_none() && !space(after) && !(c == '_' && word(first)) {
            pieces.push(Piece::Text(&text[start..i]));
            open.push((mark, c, pieces.len()));
            pieces.push(Piece::Mark(mark, &text[i..i + length], false));
        } else {
            i += length;
            continue;
        }
        i += length;
        start = i;
    }
    pieces.push(Piece::Text(&text[start..]));

    let (mut line, mut style) = (Line::default(), Style::default());
    for piece in pieces {
        match piece {
            Piece::Text(text) | Piece::Mark(_, text, false) => line.push(text, style),
            Piece::Mark(Mark::Bold, ..) => style.bold = !style.bold,
            Piece::Mark(Mark::Italic, ..) => style.italic = !style.italic,
            Piece::Mark(Mark::Strike, ..) => style.strike = !style.strike,
        }
    }
    line.spans
}

/// Länge einer Internetadresse am Anfang von `text`.
fn url_length(text: &str) -> Option<usize> {
    let scheme = ["https://", "http://"]
        .into_iter()
        .find(|s| text.starts_with(s))?;
    let end = text.find(|c: char| c.is_whitespace() || c.is_control() || "<>\"`\\".contains(c));
    let url = &text[..end.unwrap_or(text.len())];
    // Satzzeichen am Ende gehören zum Satz, eine Klammer nur, wenn sie darin aufging.
    let mut url = url.trim_end_matches(|c| ".,;:!?*_~'".contains(c));
    if url.ends_with(')') && !url.contains('(') {
        url = url.trim_end_matches(')');
    }
    (url.len() > scheme.len()).then_some(url.len())
}

pub fn write(lines: &[Line]) -> String {
    let lines: Vec<_> = lines.iter().map(write_line).collect();
    lines.join("\n")
}

fn write_line(line: &Line) -> String {
    let mut out = match line.kind {
        Kind::Text => String::new(),
        Kind::Heading(level) => format!("{} ", "#".repeat(level.clamp(1, 3) as usize)),
        Kind::Bullet => "- ".into(),
        Kind::Number(n) => format!("{n}. "),
    };
    let start = out.len();
    let mut style = Style::default();
    for span in &line.spans {
        // Leerraum am Rand gehört nach außen, sonst gelten die Zeichen nicht.
        let inner = span.text.trim();
        if inner.is_empty() {
            out.push_str(&switch(&mut style, Style::default()));
            out.push_str(&span.text);
            continue;
        }
        let begin = span.text.len() - span.text.trim_start().len();
        if begin > 0 {
            out.push_str(&switch(&mut style, Style::default()));
            out.push_str(&span.text[..begin]);
        }
        out.push_str(&switch(&mut style, span.style));
        escape(inner, &mut out);
        let rest = &span.text[begin + inner.len()..];
        if !rest.is_empty() {
            out.push_str(&switch(&mut style, Style::default()));
            out.push_str(rest);
        }
    }
    out.push_str(&switch(&mut style, Style::default()));
    // Normaler Text, der wie eine Überschrift oder Liste anfängt.
    if line.kind == Kind::Text {
        let (kind, rest) = prefix(&out[start..]);
        if kind != Kind::Text {
            // Vor dem Punkt der Nummer oder vor dem ersten Zeichen.
            let mark = out.len() - rest.len() - 2;
            let at = if matches!(kind, Kind::Number(_)) {
                mark
            } else {
                start
            };
            out.insert(at, '\\');
        }
    }
    out
}

/// Zeichen für den Wechsel zwischen zwei Stilen. Schließt zuerst alles, das ist immer eindeutig.
fn switch(from: &mut Style, to: Style) -> String {
    if *from == to {
        return String::new();
    }
    let marks = |s: Style| [(s.strike, "~~"), (s.bold, "**"), (s.italic, "_")];
    let mut out = String::new();
    for (on, mark) in marks(*from).into_iter().rev() {
        out.push_str(if on { mark } else { "" });
    }
    for (on, mark) in marks(to) {
        out.push_str(if on { mark } else { "" });
    }
    *from = to;
    out
}

fn escape(text: &str, out: &mut String) {
    let mut i = 0;
    while let Some(c) = text[i..].chars().next() {
        let before = text[..i].chars().next_back();
        if !before.is_some_and(char::is_alphanumeric)
            && let Some(length) = url_length(&text[i..])
        {
            out.push_str(&text[i..i + length]);
            i += length;
            continue;
        }
        let after = text[i + c.len_utf8()..].chars().next();
        let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
        let space = |c: Option<char>| c.is_some_and(char::is_whitespace);
        let special = match c {
            '\\' => after.is_none_or(|c| c.is_ascii_punctuation()),
            '*' => !(space(before) && space(after)),
            '_' => !(word(before) && word(after)) && !(space(before) && space(after)),
            '~' => before == Some('~') || after.is_none_or(|c| c == '~'),
            _ => false,
        };
        if special {
            out.push('\\');
        }
        out.push(c);
        i += c.len_utf8();
    }
}

/// Teilt eine Nachricht in Stücke für die Anzeige.
pub fn blocks(markdown: &str) -> Vec<Block> {
    let lines = parse(markdown);
    let mut blocks: Vec<Block> = Vec::new();
    if let [line] = &lines[..]
        && line.kind == Kind::Text
        && smilies::is_only_smilies(&line.text())
    {
        return vec![Block {
            heading: BIG,
            markdown: display(line),
        }];
    }
    for line in lines {
        let heading = match line.kind {
            Kind::Heading(level) => level,
            _ => 0,
        };
        let text = display(&line);
        match blocks.last_mut() {
            Some(last) if last.heading == 0 && heading == 0 => {
                last.markdown.push_str("\n\n");
                last.markdown.push_str(&text);
            }
            _ => blocks.push(Block {
                heading,
                markdown: text,
            }),
        }
    }
    blocks
}

/// Unsichtbar und für Markdown ein gewöhnliches Zeichen. Trennt Sternchen von Satzzeichen, neben
/// denen sie sonst nicht gälten.
const JOINER: char = '\u{2060}';
/// Eine leere Zeile verschwände sonst.
const EMPTY: &str = "\u{a0}";

fn display(line: &Line) -> String {
    let mut out = match line.kind {
        Kind::Bullet => "\u{a0}\u{a0}•\u{a0}\u{a0}".into(),
        Kind::Number(n) => format!("\u{a0}\u{a0}{n}\\.\u{a0}"),
        _ => String::new(),
    };
    if line.text().trim().is_empty() {
        out.push_str(EMPTY);
        return out;
    }
    for span in &line.spans {
        let inner = span.text.trim();
        let begin = span.text.len() - span.text.trim_start().len();
        // Leerzeichen am Zeilenanfang wären sonst weg oder machten daraus Code.
        let space = |text: &str| text.replace(char::is_whitespace, "\u{a0}");
        match out.is_empty() {
            true => out.push_str(&space(&span.text[..begin])),
            false => out.push_str(&span.text[..begin]),
        }
        let marks: String = [
            (span.style.strike, "~~"),
            (
                span.style.bold || matches!(line.kind, Kind::Heading(_)),
                "**",
            ),
            (span.style.italic, "*"),
        ]
        .into_iter()
        .filter(|(on, _)| *on && !inner.is_empty())
        .flat_map(|(_, mark)| [mark, "\u{2060}"])
        .collect();
        if !marks.is_empty() && !out.is_empty() {
            out.push(JOINER);
        }
        out.push_str(&marks);
        mask(inner, &mut out);
        out.extend(marks.chars().rev());
        out.push_str(&span.text[begin + inner.len()..]);
    }
    out
}

fn mask(text: &str, out: &mut String) {
    let push = |text: &str, out: &mut String| {
        for c in text.chars() {
            if c.is_ascii_punctuation() {
                out.push('\\');
            }
            // Einen Zeilenumbruch gibt es hier nie, andere Steuerzeichen stören nur.
            let hidden = c.is_control() || smilies::is_reserved(c);
            out.push(if hidden { ' ' } else { c });
        }
    };
    let (mut i, mut start) = (0, 0);
    while let Some(c) = text[i..].chars().next() {
        let before = text[..i].chars().next_back();
        if !before.is_some_and(char::is_alphanumeric)
            && let Some(length) = url_length(&text[i..])
        {
            push(&text[start..i], out);
            let url = &text[i..i + length];
            out.push('[');
            push(url, out);
            out.push_str("](<");
            push(url, out);
            out.push_str(">)");
            i += length;
            start = i;
            continue;
        }
        if let Some((smiley, length)) = smilies::at(&text[i..], before) {
            push(&text[start..i], out);
            out.push(smilies::character(smiley));
            i += length;
            start = i;
            continue;
        }
        i += c.len_utf8();
    }
    push(&text[start..], out);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Kurzform: b, i und s vor dem Text in eckigen Klammern.
    fn short(line: &Line) -> String {
        let spans = line.spans.iter().map(|s| {
            let marks = [
                (s.style.bold, 'b'),
                (s.style.italic, 'i'),
                (s.style.strike, 's'),
            ];
            let marks: String = marks.iter().filter(|m| m.0).map(|m| m.1).collect();
            format!("{marks}[{}]", s.text)
        });
        spans.collect()
    }

    #[test]
    fn styles_are_recognized() {
        for (text, expected) in [
            ("a **b** c", "[a ]b[b][ c]"),
            ("*a* _b_ ~~c~~", "i[a][ ]i[b][ ]s[c]"),
            ("***a***", "bi[a]"),
            ("***a** b*", "bi[a]i[ b]"),
            ("**a _b_**", "b[a ]bi[b]"),
            ("**a", "[**a]"),
            ("3 * 4 * 5", "[3 * 4 * 5]"),
            ("snake_case_name", "[snake_case_name]"),
            (r"\*a\* C:\Users", r"[*a* C:\Users]"),
            ("ein ~ und ~~", "[ein ~ und ~~]"),
            ("https://a.b/x_y_*z*!", "[https://a.b/x_y_*z*!]"),
            ("**https://a.b**", "b[https://a.b]"),
            ("ä**ö**ü", "[ä]b[ö][ü]"),
            ("****", "[****]"),
        ] {
            assert_eq!(short(&parse(text)[0]), expected, "{text}");
        }
        let kinds: Vec<_> = parse("# a\n### b\n- c\n12. d\n#e\n1.5\n-")
            .iter()
            .map(|l| l.kind)
            .collect();
        use Kind::*;
        assert_eq!(
            kinds,
            [Heading(1), Heading(3), Bullet, Number(12), Text, Text, Text]
        );
    }

    #[test]
    fn writing_and_reading_is_lossless() {
        let texts = [
            "",
            " ",
            "a",
            "*",
            "**",
            "_x_",
            "~~",
            "a~",
            "~",
            "\\",
            "\\*",
            "# x",
            "- x",
            "* x",
            "1. x",
            "a * b",
            " a ",
            "http://x.y/_a_",
            "x_y",
            "x_",
            "`c`",
            "<b>",
            "ä!",
            "#",
            "12. ",
        ];
        let styles: Vec<_> = (0..8)
            .map(|n| Style {
                bold: n & 1 > 0,
                italic: n & 2 > 0,
                strike: n & 4 > 0,
            })
            .collect();
        for kind in [Kind::Text, Kind::Heading(2), Kind::Bullet, Kind::Number(7)] {
            for a in texts {
                for b in texts {
                    for (n, style) in styles.iter().enumerate() {
                        let mut line = Line {
                            kind,
                            ..Line::default()
                        };
                        line.push(a, *style);
                        line.push(b, styles[(n + 3) % 8]);
                        let text = write(std::slice::from_ref(&line));
                        let read = parse(&text);
                        assert_eq!(read.len(), 1);
                        assert_eq!(read[0].text(), line.text(), "{text:?}");
                        assert_eq!(read[0].kind, kind, "{text:?}");
                    }
                }
            }
        }
        for text in [
            "**fett** und _kursiv_",
            "- a\n- b\n\n1. c",
            "# Titel\nText",
            "~~**_x_**~~",
        ] {
            assert_eq!(write(&parse(text)), text);
        }
    }

    #[test]
    fn display_splits_at_headings_and_masks_the_rest() {
        let found = blocks("a\n\n<b>\n# T\n- x");
        let expected = [(0, "a\n\n\u{a0}\n\n\\<b\\>"), (1, "**\u{2060}T\u{2060}**")];
        for (block, (heading, markdown)) in found.iter().zip(expected) {
            assert_eq!((block.heading, &block.markdown[..]), (heading, markdown));
        }
        assert_eq!(found.len(), 3);
    }
}
