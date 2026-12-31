// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Links that open Knox (KN-356): `knoxcoder://vscode.knox/…` from the system, `knox://…` in the docs and in chats.

use std::path::{Component, Path, PathBuf};

const SCHEMES: [&str; 2] = ["knox", "knoxcoder"];
/// Knox's ids as an extension: the one that is part of KnoxCoder, and the one of the marketplace.
const AUTHORITIES: [&str; 2] = ["vscode.knox", "knoxchat.knoxchat"];
const IMPORT: &str = "/session/import";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    OpenChat,
    /// The answer of a sign-in, for the listener on 127.0.0.1.
    SignIn {
        query: String,
    },
    /// A transcript on this machine; without one the user picks it.
    ImportSession {
        path: Option<PathBuf>,
    },
}

/// Whether links to `authority` are for Knox.
pub fn is_knox(authority: &str) -> bool {
    AUTHORITIES.iter().any(|known| known.eq_ignore_ascii_case(authority))
}

/// What a link asks for, from its text: once decoded, a `+` or `&` in the name of a file is lost.
pub fn parse(link: &str) -> Option<Link> {
    let link = url::Url::parse(link).ok().filter(|link| SCHEMES.contains(&link.scheme()))?;
    let (authority, query) = (link.host_str().unwrap_or_default(), link.query().unwrap_or_default());
    let path = link.path().trim_end_matches('/');
    let sign_in = || Some(Link::SignIn { query: query.to_owned() });
    let import = || Some(Link::ImportSession { path: transcript(query) });
    match (authority, path) {
        ("chat" | "open", _) => Some(Link::OpenChat),
        ("callback", _) => sign_in(),
        ("session", "/import" | IMPORT) => import(),
        _ if !authority.is_empty() && !is_knox(authority) => None,
        (_, "" | "/chat" | "/open") => Some(Link::OpenChat),
        _ if path.ends_with("/callback") => sign_in(),
        _ if path == "/import" || path.ends_with(IMPORT) => import(),
        _ => None,
    }
}

/// A link that imports the transcript at `file` into a new session.
pub fn share(file: &Path) -> String {
    let path = absolute(file);
    let query = url::form_urlencoded::Serializer::new(String::new()).append_pair("path", &path.to_string_lossy()).finish();
    format!("knoxcoder://{}{IMPORT}?{query}", AUTHORITIES[0])
}

/// The `path` of a link. Only files of this machine: a link can come from any web page, and to look at a path of another
/// machine would sign in there.
fn transcript(query: &str) -> Option<PathBuf> {
    let (_, path) = url::form_urlencoded::parse(query.as_bytes()).find(|(key, _)| key == "path")?;
    let path = path.trim();
    let scheme = path.split_once(':').map(|(scheme, _)| scheme.to_ascii_lowercase());
    let path = match scheme.as_deref() {
        Some("http" | "https") => return None,
        Some("file") => url::Url::parse(path).ok()?.to_file_path().ok()?,
        _ => PathBuf::from(path),
    };
    let text = path.to_str()?;
    (!text.is_empty() && !text.contains('\0') && !text.starts_with("//") && !text.starts_with(r"\\")).then(|| absolute(&path))
}

/// `path.resolve`.
fn absolute(path: &Path) -> PathBuf {
    let mut resolved = PathBuf::new();
    for part in std::path::absolute(path).unwrap_or_else(|_| path.to_owned()).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            part => resolved.push(part),
        }
    }
    resolved
}

#[cfg(test)]
mod tests {
    use super::*;

    fn knoxcoder(path: &str, query: &str) -> Option<Link> {
        parse(&format!("knoxcoder://vscode.knox{path}?{query}"))
    }

    fn import(path: Option<&Path>) -> Option<Link> {
        Some(Link::ImportSession { path: path.map(Path::to_owned) })
    }

    #[test]
    fn opens_the_chat() {
        for path in ["", "/", "/chat", "/open/"] {
            assert_eq!(knoxcoder(path, ""), Some(Link::OpenChat), "{path}");
        }
        for authority in ["chat", "open"] {
            assert_eq!(parse(&format!("knox://{authority}")), Some(Link::OpenChat));
        }
        assert_eq!(parse("knoxcoder://KnoxChat.KnoxChat/chat"), Some(Link::OpenChat));
    }

    #[test]
    fn takes_the_answer_of_a_sign_in() {
        let answer = |query: &str| Some(Link::SignIn { query: query.into() });
        assert_eq!(knoxcoder("/callback", "code=abc&state=x%2Fz"), answer("code=abc&state=x%2Fz"));
        assert_eq!(knoxcoder("/auth/callback/", ""), answer(""));
        assert_eq!(parse("knox://callback/?code=abc"), answer("code=abc"));
    }

    #[test]
    fn a_shared_session_comes_back_as_the_same_file() {
        let file = std::env::temp_dir().join("knox share").join("2026 100%25 a+b&c.md");
        let link = share(&file);
        let query = link.strip_prefix("knoxcoder://vscode.knox/session/import?").unwrap();
        assert_eq!(knoxcoder("/session/import", query), import(Some(&file)));
        assert_eq!(parse(&format!("knox://session/import/?{query}")), import(Some(&file)));
        assert_eq!(share(&std::env::temp_dir().join("a/../b.md")), share(&std::env::temp_dir().join("b.md")));
        let url = url::Url::from_file_path(&file).unwrap();
        assert_eq!(
            knoxcoder("/session/import", &format!("path={}", url::form_urlencoded::byte_serialize(url.as_str().as_bytes()).collect::<String>())),
            import(Some(&file))
        );
    }

    #[test]
    fn imports_only_files_of_this_machine() {
        for query in [
            "",
            "path=",
            "path=%20",
            "path=https://example.com/x.md",
            "path=HTTP://example.com/x.md",
            "path=//host/share/x.md",
            "path=%5C%5Chost%5Cshare%5Cx.md",
            "path=/a%00b",
        ] {
            assert_eq!(knoxcoder("/session/import", query), import(None), "{query}");
        }
    }

    #[test]
    fn leaves_other_links_alone() {
        assert_eq!(knoxcoder("/nope", ""), None);
        assert_eq!(parse("knoxcoder://vscode.git/chat"), None);
        assert_eq!(parse("https://vscode.knox/chat"), None);
    }
}
