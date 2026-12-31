// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A project's Knox setup in one JSON file, to share with a team (K-052).
//!
//! In it: rules, `AGENTS.md`, hooks, agents, skills and the Department (ORG-011). Never in it: `config.yaml`, credentials, memory,
//! checkpoints and the state of the Department. Export leaves out files with secrets. Import writes only to the places above.
//!
//! A bundle may be signed (ORG-144); the UI shows by whom before anything is written. Whoever signed it, a charter of the Department
//! arrives as a candidate: no one is staffed with it until it passed the bench and the CEO promoted it.

use crate::policy::paths::normalize;
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use knox_util::redact::contains_secret;
use knox_util::{clock, crypto, js};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fs;
use std::path::Path;

pub const VERSION: u64 = 1;
const FORMAT: &str = "knox-team-bundle";
const MAX_FILE_BYTES: usize = 256 * 1024;
const MAX_FILES: usize = 200;

const FILES: [&str; 5] = [".knoxrules", "AGENTS.md", ".knoxcoder/AGENTS.md", HOOKS, ".knoxcoder/org/org.yaml"];
/// Folders, and whether only Markdown files in them count.
const FOLDERS: [(&str, bool); 4] = [(".knoxcoder/agents", true), ("skills", false), (".knoxcoder/org/roles", true), (".knoxcoder/org/adr", true)];
const HOOKS: &str = ".knoxcoder/hooks.json";
const ROLES: &str = ".knoxcoder/org/roles/";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleFile {
    /// Relative to the project, with `/`.
    pub path: String,
    pub content: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BundleSignature {
    /// `ed25519`.
    pub alg: String,
    /// SPKI DER, base64.
    pub public_key: String,
    /// Over [`TeamBundle::signed_bytes`], base64.
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamBundle {
    pub format: String,
    pub version: u64,
    pub name: String,
    pub created_at: String,
    pub files: Vec<BundleFile>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signature: Option<BundleSignature>,
}

/// A file that was left out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skipped {
    pub path: String,
    pub reason: String,
}

fn skip(path: impl Into<String>, reason: impl Into<String>) -> Skipped {
    Skipped { path: path.into(), reason: reason.into() }
}

/// Whether a bundle may hold this path.
pub fn is_allowed_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    if path.is_empty() || path.contains('\0') || path.starts_with('/') || (bytes[0].is_ascii_alphabetic() && bytes.get(1) == Some(&b':')) {
        return false;
    }
    let path = normalize(path);
    FILES.contains(&path.as_str())
        || FOLDERS.iter().any(|(folder, markdown)| {
            let name = path.strip_prefix(folder).and_then(|rest| rest.strip_prefix('/'));
            name.is_some_and(|name| !name.is_empty() && (!markdown || is_markdown(name)))
        })
}

fn is_markdown(name: &str) -> bool {
    name.len() >= 3 && name.as_bytes()[name.len() - 3..].eq_ignore_ascii_case(b".md")
}

/// The files below `folder`, without links.
fn files_in(root: &Path, folder: &str, found: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(root.join(folder)) else { return };
    let mut entries: Vec<_> = entries.flatten().filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.file_type().ok()?))).collect();
    entries.sort_by(|(a, _), (b, _)| js::locale_compare(a, b));
    for (name, kind) in entries {
        let path = format!("{folder}/{name}");
        if kind.is_file() {
            found.push(path);
        } else if kind.is_dir() && name != "node_modules" && name != ".git" {
            files_in(root, &path, found);
        }
    }
}

