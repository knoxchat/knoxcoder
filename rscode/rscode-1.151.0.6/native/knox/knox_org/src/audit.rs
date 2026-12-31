// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The log of a time range as a file for an auditor (`auditExport.ts`, ORG-105): without secrets, and signed.
//!
//! The file `knox-org-audit` v1 has every event with the chain before it, so each link can be computed again, a SHA-256 of all that, and
//! an HMAC of the SHA-256 with a key that never leaves this machine (`~/.knoxcoder/org/hmac.key`). When a secret was taken out of a reason, its
//! link cannot be computed any more; the check lists such links. Nothing is written to the store.

use crate::store::events::{ChainFields, OrgEvent, canonical_json, chain_hash};
use crate::store::{OrgStore, org_root};
use anyhow::{Context, Result, bail, ensure};
use knox_types::protocol::org::OrgAuditExported;
use knox_util::{atomic, crypto, js, redact};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::PathBuf;
use std::{fs, io};

const FORMAT: &str = "knox-org-audit";
const VERSION: u32 = 1;
const MAX_EVENTS: usize = 200_000;
const MAX_PROBLEMS: usize = 50;
/// JavaScript's `Number.MAX_SAFE_INTEGER`: a range without an end.
const NO_END: i64 = 9_007_199_254_740_991;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditEvent {
    pub seq: i64,
    pub at: i64,
    pub actor: String,
    pub kind: String,
    pub id: String,
    pub op: String,
    pub before_hash: Option<String>,
    pub after_hash: Option<String>,
    pub reason: Option<String>,
    /// The reason had a secret, so the chain cannot be computed from it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reason_redacted: bool,
    pub chain: String,
    pub prev_chain: String,
    #[serde(default)]
    pub row: Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct AuditRange {
    pub from: i64,
    pub to: i64,
}

#[serde_with::skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditExport {
    pub format: &'static str,
    pub version: u32,
    pub project_id: String,
    pub range: AuditRange,
    pub exported_at: i64,
    pub redacted: bool,
    pub events: Vec<AuditEvent>,
    /// Of the canonical JSON of the fields above.
    pub content_sha256: Option<String>,
    pub hmac_sha256: Option<String>,
    pub hmac_key_id: Option<String>,
}

/// The key of this machine.
#[derive(Clone)]
pub struct AuditKey(Vec<u8>);

impl AuditKey {
    /// At least 32 bytes, or nothing.
    pub fn new(key: Vec<u8>) -> Option<Self> {
        (key.len() >= 32).then_some(Self(key))
    }

    fn path() -> PathBuf {
        org_root().join("hmac.key")
    }

    /// `None` when this machine never signed anything.
    pub fn read() -> Result<Option<Self>> {
        let path = Self::path();
        match fs::read(&path) {
            Ok(key) => Self::new(key).map(Some).with_context(|| format!("the key {} is damaged; delete it to get a new one", path.display())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error).with_context(|| format!("cannot read {}", path.display())),
        }
    }

    pub fn read_or_create() -> Result<Self> {
        if let Some(key) = Self::read()? {
            return Ok(key);
        }
        let path = Self::path();
        fs::create_dir_all(org_root())?;
        // Two UUIDs have 244 random bits.
        let key = crypto::hmac_sha256(crypto::uuid().as_bytes(), crypto::uuid().as_bytes());
        match atomic::write_new(&path, &key, Some(0o600)) {
            // Another window made one meanwhile.
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Self::read()?.context("the key of the log is gone"),
            written => written.map(|()| Self(key)).with_context(|| format!("cannot write {}", path.display())),
        }
    }

    pub fn id(&self) -> String {
        crypto::sha256_hex(crypto::hex(&self.0))[..16].into()
    }

    fn sign(&self, content: &str) -> String {
        crypto::hex(&crypto::hmac_sha256(&self.0, content.as_bytes()))
    }
}

/// Every text in a value without its secrets.
fn redact_deep(value: Value) -> Value {
    match value {
        Value::String(text) => redact::redact_secrets(&text).into(),
        Value::Array(items) => items.into_iter().map(redact_deep).collect(),
        Value::Object(fields) => fields.into_iter().map(|(key, value)| (key, redact_deep(value))).collect::<Map<_, _>>().into(),
        value => value,
    }
}

