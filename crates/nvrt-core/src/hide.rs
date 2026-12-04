//! The title's own names kept out of what we write.
//!
//! Logs get posted in issues and shared, and the window's caption shows in
//! screenshots and streams. Neither should carry the names of the title a
//! user runs: its folder (often named after the title and its version), its
//! executable's file name, or the names its manifest (`MicrosoftGame.config`,
//! beside the executable) gives it: the package identity, the display name,
//! the publisher's name and the description. Each of them is written as
//! [`NAME`] instead.
//!
//! Nothing of the title is stored here: the names are read at run time, from
//! the executable's path and the user's own manifest ([`title`]), and every
//! line the log writer puts out goes through [`scrub_bytes`] (logging.rs).
//! Matching is ASCII case-insensitive, so `NAME.EXE` in the F1 menu's text
//! and `name.exe` in a path are both found. Before [`title`] is called
//! nothing is changed.
//!
//! shortcut: a name the title builds at run time from pieces (a version
//! string, an abbreviation of its display name) is not known here and is
//! not hidden; only the names above are.

use std::borrow::Cow;
use std::path::Path;
use std::sync::OnceLock;

/// What each of the title's names is written as: its folder, its package
/// identity and display names; its executable is `XboxRetailGame.01.exe`.
pub const NAME: &str = "XboxRetailGame.01";

/// A folder name shorter than this is too likely to be a plain word
/// (`game`, `dump`) to be replaced wherever it appears: only its full path
/// is.
const FOLDER_NAME_MIN: usize = 8;

/// A manifest value shorter than this is not hidden (an executable id such
/// as `Game` would hit unrelated words).
const VALUE_MIN: usize = 5;

/// The manifest's element and attribute pairs that name the title.
const MANIFEST_NAMES: [(&str, &str); 5] = [
    ("Identity", "Name"),
    ("ShellVisuals", "DefaultDisplayName"),
    ("ShellVisuals", "PublisherDisplayName"),
    ("ShellVisuals", "Description"),
    ("Executable", "OverrideDisplayName"),
];

/// One name to hide: the bytes to find (ASCII lower case) and what to write.
#[derive(Debug, PartialEq, Eq)]
struct Rule {
    find: Vec<u8>,
    put: String,
}

static RULES: OnceLock<Vec<Rule>> = OnceLock::new();

/// Hides the names of the title at `exe` (its folder, its file name and its
/// manifest's names) from every line written from now on. The first call
/// wins.
pub fn title(exe: &Path) {
    let manifest = exe.parent().and_then(manifest_text);
    let _ = RULES.set(rules(exe, manifest.as_deref()));
}

/// `text` with the title's names replaced (borrowed when there are none).
pub fn scrub(text: &str) -> Cow<'_, str> {
    match scrub_bytes(text.as_bytes()) {
        Some(bytes) => Cow::Owned(String::from_utf8_lossy(&bytes).into_owned()),
        None => Cow::Borrowed(text),
    }
}

/// `bytes` with the title's names replaced, or `None` when nothing in them
/// is one.
pub fn scrub_bytes(bytes: &[u8]) -> Option<Vec<u8>> {
    replace(RULES.get()?, bytes)
}

fn replace(rules: &[Rule], bytes: &[u8]) -> Option<Vec<u8>> {
    if rules.is_empty() {
        return None;
    }
    let lower = bytes.to_ascii_lowercase();
    let mut out: Option<Vec<u8>> = None;
    let mut copied = 0;
    let mut i = 0;
    while i < lower.len() {
        // Rules are longest first: a full path wins over the folder name in it.
        let hit = rules.iter().find(|r| lower[i..].starts_with(&r.find));
        match hit {
            Some(rule) => {
                let out = out.get_or_insert_with(|| Vec::with_capacity(bytes.len()));
                out.extend_from_slice(&bytes[copied..i]);
                out.extend_from_slice(rule.put.as_bytes());
                i += rule.find.len();
                copied = i;
            }
            None => i += 1,
        }
    }
    let mut out = out?;
    out.extend_from_slice(&bytes[copied..]);
    Some(out)
}

fn rules(exe: &Path, manifest: Option<&str>) -> Vec<Rule> {
    let mut rules = Vec::new();
    let mut add = |find: &str, put: String| {
        let find = find.trim();
        if !find.is_empty() && !find.eq_ignore_ascii_case(&put) {
            rules.push(Rule { find: find.to_ascii_lowercase().into_bytes(), put });
        }
    };
    if let Some(file) = exe.file_name().map(|n| n.to_string_lossy()) {
        add(&file, format!("{NAME}.exe"));
    }
    if let Some(dir) = exe.parent()
        && let Some(folder) = dir.file_name().map(|n| n.to_string_lossy())
    {
        let hidden = dir.with_file_name(NAME);
        let (path, put) = (dir.to_string_lossy(), hidden.to_string_lossy());
        add(&path, put.to_string());
        // As a `Debug` field prints it (`path="D:\\games\\x\\file"`).
        add(&path.replace('\\', "\\\\"), put.replace('\\', "\\\\"));
        add(&path.replace('\\', "/"), put.replace('\\', "/"));
        if folder.trim().len() >= FOLDER_NAME_MIN {
            add(&folder, NAME.to_owned());
        }
    }
    for (element, attribute) in MANIFEST_NAMES {
        if let Some(value) = manifest.and_then(|m| attribute_value(m, element, attribute))
            && value.trim().len() >= VALUE_MIN
        {
            add(&value, NAME.to_owned());
        }
    }
    rules.sort_by(|a, b| b.find.len().cmp(&a.find.len()).then_with(|| a.find.cmp(&b.find)));
    rules.dedup_by(|a, b| a.find == b.find);
    rules
}

