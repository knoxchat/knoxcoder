// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! File URIs, the way the core names files (`core/util/uri.ts`, `core/util/uriApi.ts`).

use crate::i18n::t_with;
use crate::js::{decode_uri_component, encode_uri_component};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use url::Url;

/// `fileURLToPath`; a plain path stays as it is.
pub fn to_path(uri: &str) -> PathBuf {
    Url::parse(uri).ok().filter(|url| url.scheme() == "file").and_then(|url| url.to_file_path().ok()).unwrap_or_else(|| PathBuf::from(uri))
}

/// `pathToFileURL(path).href`; a relative path stays as it is.
pub fn from_path(path: &Path) -> String {
    Url::from_file_path(path).map_or_else(|()| path.to_string_lossy().into_owned(), String::from)
}

/// `vscode.Uri.file(path).toString()`, the form that 2.x saved: it encodes all but letters, digits and `-._~/`, and has
/// the drive letter in lower case.
pub fn editor_uri(path: &Path) -> String {
    let path = path.to_string_lossy();
    let path = if cfg!(windows) { path.replace('\\', "/") } else { path.into_owned() };
    let (authority, path) = match path.strip_prefix("//") {
        Some(rest) => rest.split_at(rest.find('/').unwrap_or(rest.len())),
        None => ("", path.as_str()),
    };
    let mut uri = format!("file://{}", authority.to_lowercase());
    if !path.starts_with('/') {
        uri.push('/');
    }
    let drive = matches!(path.trim_start_matches('/').as_bytes(), [letter, b':', ..] if letter.is_ascii_alphabetic());
    for (at, byte) in path.bytes().enumerate() {
        match byte {
            b'A'..=b'Z' if drive && at <= 1 => uri.push(byte.to_ascii_lowercase().into()),
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => uri.push(byte.into()),
            _ => uri.push_str(&format!("%{byte:02X}")),
        }
    }
    uri
}

/// `\path\to\folder\` as `path/to/folder`, each part encoded.
pub fn path_to_uri_segment(path: &str) -> String {
    let path = path.replace('\\', "/");
    let path = path.strip_prefix('/').unwrap_or(&path);
    path.strip_suffix('/').unwrap_or(path).split('/').map(encode_uri_component).collect::<Vec<_>>().join("/")
}

/// The path of a URI without its outer slashes, still encoded.
pub fn clean_path(uri: &str) -> String {
    let path = Url::parse(uri).map(|url| url.path().to_string()).unwrap_or_default();
    let path = path.strip_prefix('/').unwrap_or(&path);
    path.strip_suffix('/').unwrap_or(path).to_string()
}

fn decode(part: &str) -> String {
    decode_uri_component(part).unwrap_or_else(|| part.to_string())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub relative_path_or_basename: String,
    pub found_in_dir: Option<String>,
}

/// The folder of `dirs` that holds `uri`, and the path in it.
pub fn find_in_dirs(uri: &str, dirs: &[String]) -> anyhow::Result<Found> {
    let parse = |uri: &str| Url::parse(uri).map_err(|_| anyhow::anyhow!(t_with("invalidUriFormat", &[("uri", &uri)])));
    let scheme = parse(uri)?.scheme().to_string();
    let path = clean_path(uri);
    let parts: Vec<&str> = path.split('/').collect();
    for dir in dirs {
        if parse(dir)?.scheme() != scheme {
            continue;
        }
        let dir_path = clean_path(dir);
        // By parts: `file:///folder/file` is not in `file:///fold`.
        let dir_parts: Vec<&str> = dir_path.split('/').collect();
        if parts.starts_with(&dir_parts) {
            let relative = parts[dir_parts.len()..].iter().map(|part| decode(part)).collect::<Vec<_>>().join("/");
            return Ok(Found { relative_path_or_basename: relative, found_in_dir: Some(dir.clone()) });
        }
    }
    Ok(Found { relative_path_or_basename: basename(uri), found_in_dir: None })
}

pub fn basename(uri: &str) -> String {
    decode(clean_path(uri).rsplit('/').next().unwrap_or_default())
}

/// The folder of a URI; `None` at the root of its scheme.
pub fn parent(uri: &str) -> Option<&str> {
    let (parent, _) = uri.trim_end_matches('/').rsplit_once('/')?;
    let is_scheme = parent.split_once(':').is_some_and(|(scheme, rest)| {
        matches!(rest, "" | "/" | "//")
            && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
    });
    (!is_scheme).then_some(parent)
}

/// `ts` of `a.test.TS`, empty without one.
pub fn extension_of_basename(basename: &str) -> String {
    basename.rsplit_once('.').map(|(_, extension)| extension.to_lowercase()).unwrap_or_default()
}

pub fn extension(uri: &str) -> String {
    extension_of_basename(&basename(uri))
}

/// The last `n` parts of a path.
pub fn last_path_parts(path: &str, n: usize) -> String {
    let parts: Vec<&str> = path.split(['/', '\\']).collect();
    parts[parts.len().saturating_sub(n)..].join("/")
}