/// The events from `from` to `to`, both included; `None` is without a limit.
pub fn export(store: &OrgStore, from: Option<i64>, to: Option<i64>, key: Option<&AuditKey>) -> Result<AuditExport> {
    let range = AuditRange { from: from.unwrap_or(0), to: to.unwrap_or(NO_END) };
    ensure!(range.from <= range.to, "the range starts after it ends");
    let mut events: Vec<AuditEvent> = Vec::new();
    let mut last_chain = String::new();
    store.each_event(None, |event| {
        let OrgEvent { seq, at, actor, kind, id, op, before_hash, after_hash, reason, row, chain } = event;
        let prev_chain = std::mem::replace(&mut last_chain, chain.clone());
        if !(range.from..=range.to).contains(&at) {
            return Ok(());
        }
        ensure!(events.len() < MAX_EVENTS, "more than {MAX_EVENTS} events in the range; export a shorter one");
        let redacted = reason.as_deref().map(|reason| redact::redact_secrets(reason).into_owned());
        let reason_redacted = redacted != reason;
        let (op, row) = (op.as_str().into(), redact_deep(row.unwrap_or_default()));
        events.push(AuditEvent { seq, at, actor, kind, id, op, before_hash, after_hash, reason: redacted, reason_redacted, chain, prev_chain, row });
        Ok(())
    })?;
    let (project_id, exported_at) = (store.project(), store.now());
    let mut file = AuditExport {
        format: FORMAT,
        version: VERSION,
        project_id,
        range,
        exported_at,
        redacted: true,
        events,
        content_sha256: None,
        hmac_sha256: None,
        hmac_key_id: None,
    };
    let content = crypto::sha256_hex(canonical_json(serde_json::to_value(&file)?));
    file.hmac_sha256 = key.map(|key| key.sign(&content));
    file.hmac_key_id = key.map(AuditKey::id);
    file.content_sha256 = Some(content);
    Ok(file)
}

/// Writes an export beside the store, readable by the user only.
pub fn write(store: &OrgStore, from: Option<i64>, to: Option<i64>) -> Result<OrgAuditExported> {
    let file = export(store, from, to, Some(&AuditKey::read_or_create()?))?;
    let dir = store.dir().join("exports");
    let path = dir.join(format!("audit-{}.json", js::iso_string(file.exported_at).replace([':', '.'], "-")));
    let written = fs::create_dir_all(&dir).and_then(|()| atomic::write_with_mode(&path, js::stringify_pretty(&file)?, Some(0o600)));
    written.with_context(|| format!("cannot write {}", path.display()))?;
    Ok(OrgAuditExported { path: path.to_string_lossy().into(), events: file.events.len() as u64 })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Signature {
    Verified,
    /// Signed on another machine, or with a key that is gone.
    OtherKey,
    #[default]
    Unsigned,
}

/// What a check of an export found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Checked {
    /// Why the file cannot be trusted; empty when it is what Knox wrote.
    pub problems: Vec<String>,
    pub signature: Signature,
    pub events: usize,
    /// The events whose link cannot be computed, because a secret was taken out.
    pub unverifiable_links: Vec<i64>,
}

/// Checks the text of an export of this project (`verifyAuditExport`).
pub fn verify(text: &str, project_id: &str, key: Option<&AuditKey>) -> Checked {
    let mut checked = Checked::default();
    if let Err(problem) = check(text, project_id, key, &mut checked) {
        checked.problems.push(format!("{problem:#}"));
    }
    checked.problems.truncate(MAX_PROBLEMS);
    checked
}

