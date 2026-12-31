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

/// Names of parameters in URLs whose values are keys: `?key=`, `&access_token=`, `X-Amz-Signature=`. A `sort_key` or a `partition_key` is none.
const URL_KEY: &str =
    "(?:[a-z0-9_.-]{0,48}(?:token|secret|password|passwd|pwd|signature|credential|(?:api|access|account|auth|client|function|subscription)[_-]?key)|key|sig)";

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
        (format!(r#"(?i)([?&]{URL_KEY}=)([^\s&\#"'`<>]{{8,}})"#), |c| {
            // `pageToken` and the like only turn a page, and the agent needs them to follow a link. Source code puts a key together
            // (`?key=${apiKey}`) or names it (`?key=YOUR_API_KEY`): blanked, it would come back into the file as `[REDACTED]`.
            let name = c[1].to_ascii_lowercase();
            let is_place = ["page", "next", "continuation"].iter().any(|word| name.contains(word));
            let is_value = c[2].bytes().any(|byte| byte.is_ascii_digit()) && !c[2].contains(['$', '{', '}', '(', '[']);
            if is_value && !is_place { after_lead(c) } else { None }
        }),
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

/// Writes a `*` over each byte of the secrets. The text keeps its length and its lines, so that places in it stay right.
pub fn mask_secrets(text: &str) -> Cow<'_, str> {
    let mut out = Cow::Borrowed(text);
    for Rule { pattern, replace } in RULES.iter() {
        let mask = |captures: &Captures| {
            let found = &captures[0];
            let replaced = replace(captures)?;
            // What stands around the marker is of the text itself.
            let (before, after) = replaced.split_once("[REDACTED")?;
            let after = after.split_once(']')?.1;
            let secret = &found[before.len()..found.len() - after.len()];
            let stars: String = secret.bytes().map(|byte| if matches!(byte, b'\n' | b'\r') { char::from(byte) } else { '*' }).collect();
            Some(format!("{before}{stars}{after}"))
        };
        let masked = match pattern.replace_all(&out, |captures: &Captures| mask(captures).unwrap_or_else(|| captures[0].to_string())) {
            Cow::Owned(masked) => masked,
            Cow::Borrowed(_) => continue,
        };
        out = Cow::Owned(masked);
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

/// Files with secrets, as patterns of an ignore file. Tools need approval to read them, in Auto mode too: the list is that of 2.x, because each
/// further entry is one more question. Checkpoints leave them out, and others besides.
pub const SECRET_FILES: &[&str] =
    &[".env", ".env.*", "*.pem", "*.p12", "*.pfx", "id_rsa", "id_dsa", "id_ecdsa", "id_ed25519", ".npmrc", ".netrc", "credentials.json"];

/// `.env` of `C:.env`, which is in the current folder of the drive.
fn without_drive(name: &str) -> &str {
    name.split_once(':').filter(|(drive, _)| drive.len() == 1 && drive.starts_with(|c: char| c.is_ascii_alphabetic())).map_or(name, |(_, name)| name)
}

/// Whether a file is one of [`SECRET_FILES`]. Templates and public keys are not.
pub fn is_sensitive_secret_file(path: &str) -> bool {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let name = if cfg!(windows) { crate::paths::windows_name(without_drive(name)) } else { name }.to_ascii_lowercase();
    if [".example", ".sample", ".template", ".dist", ".default", ".defaults", ".pub"].iter().any(|suffix| name.ends_with(suffix)) {
        return false;
    }
    SECRET_FILES.iter().any(|pattern| match (pattern.strip_prefix('*'), pattern.strip_suffix('*')) {
        (Some(end), _) => name.len() > end.len() && name.ends_with(end),
        (_, Some(start)) => name.len() > start.len() && name.starts_with(start),
        _ => name == *pattern,
    })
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
            ("GET https://api.test/v1/models?alt=sse&key=fake-key-0123456789&x=1 failed".into(), "fake-key-0123456789".into()),
            ("https://files.test/a.zip?X-Amz-Credential=FAKE%2F20260101&X-Amz-Signature=0123456789abcdef".into(), "0123456789abcdef".into()),
            ("https://api.test/v1?access_token=fake-token-12345".into(), "fake-token-12345".into()),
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
    fn a_mask_keeps_the_length_and_the_lines() {
        for (text, secret) in cases() {
            let text = format!("before\n{text}\nafter ü");
            let out = mask_secrets(&text).into_owned();
            assert!(!out.contains(&secret) && out.contains("****"), "{out}");
            assert_eq!(out.len(), text.len(), "{out}");
            assert_eq!(out.lines().map(str::len).collect::<Vec<_>>(), text.lines().map(str::len).collect::<Vec<_>>(), "{out}");
            assert_eq!(mask_secrets(&out), out);
        }
        assert_eq!(mask_secrets("DB_PASSWORD=pässword1 x"), "DB_PASSWORD=********** x");
        assert_eq!(mask_secrets("a [REDACTED] text"), "a [REDACTED] text");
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
            "https://api.test/list?pageToken=CAUQAA1234567&sort_key=created_at_1&partition_key=customer-12345&key=short",
            "fetch(`https://api.test/v1?key=${apiKey1234}&x=1`)",
            "url = f\"https://api.test/v1?api_key={settings.api_key_2}\"",
            "curl https://api.test/v1?token=$MY_TOKEN_1",
            "https://api.test/v1?key=YOUR_API_KEY",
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
        for path in ["/a/.env", "/a/.env.local", "C:\\a\\key.pem", "/home/u/.ssh/id_rsa", "credentials.json", "~/.netrc", "deploy.PEM"] {
            assert!(is_sensitive_secret_file(path), "{path}");
        }
        for path in ["/a/.env.example", "/home/u/.ssh/id_rsa.pub", "/a/src/environment.ts", "/a/.env/x.ts", ".pem", "my.netrc"] {
            assert!(!is_sensitive_secret_file(path), "{path}");
        }
        // Windows opens `.env` by this name.
        assert_eq!(is_sensitive_secret_file(".env."), cfg!(windows));
    }
}