pub fn last_relative_parts(dirs: &[String], uri: &str, n: usize) -> anyhow::Result<String> {
    Ok(last_path_parts(&find_in_dirs(uri, dirs)?.relative_path_or_basename, n))
}

/// Joins an already encoded relative path.
pub fn join_encoded(uri: &str, segment: &str) -> anyhow::Result<String> {
    let base = if uri.ends_with('/') { uri.to_string() } else { format!("{uri}/") };
    Ok(Url::parse(&base)?.join(segment)?.into())
}

pub fn join(uri: &str, segments: &[&str]) -> anyhow::Result<String> {
    join_encoded(uri, &segments.iter().map(|segment| path_to_uri_segment(segment)).collect::<Vec<_>>().join("/"))
}

pub fn equal(a: &str, b: &str) -> bool {
    a == b || matches!((Url::parse(a), Url::parse(b)), (Ok(a), Ok(b)) if a == b)
}

/// The shortest end of each path that no other URI has.
pub fn shortest_unique_paths(uris: &[String], dirs: &[String]) -> anyhow::Result<Vec<String>> {
    let relative: Vec<String> = uris.iter().map(|uri| Ok(find_in_dirs(uri, dirs)?.relative_path_or_basename)).collect::<anyhow::Result<_>>()?;
    fn suffixes(path: &str) -> impl Iterator<Item = &str> {
        path.rmatch_indices('/').map(|(at, _)| &path[at + 1..]).chain([path])
    }
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for suffix in relative.iter().flat_map(|path| suffixes(path)) {
        *counts.entry(suffix).or_default() += 1;
    }
    Ok(relative.iter().map(|path| suffixes(path).find(|suffix| counts[suffix] == 1).unwrap_or(path).to_string()).collect())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Description {
    pub found: Found,
    pub last_two_parts: String,
    pub basename: String,
}

pub fn describe(uri: &str, dirs: &[String]) -> anyhow::Result<Description> {
    let found = find_in_dirs(uri, dirs)?;
    Ok(Description { last_two_parts: last_path_parts(&found.relative_path_or_basename, 2), basename: basename(uri), found })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_uris_are_written_as_vscode_does() {
        assert_eq!(editor_uri(Path::new("/w/a b@1+(ü).rs")), "file:///w/a%20b%401%2B%28%C3%BC%29.rs");
        assert_eq!(editor_uri(Path::new("C:/Work/x.rs")), "file:///c%3A/Work/x.rs");
        assert_eq!(editor_uri(Path::new("/C:/x.rs")), "file:///c%3A/x.rs");
        assert_eq!(to_path(&editor_uri(Path::new("/w/a b@1+(ü).rs"))), Path::new("/w/a b@1+(ü).rs"));
        assert!(equal(&editor_uri(Path::new("/w/x.rs")), &from_path(Path::new("/w/x.rs"))));
    }

    #[test]
    fn a_file_is_found_by_whole_folder_names() {
        let dirs = ["file:///fold".to_string(), "file:///folder/".to_string()];
        let found = find_in_dirs("file:///folder/my%20dir/a.ts", &dirs).unwrap();
        assert_eq!(found, Found { relative_path_or_basename: "my dir/a.ts".into(), found_in_dir: Some("file:///folder/".into()) });
        assert_eq!(find_in_dirs("file:///other/a%2Bb.ts", &dirs).unwrap(), Found { relative_path_or_basename: "a+b.ts".into(), found_in_dir: None });
        assert!(find_in_dirs("no scheme", &dirs).is_err());
    }

    #[test]
    fn parts_of_a_uri() {
        assert_eq!(path_to_uri_segment("\\path\\to\\my folder\\"), "path/to/my%20folder");
        assert_eq!(join("file:///w", &["a b", "c.ts"]).unwrap(), "file:///w/a%20b/c.ts");
        assert_eq!(parent("file:///w/a/"), Some("file:///w"));
        assert_eq!(parent("file:///w"), None);
        assert_eq!((extension("file:///w/a.test.TS"), extension("file:///w/Makefile")), ("ts".into(), String::new()));
        assert_eq!(last_path_parts("a\\b/c", 2), "b/c");
        assert_eq!(last_path_parts("a/b", 0), "");
        assert!(equal("file:///w/../w/a", "file:///w/a"));
    }

    #[test]
    fn shortest_names() {
        let uris: Vec<String> = ["file:///w/a/index.ts", "file:///w/b/index.ts", "file:///w/c.ts"].map(String::from).into();
        assert_eq!(shortest_unique_paths(&uris, &["file:///w".into()]).unwrap(), ["a/index.ts", "b/index.ts", "c.ts"]);
    }

    #[cfg(unix)]
    #[test]
    fn paths_and_uris() {
        assert_eq!(to_path("file:///w/a%20b.ts"), PathBuf::from("/w/a b.ts"));
        assert_eq!(to_path("/w/a%20b.ts"), PathBuf::from("/w/a%20b.ts"));
        assert_eq!(from_path(Path::new("/w/a b.ts")), "file:///w/a%20b.ts");
    }
}
