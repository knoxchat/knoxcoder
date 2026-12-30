// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Removes secrets from tool output, memories and logs (`core/util/redactSecrets.ts`).
//!
//! It knows token shapes, private keys, bearer headers, credentials in URLs, and assignments to names that look
//! sensitive. Prose and code stay as they are.

use knox_types::ContextItem;
use regex::{Captures, Regex};
use std::borrow::Cow;
use std::sync::LazyLock;

pub const REDACTED: &str = "[REDACTED]";

const SENSITIVE_KEY: &str =
    "(?:[A-Za-z0-9_.-]{0,48}(?:api[_-]?key|apikey|secret|token|passwd|password|pwd|private[_-]?key|access[_-]?key|auth|credential)s?[A-Za-z0-9_.-]{0,48})";

/// The replacement, or `None` where TypeScript's look-around refused the match.
type Replace = fn(&Captures) -> Option<String>;

struct Rule {
    pattern: Regex,
    replace: Replace,
}

/// Keeps the first group and redacts the second, unless it is redacted already.
fn after_lead(captures: &Captures) -> Option<String> {
    (!captures[2].starts_with(REDACTED)).then(|| format!("{}{REDACTED}", &captures[1]))
}

/// One pass over the text for each rule, in linear time: `regex` has no look-around, so `replace` checks the rest.
#[expect(clippy::expect_used, reason = "the patterns are constants, and a rule left out would leak secrets")]
static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    let token: Replace = |_| Some(REDACTED.to_string());
    let rules: Vec<(String, Replace)> = vec![
        (r"-----BEGIN [A-Z ]*PRIVATE KEY(?: BLOCK)?-----[\s\S]*?(?:-----END [A-Z ]*PRIVATE KEY(?: BLOCK)?-----|\z)".into(), |_| {
            Some("[REDACTED PRIVATE KEY]".to_string())
        }),
        (r"(?i)(?-u:\b)([a-z][a-z0-9+.-]*://)([^\s:/@]*):([^\s@/]+)@".into(), |c| Some(format!("{}{}:{REDACTED}@", &c[1], &c[2]))),
        (r"(?-u:\b)(Bearer|Basic)\s+[A-Za-z0-9._~+/=-]{12,}".into(), |c| Some(format!("{} {REDACTED}", &c[1]))),
        // `Authorization: <scheme> <credential>`, any scheme.
        (r#"(?i)((?-u:\b)authorization["']?\s*[:=]\s*["']?(?:(?:Bearer|Basic|Token|Digest|Negotiate|ApiKey)\s+)?)([^\s"',;]{12,})"#.into(), after_lead),
        (r#"(?i)(?-u:\b)((?:x-[a-z-]*(?:key|token|secret|auth)[a-z-]*|api-key)\s*:\s*)([^\s"',;]{12,})"#.into(), after_lead),
        (r"(?-u:\b)(?:sk|rk)_(?:live|test)_[A-Za-z0-9]{16,}".into(), token),
        (r"(?-u:\b)whsec_[A-Za-z0-9]{16,}".into(), token),
        (r"(?-u:\b)ya29\.[A-Za-z0-9_-]{20,}".into(), token),
        (r"(?-u:\b)sk-ant-[A-Za-z0-9_-]{16,}".into(), token),
        (r"(?-u:\b)sk-or-[A-Za-z0-9_-]{16,}".into(), token),
        (r"(?-u:\b)sk-(?:proj-)?[A-Za-z0-9_-]{20,}".into(), token),
        (r"(?-u:\b)gh[pousr]_[A-Za-z0-9]{30,}".into(), token),
        (r"(?-u:\b)github_pat_[A-Za-z0-9_]{30,}".into(), token),
        (r"(?-u:\b)glpat-[A-Za-z0-9_-]{20,}".into(), token),
        (r"(?-u:\b)xox[abprs]-[A-Za-z0-9-]{10,}".into(), token),
        (r"(?-u:\b)(?:AKIA|ASIA)[A-Z0-9]{16}(?-u:\b)".into(), token),
        (r"(?-u:\b)AIza[0-9A-Za-z_-]{35}(?-u:\b)".into(), token),
        (r"(?-u:\b)npm_[A-Za-z0-9]{30,}".into(), token),
        (r"(?-u:\b)eyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}".into(), token),
        // KEY="value". TypeScript also skipped a name with over 48 characters before the sensitive word; this does not.
        (format!(r#"(?i)(["']?{SENSITIVE_KEY}["']?\s*[=:]\s*)(["'])[^"'\n]{{6,}}(["'])"#), |c| {
            (c[2] == c[3]).then(|| format!("{}{}{REDACTED}{}", &c[1], &c[2], &c[2]))
        }),
        (format!(r#"(?i)((?:^|\n|(?-u:\b)export\s+|\s){SENSITIVE_KEY}=)([^\s"'`;&|()<>]{{8,}})"#), after_lead),
    ];
    rules.into_iter().map(|(pattern, replace)| Rule { pattern: Regex::new(&pattern).expect("a valid pattern"), replace }).collect()
});

pub fn redact_secrets(text: &str) -> Cow<'_, str> {
    let mut out = Cow::Borrowed(text);
    for Rule { pattern, replace } in RULES.iter() {
        let redacted = match pattern.replace_all(&out, |captures: &Captures| replace(captures).unwrap_or_else(|| captures[0].to_string())) {
            Cow::Owned(redacted) => redacted,
            Cow::Borrowed(_) => continue,
        };
        out = Cow::Owned(redacted);
    }
    out
}

pub fn contains_secret(text: &str) -> bool {
    redact_secrets(text) != text
}

pub fn redact_context_items(items: &mut [ContextItem]) {
    for item in items {
        if let Cow::Owned(content) = redact_secrets(&item.content) {
            item.content = content;
        }
    }
}

/// `.env*`, `*.pem`, `id_*` and the like need approval to be read; templates and public keys do not.
pub fn is_sensitive_secret_file(path: &str) -> bool {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path).to_ascii_lowercase();
    let ends = |suffixes: &[&str]| suffixes.iter().any(|suffix| name.ends_with(suffix));
    if ends(&[".example", ".sample", ".template", ".dist", ".default", ".defaults", ".pub"]) {
        return false;
    }
    name == ".env"
        || name.strip_prefix(".env.").is_some_and(|rest| !rest.is_empty())
        || [".pem", ".p12", ".pfx"].iter().any(|suffix| name.len() > suffix.len() && name.ends_with(suffix))
        || matches!(name.as_str(), "id_rsa" | "id_dsa" | "id_ecdsa" | "id_ed25519" | ".npmrc" | ".netrc" | "credentials.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fake values, put together at run time so scanners leave the file alone.
    fn cases() -> Vec<(String, String)> {
        let a = |n: usize| "a".repeat(n);
        [
            (format!("key {}{}", "AKIA", "IOSFODNN7EXAMPLE"), "IOSFODNN7EXAMPLE".to_string()),
            (format!("AWS_SECRET_ACCESS_KEY={}{}", "wJalrXUtnFEMI", "/K7MDENG/bPxRfiCYEXAMPLEKEY"), "wJalrXUtnFEMI".into()),
            (format!("AWS_SESSION_TOKEN={}", "Fw".repeat(30)), "Fw".repeat(10)),
            (format!("k={}{}", "AIza", "SyA-1234567890abcdefghijklmnopqrstu"), "SyA-1234567890".into()),
            (
                "{\"type\":\"service_account\",\"private_key_id\":\"abc123abc123abc123\",\"private_key\":\"-----BEGIN PRIVATE KEY-----\\nMIIEvQIBADANBg\\n-----END PRIVATE KEY-----\\n\"}".into(),
                "MIIEvQIBADANBg".into(),
            ),
            (format!("token {}{}", "ya29.", "a0AfH6SMBx-abcdefghijklmnopqrstuvwxyz0123456789"), "a0AfH6SMBx".into()),
            (format!("{}{}", "ghp_", "A".repeat(36)), "AAAAAAAAAA".into()),
            (format!("{}11ABCDEFG0abcdefghij_{}", "github_pat_", "x".repeat(40)), "xxxxxxxxxx".into()),
            (format!("{}live_{}", "sk_", "4eC39HqLyjWDarjtT1zdp7dc"), "4eC39HqLyjWDarjtT1zdp7dc".into()),
            (format!("{}live_{}", "rk_", "4eC39HqLyjWDarjtT1zdp7dc"), "4eC39HqLyjWDarjtT1zdp7dc".into()),
            (format!("{}test_{}", "sk_", "4eC39HqLyjWDarjtT1zdp7dc"), "4eC39HqLyjWDarjtT1zdp7dc".into()),
            (format!("{}abcdefghijklmnopqrstuvwxyz012345", "whsec_"), "abcdefghijklmnopqrstuvwxyz012345".into()),
            (format!("{}.{}.{}", "eyJhbGciOiJIUzI1NiJ9", "eyJzdWIiOiIxMjM0NTY3ODkwIn0", "dBjftJeZ4CVPmB92K27uhbUJU1p1r"), "dBjftJeZ4CVPmB92K27uhbUJU1p1r".into()),
            ("-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAA\n-----END OPENSSH PRIVATE KEY-----".into(), "b3BlbnNzaC1rZXktdjEAAAAA".into()),
            ("postgres://admin:s3cretpass@db.local:5432/x".into(), "s3cretpass".into()),
            ("mongodb+srv://user:p4ssw0rdXYZ@cluster0.mongodb.net/db".into(), "p4ssw0rdXYZ".into()),
            ("redis://:topsecretpw@cache:6379/0".into(), "topsecretpw".into()),
            ("Authorization: Bearer abcdefghijklmnop1234567890".into(), "abcdefghijklmnop1234567890".into()),
            ("Authorization: Basic dXNlcjpwYXNzd29yZDEyMw==".into(), "dXNlcjpwYXNzd29yZDEyMw".into()),
            ("Authorization: Token abcdefghijklmnop1234567890".into(), "abcdefghijklmnop1234567890".into()),
            ("curl -H \"Authorization: Bearer abcdefghijklmnop1234567890\" https://x".into(), "abcdefghijklmnop1234567890".into()),
            ("x-api-key: abcdefghijklmnop1234567890".into(), "abcdefghijklmnop1234567890".into()),
            (format!("{}123456789012-abcdefghijklmn", "xoxb-"), "123456789012".into()),
            (format!("{}{}", "npm_", a(36)), a(10)),
            ("KNOX_API_KEY=kc_live_abcdef1234567890".into(), "abcdef1234567890".into()),
            ("{\"refresh_token\":\"1//0gAbCdEfGhIjKlMnOpQrStUv\"}".into(), "0gAbCdEfGhIjKlMnOpQrStUv".into()),
            (format!("{}api03-abcdefghijklmnopqrstuvwxyz", "sk-ant-"), "abcdefghijklmnopqrstuvwxyz".into()),
            ("DB_PASSWORD=hunter2hunter2\nexport API_KEY=abcd1234efgh".into(), "abcd1234".into()),
        ]
        .into()
    }

    #[test]
    fn known_formats_are_redacted_once() {
        for (text, secret) in cases() {
            let text = format!("before {text} after");
            let out = redact_secrets(&text).into_owned();
            assert!(!out.contains(&secret), "{out}");
            assert!(out.starts_with("before") && out.ends_with("after") && out.contains("REDACTED"), "{out}");
            assert_eq!(redact_secrets(&out), out);
        }
        assert!(redact_secrets("postgres://admin:s3cretpass@db.local:5432/x").contains("db.local"));
    }

    #[test]
    fn code_and_prose_stay() {
        for text in [
            "const token = getToken();\nif (password.length > 8) { return key; }\nSee the README.",
            "password: string;",
            "See https://example.com/docs/path?x=1 for details.",
            "git commit 0123456789abcdef0123456789abcdef01234567",
            "The authorization header is required.",
            "https://github.com/knoxchat/knoxcoder",
        ] {
            assert!(!contains_secret(text), "{text}");
        }
    }

    #[test]
    fn long_hostile_input_is_quick() {
        let start = std::time::Instant::now();
        for text in [
            format!("Bearer {}", "a".repeat(200_000)),
            format!("-----BEGIN PRIVATE KEY-----{}", "A".repeat(200_000)),
            format!("x://{}", "a:".repeat(50_000)),
            format!("API_KEY={}", "a".repeat(200_000)),
        ] {
            redact_secrets(&text);
        }
        assert!(start.elapsed().as_secs() < 3, "{:?}", start.elapsed());
    }

    #[test]
    fn sensitive_files() {
        for path in ["/a/.env", "/a/.env.local", "C:\\a\\key.pem", "/home/u/.ssh/id_rsa", "credentials.json"] {
            assert!(is_sensitive_secret_file(path), "{path}");
        }
        for path in ["/a/.env.example", "/home/u/.ssh/id_rsa.pub", "/a/src/environment.ts", "/a/.env/x.ts"] {
            assert!(!is_sensitive_secret_file(path), "{path}");
        }
    }
}
