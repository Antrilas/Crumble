//! GIFs, Sticker und Memes von Klipy.
//!
//! Klipy verlangt, dass jede App selbst dort anfragt und die Bilder von dort lädt. Unser Server
//! kommt darum nicht vor, und gesendet wird nur die Adresse: `[KLIPY 498x280 Titel](https://…)`.
//! Ältere Versionen der App zeigen das als Link.

use std::collections::HashMap;
use std::fmt::Write;

use audio::device::Error;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::web;

const API: &str = "https://api.klipy.com/api/v1/";
/// Steht nie im Quelltext, siehe `build.rs`.
const KEY: Option<&str> = option_env!("KLIPY_KEY");
const PER_PAGE: u32 = 24;
const MAX_ANSWER: usize = 4 << 20;
const MAX_PICTURE: usize = 10_000_000;
const MAX_SIDE: u32 = 8192;
const START: &str = "[KLIPY ";

/// In der Reihenfolge der Reiter.
const KINDS: [&str; 3] = ["gifs", "stickers", "static-memes"];

/// Ein Bild, wie es in Nachrichten steht.
#[derive(Clone, PartialEq, Debug)]
pub struct Picture {
    pub url: String,
    pub width: u32,
    pub height: u32,
    pub title: String,
}

/// Ein Treffer der Suche: klein für die Auswahl, größer für den Chat.
#[derive(Clone, PartialEq, Debug)]
pub struct Hit {
    pub small: Picture,
    pub large: Picture,
}

/// Zum Ausprobieren an einem eigenen Webserver, nie in der ausgelieferten App.
fn test_server() -> Option<String> {
    match cfg!(debug_assertions) {
        true => std::env::var("CRUMBLE_KLIPY").ok(),
        false => None,
    }
}

fn base() -> Option<String> {
    test_server().or_else(|| {
        let key = KEY.filter(|key| !key.is_empty())?;
        Some(format!("{API}{key}/"))
    })
}

/// Ohne Schlüssel gibt es keine Suche, erhaltene Bilder sind trotzdem zu sehen.
pub fn is_available() -> bool {
    base().is_some()
}

#[derive(Deserialize)]
struct Envelope<T> {
    data: T,
}

#[derive(Deserialize)]
struct Page {
    data: Vec<Value>,
    #[serde(default)]
    has_next: bool,
}

#[derive(Deserialize)]
struct Item {
    #[serde(default)]
    title: String,
    #[serde(default, rename = "type")]
    kind: String,
    /// Nach Größe, dann nach Format.
    file: HashMap<String, Option<HashMap<String, Option<Media>>>>,
}

#[derive(Deserialize)]
struct Media {
    url: String,
    width: u32,
    height: u32,
}

#[derive(Deserialize)]
struct Categories {
    categories: Vec<Category>,
}

#[derive(Deserialize)]
struct Category {
    category: String,
    query: String,
}

impl Item {
    fn picture(&self, sizes: &[&str]) -> Option<Picture> {
        let formats = ["webp", "gif", "png", "jpg"];
        let found = sizes.iter().find_map(|size| {
            let files = self.file.get(*size)?.as_ref()?;
            formats.iter().find_map(|f| files.get(*f)?.as_ref())
        })?;
        let picture = Picture {
            url: found.url.clone(),
            width: found.width,
            height: found.height,
            title: plain(&self.title),
        };
        // Nur was auch beim Empfänger ankommt.
        (parse(&picture.message()).as_ref() == Some(&picture)).then_some(picture)
    }
}

fn hits(page: Page) -> Vec<Hit> {
    let items = page.data.into_iter();
    // Fremdes wie Werbung hat keine Bilder dieser Art.
    let items = items.filter_map(|item| serde_json::from_value::<Item>(item).ok());
    let hits = items.filter_map(|item| {
        Some(Hit {
            small: item.picture(&["sm", "xs", "md", "hd"])?,
            // Memes bewegen sich nicht und sind auch groß noch klein genug zum Laden.
            large: match item.kind == "static_meme" {
                true => item.picture(&["hd", "md", "sm", "xs"])?,
                false => item.picture(&["md", "hd", "sm", "xs"])?,
            },
        })
    });
    hits.collect()
}

fn ask<T: DeserializeOwned>(kind: usize, path: &str) -> Result<T, Error> {
    let base = base().ok_or("There is no key for KLIPY")?;
    let kind = KINDS.get(kind).ok_or("Unknown kind")?;
    let data = web::get(&format!("{base}{kind}/{path}"), MAX_ANSWER)?;
    let answer: Envelope<T> =
        serde_json::from_slice(&data).map_err(|_| "KLIPY sent an unexpected answer")?;
    Ok(answer.data)
}

/// Eine Seite Treffer, ohne Suchwort das gerade Beliebte. Dazu, ob es weitere Seiten gibt.
pub fn search(kind: usize, query: &str, page: u32) -> Result<(Vec<Hit>, bool), Error> {
    let options = format!("page={page}&per_page={PER_PAGE}&content_filter=medium");
    let path = match query.trim() {
        "" => format!("trending?{options}"),
        query => format!("search?q={}&{options}", escape(query)),
    };
    let page: Page = ask(kind, &path)?;
    let more = page.has_next;
    Ok((hits(page), more))
}

