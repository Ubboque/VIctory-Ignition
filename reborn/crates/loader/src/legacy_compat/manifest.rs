//! Pure manifest metadata adapted from the legacy `victory-hle` runtime.
//!
//! The legacy `Title::from_manifest` parser is safe XML-like text handling
//! with no host calls or GPU state. Reborn keeps only the metadata fields it
//! can use for an authorised fixture; it never resolves title paths, loads a
//! manifest, or grants content access.

/// Metadata from a `MicrosoftGame.config`-style manifest.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TitleManifest {
    pub title_id: u32,
    pub store_id: String,
    pub storage_bytes: u64,
}

impl TitleManifest {
    /// Parses the manifest fields used by the compatibility smoke. The
    /// parser deliberately does not follow paths or read files.
    pub fn parse(text: &str) -> Self {
        let elements = elements(text);
        let get = |path: &str| {
            elements
                .iter()
                .find(|(p, _)| p == path)
                .map(|(_, value)| value.as_str())
        };
        let title_id = get("Game/TitleId")
            .and_then(|value| u32::from_str_radix(value, 16).ok())
            .unwrap_or(0);
        let storage_bytes = get("Game/PersistentLocalStorage/SizeMB")
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(0)
            .saturating_mul(1 << 20);
        Self {
            title_id,
            store_id: get("Game/StoreId").unwrap_or_default().to_owned(),
            storage_bytes,
        }
    }
}

fn field_text(rest: &str) -> String {
    let mut out = String::new();
    let mut rest = rest;
    loop {
        let Some(open) = rest.find('<') else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..open]);
        if rest[open..].starts_with("<!--") {
            let Some(end) = rest[open..].find("-->") else {
                break;
            };
            rest = &rest[open + end + 3..];
        } else {
            break;
        }
    }
    out.trim().to_owned()
}

fn elements(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut path: Vec<&str> = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find('<') {
        rest = &rest[open..];
        let end = if rest.starts_with("<!--") {
            rest.find("-->").map(|end| end + 3)
        } else if rest.starts_with("<![CDATA[") {
            rest.find("]]>").map(|end| end + 3)
        } else {
            tag_end(rest)
        };
        let Some(end) = end else { break };
        let tag = &rest[1..end - 1];
        rest = &rest[end..];
        if tag.starts_with(['!', '?']) {
            continue;
        }
        if let Some(name) = tag.strip_prefix('/') {
            if let Some(at) = path.iter().rposition(|entry| *entry == name.trim()) {
                path.truncate(at);
            }
            continue;
        }
        let closed = tag.ends_with('/');
        let name = tag
            .trim_end_matches('/')
            .split_whitespace()
            .next()
            .unwrap_or("");
        path.push(name);
        let body = field_text(rest);
        let body = [
            ("&lt;", "<"),
            ("&gt;", ">"),
            ("&quot;", "\""),
            ("&apos;", "'"),
            ("&amp;", "&"),
        ]
        .iter()
        .fold(body, |body, (entity, character)| {
            body.replace(entity, character)
        });
        out.push((path.join("/"), body));
        if closed {
            path.pop();
        }
    }
    out
}

fn tag_end(text: &str) -> Option<usize> {
    let mut quote = None;
    for (at, character) in text.char_indices() {
        match (quote, character) {
            (None, '"' | '\'') => quote = Some(character),
            (Some(open), _) if character == open => quote = None,
            (None, '>') => return Some(at + 1),
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_metadata_without_following_paths() {
        let text = "<Game><TitleId>639AA8DD</TitleId><StoreId>9&amp;C</StoreId>\
                    <PersistentLocalStorage><SizeMB>64</SizeMB></PersistentLocalStorage></Game>";
        assert_eq!(
            TitleManifest::parse(text),
            TitleManifest {
                title_id: 0x639A_A8DD,
                store_id: "9&C".into(),
                storage_bytes: 64 << 20,
            }
        );
        assert_eq!(TitleManifest::parse("").title_id, 0);
    }
}
