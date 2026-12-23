//! Was sich in welcher Version geändert hat, aus `CHANGELOG.md`.
//!
//! Die Datei steckt in der EXE und liegt als `notes.md` bei jedem Release, damit die App schon
//! vor dem Neustart zeigen kann, was die neue Version bringt.

pub const BUILT_IN: &str = include_str!("../../../CHANGELOG.md");

#[derive(PartialEq, Debug)]
pub struct Release<'a> {
    pub version: &'a str,
    pub changes: Vec<&'a str>,
}

/// Jede Version beginnt mit `## `, jede Änderung mit `- `. Alles andere bleibt unbeachtet.
pub fn parse(text: &str) -> Vec<Release<'_>> {
    let mut releases: Vec<Release> = Vec::new();
    for line in text.lines() {
        if let Some(version) = line.strip_prefix("## ") {
            releases.push(Release {
                version: version.trim(),
                changes: Vec::new(),
            });
        } else if let (Some(change), Some(release)) = (line.strip_prefix("- "), releases.last_mut())
        {
            release.changes.push(change.trim());
        }
    }
    releases.retain(|r| !r.changes.is_empty());
    releases
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_and_changes_are_found() {
        let text = "# Title\r\n- lost\r\n## 1.1.0\r\n- One\r\n- Two\r\n\r\n## 1.0.0\r\n";
        let expected = Release {
            version: "1.1.0",
            changes: vec!["One", "Two"],
        };
        assert_eq!(parse(text), [expected]);
        assert!(parse("<html>404</html>").is_empty());
        assert!(!parse(BUILT_IN).is_empty());
    }
}