/// Name und Suchwort der Vorschläge.
pub fn categories(kind: usize) -> Result<Vec<(String, String)>, Error> {
    let answer: Categories = ask(kind, "categories")?;
    let all = answer.categories.into_iter();
    Ok(all.map(|c| (c.category, c.query)).collect())
}

pub fn load(url: &str) -> Result<Vec<u8>, Error> {
    match is_trusted(url) {
        true => web::get(url, MAX_PICTURE),
        false => Err("Unknown address".into()),
    }
}

fn escape(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' => out.push(b as char),
            _ => {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

/// Ohne Zeichen, die in Markdown etwas bedeuten.
fn plain(title: &str) -> String {
    let keep = |c: char| c.is_alphanumeric() || " ,.!?'-".contains(c);
    let title: String = title
        .chars()
        .map(|c| if keep(c) { c } else { ' ' })
        .collect();
    let words: Vec<_> = title.split_whitespace().collect();
    words
        .join(" ")
        .chars()
        .take(80)
        .collect::<String>()
        .trim()
        .into()
}

/// Die App lädt sonst von jeder Adresse, die ihr jemand schickt, und verriete dabei die eigene.
fn is_trusted(url: &str) -> bool {
    if !url
        .bytes()
        .all(|b| b.is_ascii_graphic() && !b"()<>\\\"".contains(&b))
    {
        return false;
    }
    if test_server().is_some_and(|server| url.starts_with(&server)) {
        return true;
    }
    let Some((host, _)) = url.strip_prefix("https://").and_then(|u| u.split_once('/')) else {
        return false;
    };
    let is_name = host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b));
    is_name && host.ends_with(".klipy.com")
}

impl Picture {
    pub fn message(&self) -> String {
        let (width, height) = (self.width, self.height);
        let label = format!("{width}x{height} {}", self.title);
        format!("{START}{}]({})", label.trim_end(), self.url)
    }
}

/// Erkennt eine Nachricht, die nur aus einem Bild von Klipy besteht.
pub fn parse(message: &str) -> Option<Picture> {
    let rest = message.strip_prefix(START)?.strip_suffix(')')?;
    let (label, url) = rest.split_once("](")?;
    let (size, title) = label.split_once(' ').unwrap_or((label, ""));
    let (width, height) = size.split_once('x')?;
    let (width, height) = (width.parse().ok()?, height.parse().ok()?);
    let sides = 1..=MAX_SIDE;
    let valid = sides.contains(&width) && sides.contains(&height) && is_trusted(url);
    valid.then(|| Picture {
        url: url.into(),
        width,
        height,
        title: title.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_become_messages_and_back() {
        let answer = r#"{"result":true,"data":{"has_next":true,"current_page":1,"data":[
            {"type":"ad","content":"<iframe>","width":1,"height":2},
            {"id":1,"slug":"a","title":"Cat [very] *mad*","type":"gif","file":{
                "hd":null,
                "md":{"gif":{"url":"https://static.klipy.com/a/b.gif","width":498,"height":280,"size":9}},
                "sm":{"gif":{"url":"https://static.klipy.com/s.gif","width":220,"height":124,"size":9},
                      "webp":{"url":"https://static.klipy.com/s.webp?x=1","width":220,"height":124,"size":9}}}},
            {"title":"fremd","file":{"md":{"gif":{"url":"https://example.com/a.gif","width":9,"height":9}}}}
        ]}}"#;
        let page: Envelope<Page> = serde_json::from_str(answer).unwrap();
        assert!(page.data.has_next);
        let found = hits(page.data);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].small.url, "https://static.klipy.com/s.webp?x=1");
        let message = found[0].large.message();
        assert_eq!(
            message,
            "[KLIPY 498x280 Cat very mad](https://static.klipy.com/a/b.gif)"
        );
        assert_eq!(parse(&message).as_ref(), Some(&found[0].large));
    }

    #[test]
    fn only_klipy_is_trusted() {
        for url in [
            "http://static.klipy.com/a.gif",
            "https://klipy.com.example.org/a.gif",
            "https://evilklipy.com/a.gif",
            "https://a@example.org/.klipy.com/a.gif",
            "https://example.org:1.klipy.com/a.gif",
            "https://static.klipy.com",
            "https://static.klipy.com/a) x",
        ] {
            assert_eq!(parse(&format!("[KLIPY 9x9]({url})")), None, "{url}");
        }
        let good = "[KLIPY 9x9](https://static.klipy.com/a.gif)";
        assert!(parse(good).is_some());
        assert!(parse(&format!("Text {good}")).is_none());
        assert!(parse("[KLIPY 0x9](https://static.klipy.com/a.gif)").is_none());
        assert_eq!(escape("Käse & Keks"), "K%C3%A4se%20%26%20Keks");
    }
}