/// Bundles the setup of the project in `root`, and says what was left out.
///
/// `recipes` are recipes of the Memory Brain as skill files (`skills/<name>/SKILL.md`, in the order of the recipe ids). A skill of the
/// project with the same name wins.
pub fn export(root: &Path, name: Option<&str>, recipes: Vec<BundleFile>) -> (TeamBundle, Vec<Skipped>) {
    let mut paths: Vec<String> = FILES.map(String::from).into();
    for (folder, markdown) in FOLDERS {
        let mut found = Vec::new();
        files_in(root, folder, &mut found);
        paths.extend(found.into_iter().filter(|path| !markdown || is_markdown(path)));
    }
    let (mut files, mut skipped) = (Vec::new(), Vec::new());
    for path in &paths {
        let file = root.join(path);
        let Some(size) = fs::metadata(&file).ok().filter(fs::Metadata::is_file).map(|metadata| metadata.len()) else { continue };
        if size > MAX_FILE_BYTES as u64 {
            skipped.push(skip(path, "larger than 256 KB"));
            continue;
        }
        if files.len() >= MAX_FILES {
            skipped.push(skip(path, format!("more than {MAX_FILES} files")));
            continue;
        }
        let content = match fs::read(&file) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(error) => {
                skipped.push(skip(path, format!("cannot be read: {error}")));
                continue;
            }
        };
        if content.contains('\0') {
            skipped.push(skip(path, "binary file"));
        } else if contains_secret(&content) {
            skipped.push(skip(path, "contains what looks like a secret"));
        } else {
            files.push(BundleFile { path: path.clone(), content });
        }
    }
    let mut taken: HashSet<String> = paths.into_iter().collect();
    for file in recipes {
        if contains_secret(&file.content) || !taken.insert(file.path.clone()) {
            continue;
        }
        if files.len() >= MAX_FILES {
            skipped.push(skip(file.path, format!("more than {MAX_FILES} files")));
        } else {
            files.push(file);
        }
    }
    let folder = || root.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let name = name.filter(|name| !name.is_empty()).map_or_else(folder, str::to_string);
    (TeamBundle { format: FORMAT.into(), version: VERSION, name, created_at: clock::now_iso(), files, signature: None }, skipped)
}

/// Reads a bundle. What is not a file in it is dropped.
pub fn parse(text: &str) -> Result<TeamBundle> {
    let raw: Value = serde_json::from_str(text).map_err(|_| anyhow!("not valid JSON"))?;
    let (true, Some(files)) = (raw["format"] == FORMAT, raw["files"].as_array()) else { bail!("not a Knox team bundle") };
    let Some(version) = raw["version"].as_u64().filter(|version| *version <= VERSION) else {
        let version = raw.get("version").map_or_else(|| "undefined".into(), Value::to_string);
        bail!("bundle version {version} is newer than this Knox understands ({VERSION})");
    };
    let text = |value: &Value| value.as_str().map(str::to_string);
    let signature = &raw["signature"];
    let signature = match (signature["alg"].as_str(), text(&signature["publicKey"]), text(&signature["value"])) {
        (Some("ed25519"), Some(public_key), Some(value)) => Some(BundleSignature { alg: "ed25519".into(), public_key, value }),
        _ => None,
    };
    Ok(TeamBundle {
        format: FORMAT.into(),
        version,
        name: text(&raw["name"]).unwrap_or_else(|| "bundle".into()),
        created_at: text(&raw["createdAt"]).unwrap_or_default(),
        files: files.iter().filter_map(|file| serde_json::from_value(file.clone()).ok()).collect(),
        signature,
    })
}

/// What the DER form of an ed25519 key has before its 32 bytes.
const PRIVATE_KEY: [u8; 16] = [0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20];
const PUBLIC_KEY: [u8; 12] = [0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00];

/// Makes a key to sign bundles with, as PKCS #8 PEM.
pub fn generate_key() -> Result<String> {
    let mut seed = [0; 32];
    getrandom::fill(&mut seed).map_err(|error| anyhow!("no random numbers: {error}"))?;
    Ok(to_pem(&seed))
}

fn to_pem(seed: &[u8; 32]) -> String {
    format!("-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n", BASE64_STANDARD.encode([&PRIVATE_KEY[..], seed].concat()))
}

fn from_pem(pem: &str) -> Result<SigningKey> {
    let body = pem.split("-----BEGIN PRIVATE KEY-----").nth(1).and_then(|rest| rest.split("-----END PRIVATE KEY-----").next());
    let body: String = body.context("not a private key in PEM format")?.split_whitespace().collect();
    let der = BASE64_STANDARD.decode(body)?;
    let seed = der.strip_prefix(&PRIVATE_KEY).and_then(|seed| seed.try_into().ok()).context("the key is not an ed25519 key")?;
    Ok(SigningKey::from_bytes(seed))
}