fn check(text: &str, project_id: &str, key: Option<&AuditKey>, checked: &mut Checked) -> Result<()> {
    let Ok(file) = serde_json::from_str::<Value>(text) else { bail!("not JSON") };
    let not_ours = || format!("not a {FORMAT} v{VERSION} file");
    let Value::Object(mut body) = file else { bail!(not_ours()) };
    ensure!(body.get("format") == Some(&FORMAT.into()) && body.get("version") == Some(&VERSION.into()), not_ours());
    ensure!(body.get("projectId") == Some(&project_id.into()), "refused: the export belongs to another project");
    let mut take = |field: &str| body.shift_remove(field).and_then(|value| value.as_str().map(str::to_string)).unwrap_or_default();
    let [content, signature, key_id] = ["contentSha256", "hmacSha256", "hmacKeyId"].map(&mut take);
    let events = body.get("events").with_context(not_ours)?;
    let events = Vec::<AuditEvent>::deserialize(events).with_context(not_ours)?;
    checked.events = events.len();
    if crypto::sha256_hex(canonical_json(body.into())) != content {
        checked.problems.push("content digest mismatch: the file was changed after export".into());
    }
    checked.signature = match key.filter(|key| key.id() == key_id) {
        _ if signature.is_empty() => Signature::Unsigned,
        Some(key) if crypto::constant_time_eq(key.sign(&content).as_bytes(), signature.as_bytes()) => Signature::Verified,
        Some(_) => {
            checked.problems.push("HMAC mismatch".into());
            Signature::Unsigned
        }
        None => Signature::OtherKey,
    };
    let mut last_seq = -1;
    for event in &events {
        let AuditEvent { seq, at, actor, kind, id, op, before_hash, after_hash, reason, .. } = event;
        if *seq <= last_seq {
            checked.problems.push(format!("#{seq}: out of order"));
        }
        last_seq = *seq;
        if event.reason_redacted {
            checked.unverifiable_links.push(*seq);
            continue;
        }
        let (before_hash, after_hash, reason) = (before_hash.as_deref(), after_hash.as_deref(), reason.as_deref());
        if chain_hash(&event.prev_chain, ChainFields { seq: *seq, at: *at, actor, kind, id, op, before_hash, after_hash, reason }) != event.chain {
            checked.problems.push(format!("#{seq}: chain mismatch"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::By;
    use crate::testing::{TestStore, memo};

    fn store() -> TestStore {
        let store = TestStore::new();
        let secrets = "token ghp_abcdefghijklmnopqrstuvwxyz0123456789 leaked";
        let rows = [("first", Some("plain")), (secrets, Some("key=AKIAABCDEFGHIJKLMNOP")), ("third", None)];
        for (n, (body, reason)) in (1..).zip(rows) {
            store.put(&memo(n, "ceo", &format!("s{n}"), body), By { actor: "engineering-manager", reason }).unwrap();
        }
        store
    }

    fn text_of(file: &AuditExport) -> String {
        js::stringify(file).unwrap()
    }

    #[test]
    fn a_range_has_no_secrets_and_its_links_can_be_checked() {
        let store = store();
        let key = AuditKey::read_or_create().unwrap();
        let ats: Vec<i64> = store.events(Default::default()).unwrap().iter().map(|event| event.at).collect();
        let file = export(&store, Some(ats[0] + 1), Some(ats[2]), Some(&key)).unwrap();
        assert_eq!(file.events.iter().map(|event| (event.seq, event.id.as_str())).collect::<Vec<_>>(), [(2, "MM-2"), (3, "MM-3")]);
        let text = text_of(&file);
        assert!(!text.contains("ghp_abcdefghijklmnopqrstuvwxyz0123456789") && !text.contains("AKIAABCDEFGHIJKLMNOP"));
        assert!(file.events[0].reason_redacted);
        assert_eq!(file.events[1].prev_chain, file.events[0].chain);
        assert_eq!(file.hmac_key_id, Some(key.id()));
        let expected = Checked { problems: Vec::new(), signature: Signature::Verified, events: 2, unverifiable_links: vec![2] };
        assert_eq!(verify(&text, &store.project(), Some(&key)), expected);
        assert!(export(&store, Some(2), Some(1), None).unwrap_err().to_string().contains("starts after it ends"));
    }

    #[test]
    fn another_project_an_edit_a_wrong_signature_and_a_broken_chain_are_seen() {
        let store = store();
        let (project, key) = (store.project(), AuditKey::read_or_create().unwrap());
        let file = export(&store, None, None, Some(&key)).unwrap();
        let check = |file: &AuditExport, key: &AuditKey| verify(&text_of(file), &project, Some(key));
        assert_eq!(verify(&text_of(&file), "other", Some(&key)).problems, ["refused: the export belongs to another project"]);

        let mut edited = file.clone();
        edited.events[2].actor = "ceo".into();
        assert_eq!(check(&edited, &key).problems, ["content digest mismatch: the file was changed after export", "#3: chain mismatch"]);
        let mut swapped = file.clone();
        swapped.events.swap(1, 2);
        assert!(check(&swapped, &key).problems.contains(&"#2: out of order".to_string()));

        let forged = AuditExport { hmac_sha256: Some("0".repeat(64)), ..file.clone() };
        assert_eq!(check(&forged, &key).problems, ["HMAC mismatch"]);
        // The signature of another machine cannot be checked, but the rest can.
        let other = check(&file, &AuditKey::new(vec![7; 32]).unwrap());
        assert_eq!((other.problems.len(), other.signature), (0, Signature::OtherKey));
        assert_eq!(verify(&text_of(&export(&store, None, None, None).unwrap()), &project, None).signature, Signature::Unsigned);
        for (text, problem) in [
            ("not json", "not JSON"),
            ("[]", "not a knox-org-audit v1 file"),
            ("{\"format\":\"knox-org-audit\",\"version\":2}", "not a knox-org-audit v1 file"),
        ] {
            assert_eq!(verify(text, &project, Some(&key)).problems, [problem]);
        }
    }

    #[test]
    fn the_file_and_the_key_are_for_the_user_only_and_the_key_stays() {
        let store = store();
        let written = write(&store, None, None).unwrap();
        assert_eq!(written.events, 3);
        let path = PathBuf::from(&written.path);
        assert_eq!(path.parent().unwrap(), store.dir().join("exports"));
        #[cfg(unix)]
        for file in [&path, &AuditKey::path()] {
            let mode = std::os::unix::fs::PermissionsExt::mode(&fs::metadata(file).unwrap().permissions());
            assert_eq!(mode & 0o777, 0o600, "{}", file.display());
        }
        let key = fs::read(AuditKey::path()).unwrap();
        assert_eq!((key.len(), AuditKey::read_or_create().unwrap().0 == key), (32, true));
        let checked = verify(&fs::read_to_string(&path).unwrap(), &store.project(), AuditKey::read().unwrap().as_ref());
        assert_eq!((checked.problems.len(), checked.signature), (0, Signature::Verified));
        fs::write(AuditKey::path(), "short").unwrap();
        assert!(AuditKey::read_or_create().err().unwrap().to_string().contains("is damaged"));
    }
}