/// The manifest beside the executable, whatever the case of its name.
fn manifest_text(dir: &Path) -> Option<String> {
    let entry = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case("MicrosoftGame.config"))?;
    let bytes = std::fs::read(entry.path()).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The value of `attribute` on the first `element` of an XML text, with the
/// predefined entities decoded; quotes inside the tag are respected.
fn attribute_value(xml: &str, element: &str, attribute: &str) -> Option<String> {
    let open = format!("<{element}");
    let mut from = 0;
    let tag = loop {
        let at = from + xml[from..].find(&open)?;
        let after = at + open.len();
        if xml[after..].starts_with(|c: char| c.is_whitespace() || c == '/' || c == '>') {
            let mut quote = None;
            let end = xml[after..].char_indices().find_map(|(i, c)| {
                match (quote, c) {
                    (None, '"' | '\'') => quote = Some(c),
                    (Some(q), c) if c == q => quote = None,
                    (None, '>') => return Some(i),
                    _ => {}
                }
                None
            })?;
            break &xml[after..after + end];
        }
        from = after;
    };
    let mut rest = tag;
    loop {
        let at = rest.find(attribute)?;
        let before = rest[..at].chars().next_back();
        let after = rest[at + attribute.len()..].trim_start();
        rest = &rest[at + attribute.len()..];
        if !before.is_some_and(char::is_whitespace) {
            continue;
        }
        let Some(value) = after.strip_prefix('=') else { continue };
        let value = value.trim_start();
        let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let value = &value[1..];
        let value = &value[..value.find(quote)?];
        return Some(
            value
                .replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&quot;", "\"")
                .replace("&apos;", "'")
                .replace("&amp;", "&"),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str = r#"<?xml version="1.0"?>
<Game configVersion="1">
  <Identity Name="SomePublisher.ABC123" Publisher="CN=1234" Version="1.0.0.0" />
  <ShellVisuals DefaultDisplayName="Example Title &amp; More" PublisherDisplayName="Example Studio"
      Description="Example Title" Square44x44Logo="a > b.png" />
  <ExecutableList>
    <Executable Name="example_master.exe" Id="Game" OverrideDisplayName="Example Title" />
  </ExecutableList>
</Game>"#;

    fn scrubbed(rules: &[Rule], text: &str) -> String {
        replace(rules, text.as_bytes()).map_or_else(|| text.to_owned(), |b| String::from_utf8(b).unwrap())
    }

    #[test]
    fn reads_the_manifest_names() {
        assert_eq!(attribute_value(MANIFEST, "Identity", "Name").as_deref(), Some("SomePublisher.ABC123"));
        assert_eq!(
            attribute_value(MANIFEST, "ShellVisuals", "DefaultDisplayName").as_deref(),
            Some("Example Title & More")
        );
        assert_eq!(attribute_value(MANIFEST, "ShellVisuals", "Description").as_deref(), Some("Example Title"));
        assert_eq!(attribute_value(MANIFEST, "Executable", "OverrideDisplayName").as_deref(), Some("Example Title"));
        // `Name` inside `DefaultDisplayName` is not the attribute `Name`.
        assert_eq!(attribute_value(MANIFEST, "ShellVisuals", "Name"), None);
    }

    #[test]
    fn hides_folder_file_and_manifest_names() {
        let rules = rules(Path::new(r"D:\games\Example.Title.v1.0\example_master.exe"), Some(MANIFEST));
        let text = r#"root=D:\games\Example.Title.v1.0 path="D:\\games\\Example.Title.v1.0\\data.pak" bound EXAMPLE_MASTER.EXE: 3 hle"#;
        assert_eq!(
            scrubbed(&rules, text),
            r#"root=D:\games\XboxRetailGame.01 path="D:\\games\\XboxRetailGame.01\\data.pak" bound XboxRetailGame.01.exe: 3 hle"#
        );
        assert_eq!(scrubbed(&rules, "id SomePublisher.ABC123 by Example Studio"), "id XboxRetailGame.01 by XboxRetailGame.01");
        assert_eq!(scrubbed(&rules, "Example Title & More"), "XboxRetailGame.01");
        assert_eq!(scrubbed(&rules, "nothing here"), "nothing here");
        assert!(replace(&rules, b"nothing here").is_none());
    }

    #[test]
    fn short_folder_names_only_as_paths() {
        let rules = rules(Path::new(r"C:\dump\x.exe"), None);
        assert_eq!(scrubbed(&rules, r"the dump at C:\dump\file"), r"the dump at C:\XboxRetailGame.01\file");
    }

    #[test]
    fn nothing_before_a_title() {
        assert!(replace(&[], b"anything").is_none());
    }
}