/// Names a key: what the CEO compares with what the publisher says.
pub fn key_id(public_key: &str) -> Result<String> {
    Ok(crypto::sha256_hex(BASE64_STANDARD.decode(public_key)?)[..16].to_string())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trust {
    Unsigned,
    Invalid {
        key_id: Option<String>,
        reason: String,
    },
    Valid {
        key_id: String,
        /// The user trusts the key already.
        trusted: bool,
    },
}

impl TeamBundle {
    /// What a signature covers. The order of the files does not count.
    pub fn signed_bytes(&self) -> Result<Vec<u8>> {
        let mut files: Vec<&BundleFile> = self.files.iter().collect();
        files.sort_by(|a, b| js::compare(&a.path, &b.path));
        let text = js::stringify(&json!({ "format": self.format, "version": self.version, "name": self.name, "createdAt": self.created_at, "files": files }))?;
        Ok(text.into_bytes())
    }

    /// Signs the bundle with a key of [`generate_key`].
    pub fn sign(&mut self, private_key: &str) -> Result<()> {
        let key = from_pem(private_key)?;
        let public_key = BASE64_STANDARD.encode([&PUBLIC_KEY[..], key.verifying_key().as_bytes()].concat());
        let value = BASE64_STANDARD.encode(key.sign(&self.signed_bytes()?).to_bytes());
        self.signature = Some(BundleSignature { alg: "ed25519".into(), public_key, value });
        Ok(())
    }

    /// Who signed the bundle, if anyone.
    pub fn verify(&self, trusted_key_ids: &[String]) -> Trust {
        let Some(signature) = &self.signature else { return Trust::Unsigned };
        let key_id = key_id(&signature.public_key).ok();
        let check = || -> Result<()> {
            let der = BASE64_STANDARD.decode(&signature.public_key)?;
            let key = der.strip_prefix(&PUBLIC_KEY).and_then(|key| key.try_into().ok()).context("the key is not an ed25519 key")?;
            let value = Signature::from_slice(&BASE64_STANDARD.decode(&signature.value)?)?;
            let matches = VerifyingKey::from_bytes(key)?.verify_strict(&self.signed_bytes()?, &value);
            matches.map_err(|_| anyhow!("the files do not match the signature"))
        };
        match (check(), key_id) {
            (Ok(()), Some(key_id)) => Trust::Valid { trusted: trusted_key_ids.contains(&key_id), key_id },
            (Ok(()), None) => Trust::Invalid { key_id: None, reason: "the key has no id".into() },
            (Err(error), key_id) => Trust::Invalid { key_id, reason: error.to_string() },
        }
    }
}

/// Makes a charter of the Department a candidate. A file without `role:` is an agent of an older version and stays as it is.
pub fn mark_candidate(charter: &str) -> String {
    let Some(found) = re!(r"^(---\r?\n)([\s\S]*?)(\r?\n---\r?\n?)").captures(charter) else { return charter.into() };
    let meta = &found[2];
    if !re!(r"(?m)^role:\s*\S").is_match(meta) {
        return charter.into();
    }
    let status = re!(r"(?m)^status:.*");
    let meta = if status.is_match(meta) { status.replace(meta, "status: candidate").into_owned() } else { format!("{meta}\nstatus: candidate") };
    format!("{}{meta}{}{}", &found[1], &found[3], &charter[found[0].len()..])
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ImportOptions {
    pub overwrite: bool,
    /// Hooks run commands, so a person has to agree.
    pub allow_hooks: bool,
    /// Only say what would happen.
    pub dry_run: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Imported {
    pub written: Vec<String>,
    pub skipped: Vec<Skipped>,
    /// Charters that arrived as candidates.
    pub candidates: Vec<String>,
}

/// Writes the files of a bundle into the project in `root`.
pub fn import(bundle: &TeamBundle, root: &Path, options: ImportOptions) -> Result<Imported> {
    let mut result = Imported::default();
    for BundleFile { path, content } in &bundle.files {
        // `.knoxcoder/agents/../hooks.json` is the hooks file.
        let normal = normalize(path);
        if !is_allowed_path(path) || !is_allowed_path(&normal) {
            result.skipped.push(skip(path, "path not allowed"));
            continue;
        }
        let file = root.join(&normal);
        let problem = if normal == HOOKS && !options.allow_hooks {
            Some("hooks run commands; pass --allow-hooks to import")
        } else if js::len(content) > MAX_FILE_BYTES {
            Some("larger than 256 KB")
        } else if file.exists() && !options.overwrite {
            Some("exists (use --force to overwrite)")
        } else {
            None
        };
        if let Some(problem) = problem {
            result.skipped.push(skip(normal, problem));
            continue;
        }
        let mut content = content.clone();
        if normal.starts_with(ROLES) {
            let marked = mark_candidate(&content);
            if marked != content || re!(r"(?m)^status:\s*candidate\s*$").is_match(&marked) {
                result.candidates.push(normal.clone());
            }
            content = marked;
        }
        if !options.dry_run {
            let written = fs::create_dir_all(file.parent().unwrap_or(root)).and_then(|()| fs::write(&file, content));
            written.with_context(|| format!("Could not write {}", file.display()))?;
        }
        result.written.push(normal);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_util::testing::TempDir;

    fn project(files: &[(&str, &str)]) -> TempDir {
        let dir = TempDir::new("team");
        for (path, content) in files {
            let file = dir.path().join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, content).unwrap();
        }
        dir
    }

    fn paths(bundle: &TeamBundle) -> Vec<&str> {
        let mut paths: Vec<&str> = bundle.files.iter().map(|file| file.path.as_str()).collect();
        paths.sort_unstable();
        paths
    }

    fn bundle(files: &[(&str, &str)]) -> TeamBundle {
        let files = files.iter().map(|(path, content)| BundleFile { path: path.to_string(), content: content.to_string() }).collect();
        TeamBundle { format: FORMAT.into(), version: 1, name: "team".into(), created_at: "2026-01-02T03:04:05.678Z".into(), files, signature: None }
    }

    const FORCE: ImportOptions = ImportOptions { overwrite: true, allow_hooks: true, dry_run: false };

    #[test]
    fn a_bundle_carries_the_setup() {
        let from = project(&[
            (".knoxrules", "be brief\n"),
            ("skills/deploy/SKILL.md", "---\nname: deploy\n---\nsteps\n"),
            (".knoxcoder/agents/reviewer.md", "---\nname: reviewer\n---\nreview\n"),
            (".knox/agents/external.md", "---\nname: external\n---\nmarketplace\n"),
            (".knoxcoder/hooks.json", "{\"hooks\":{}}"),
            (".knoxcoder/config.yaml", "apiKey: nope\n"),
            ("src/app.ts", "x"),
        ]);
        let (bundle, skipped) = export(from.path(), Some("team"), Vec::new());
        assert_eq!(paths(&bundle), [".knoxcoder/agents/reviewer.md", ".knoxcoder/hooks.json", ".knoxrules", "skills/deploy/SKILL.md"]);
        assert_eq!(skipped, []);
        assert_eq!(parse(&js::stringify_pretty(&bundle).unwrap()).unwrap(), bundle);

        let to = project(&[]);
        let result = import(&bundle, to.path(), ImportOptions::default()).unwrap();
        assert_eq!((result.written.len(), result.skipped.len(), result.skipped[0].path.as_str()), (3, 1, HOOKS));
        assert!(!to.path().join(".knoxcoder/config.yaml").exists() && !to.path().join(HOOKS).exists());
        import(&bundle, to.path(), FORCE).unwrap();
        assert_eq!(fs::read_to_string(to.path().join(HOOKS)).unwrap(), "{\"hooks\":{}}");
    }

    #[test]
    fn the_department_travels_without_its_state() {
        let from = project(&[
            (".knoxcoder/org/org.yaml", "version: 1\npreset: solo\n"),
            (".knoxcoder/org/roles/backend-lead.md", "---\nrole: tech-lead\n---\nlead\n"),
            (".knoxcoder/org/roles/notes.txt", "not a charter"),
            (".knoxcoder/org/adr/0001-use-sqlite.md", "# ADR 1\n"),
            (".knoxcoder/org/org.sqlite", "SQLite format 3"),
            (".knoxcoder/org/tickets/KX-1.json", "{}"),
        ]);
        let (mut bundle, _) = export(from.path(), Some("org"), Vec::new());
        let expected = [".knoxcoder/org/adr/0001-use-sqlite.md", ".knoxcoder/org/org.yaml", ".knoxcoder/org/roles/backend-lead.md"];
        assert_eq!(paths(&bundle), expected);
        for path in [".knoxcoder/org/org.sqlite", ".knoxcoder/org/roles/run.sh", ".knoxcoder/org/roles/../../hooks.json"] {
            bundle.files.push(BundleFile { path: path.into(), content: "x".into() });
        }
        let to = project(&[]);
        let result = import(&bundle, to.path(), ImportOptions::default()).unwrap();
        assert_eq!(result.written.len(), 3);
        assert_eq!(result.candidates, [expected[2]]);
        let reasons: Vec<&str> = result.skipped.iter().map(|skipped| skipped.reason.as_str()).collect();
        assert_eq!(reasons, ["path not allowed", "path not allowed", "hooks run commands; pass --allow-hooks to import"]);
    }

    #[test]
    fn a_file_that_exists_stays() {
        let to = project(&[(".knoxrules", "mine\n")]);
        let bundle = bundle(&[(".knoxrules", "new\n")]);
        let read = || fs::read_to_string(to.path().join(".knoxrules")).unwrap();
        assert_eq!(import(&bundle, to.path(), ImportOptions::default()).unwrap().written, [""; 0]);
        import(&bundle, to.path(), ImportOptions { dry_run: true, ..FORCE }).unwrap();
        assert_eq!(read(), "mine\n");
        import(&bundle, to.path(), FORCE).unwrap();
        assert_eq!(read(), "new\n");
    }

    #[test]
    fn secrets_and_other_places_are_refused() {
        let secret = format!("token sk-ant-{}\n", "api03-abcdefghijklmnopqrstuvwxyz0123456789ABCDEF");
        let from = project(&[(".knoxrules", &secret), ("AGENTS.md", "ok\n"), ("skills/a/bin", "\0")]);
        let recipe = |path: &str, content: &str| BundleFile { path: path.into(), content: content.into() };
        let recipes =
            vec![recipe("skills/r/SKILL.md", "one"), recipe("skills/r/SKILL.md", "two"), recipe("skills/a/bin", ""), recipe("skills/s/SKILL.md", &secret)];
        let (exported, skipped) = export(from.path(), None, recipes);
        assert_eq!(paths(&exported), ["AGENTS.md", "skills/r/SKILL.md"]);
        assert_eq!(skipped, [skip(".knoxrules", "contains what looks like a secret"), skip("skills/a/bin", "binary file")]);
        assert_eq!(exported.name, from.path().file_name().unwrap().to_str().unwrap());

        let evil = ["../escape.txt", "skills/../../escape.txt", "/etc/passwd", "src/app.ts", "C:/x", "skills", "", ".knox/agents/reviewer.md", "..\\skills\\x"];
        let result = import(&bundle(&evil.map(|path| (path, "x"))), from.path(), FORCE).unwrap();
        assert_eq!((result.written.len(), result.skipped.len()), (0, evil.len()));
        assert!(is_allowed_path("skills/a/SKILL.md") && is_allowed_path(".knoxcoder/agents/reviewer.MD"));
    }

    #[test]
    fn other_files_are_not_bundles() {
        let cases = [
            ("nope", "not valid JSON"),
            ("{\"format\":\"other\"}", "not a Knox team bundle"),
            ("{\"format\":\"knox-team-bundle\",\"version\":99,\"files\":[]}", "bundle version 99 is newer than this Knox understands (1)"),
            ("{\"format\":\"knox-team-bundle\",\"files\":[]}", "bundle version undefined is newer than this Knox understands (1)"),
        ];
        for (text, error) in cases {
            assert_eq!(parse(text).unwrap_err().to_string(), error);
        }
    }

    /// `tests/fixtures/team-bundle.json` was signed by 2.x with the key of 32 sevens.
    #[test]
    fn signatures() {
        let text = include_str!("../tests/fixtures/team-bundle.json");
        let mut signed = parse(text).unwrap();
        let id = key_id(&signed.signature.as_ref().unwrap().public_key).unwrap();
        let valid = |trusted| Trust::Valid { key_id: id.clone(), trusted };
        assert_eq!(signed.verify(&[]), valid(false));
        assert_eq!(signed.verify(std::slice::from_ref(&id)), valid(true));
        signed.files.reverse();
        assert_eq!(signed.verify(&[]), valid(false));
        signed.files.reverse();
        signed.signature = None;
        assert_eq!(signed.verify(&[]), Trust::Unsigned);
        signed.sign(&to_pem(&[7; 32])).unwrap();
        assert_eq!(js::stringify_pretty(&signed).unwrap(), text);

        let mut tampered = signed.clone();
        tampered.files[0].content.push('!');
        assert_eq!(tampered.verify(&[]), Trust::Invalid { key_id: Some(id.clone()), reason: "the files do not match the signature".into() });
        signed.sign(&generate_key().unwrap()).unwrap();
        assert!(matches!(signed.verify(std::slice::from_ref(&id)), Trust::Valid { trusted: false, key_id } if key_id != id));
        signed.signature.as_mut().unwrap().public_key = "AAAA".into();
        assert!(matches!(signed.verify(&[]), Trust::Invalid { reason, .. } if reason == "the key is not an ed25519 key"));
        assert!(signed.sign("no key").is_err());
    }

    #[test]
    fn charters_arrive_as_candidates() {
        let cases = [
            ("---\nrole: x\nstatus: active\n---\nbody", "---\nrole: x\nstatus: candidate\n---\nbody"),
            ("---\r\nstatus: active\r\nrole: x\r\n---\r\nbody", "---\r\nstatus: candidate\r\nrole: x\r\n---\r\nbody"),
            ("---\nrole: x\n---\n", "---\nrole: x\nstatus: candidate\n---\n"),
            ("---\nname: helper\n---\n", "---\nname: helper\n---\n"),
            ("no front matter", "no front matter"),
        ];
        for (text, expected) in cases {
            assert_eq!(mark_candidate(text), expected);
        }
    }
}
