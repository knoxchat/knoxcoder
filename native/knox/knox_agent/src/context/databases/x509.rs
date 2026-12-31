// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The few fields of a certificate that webpki does not show, for servers with certificates of their own: `openssl x509 -req` made
//! certificates of version 1 for years, and many have the name of the server only in the subject. OpenSSL, and so 2.x, takes both.
//! The bytes come from a server that nobody has checked yet.

use knox_util::js;
use rustls::pki_types::{SignatureVerificationAlgorithm, UnixTime};

const INTEGER: u8 = 0x02;
const BIT_STRING: u8 = 0x03;
const OBJECT_ID: u8 = 0x06;
const UTC_TIME: u8 = 0x17;
const GENERALIZED_TIME: u8 = 0x18;
const SEQUENCE: u8 = 0x30;
const SET: u8 = 0x31;
const VERSION: u8 = 0xa0;
/// 2.5.4.3
const COMMON_NAME: &[u8] = &[0x55, 0x04, 0x03];

pub(super) struct Certificate<'a> {
    /// Without extensions: no list of names, and nothing that says what it is for.
    pub is_version_1: bool,
    signed: &'a [u8],
    algorithm: &'a [u8],
    signature: &'a [u8],
    issuer: &'a [u8],
    subject: &'a [u8],
    /// The first and the last second, since 1970.
    valid: (i64, i64),
    key: PublicKey<'a>,
}

pub(super) struct PublicKey<'a> {
    /// The whole `SubjectPublicKeyInfo`.
    pub info: &'a [u8],
    algorithm: &'a [u8],
    bits: &'a [u8],
}

/// The next value: its tag, its body, and all its bytes; `rest` moves behind it.
pub(super) fn next<'a>(rest: &mut &'a [u8]) -> Option<(u8, &'a [u8], &'a [u8])> {
    let all = *rest;
    let (&tag, after) = all.split_first()?;
    let (&first, mut after) = after.split_first()?;
    let length = match first {
        0..=0x7f => usize::from(first),
        0x81..=0x83 => {
            let (bytes, behind) = after.split_at_checked(usize::from(first & 0x7f))?;
            after = behind;
            bytes.iter().fold(0, |length, byte| length << 8 | usize::from(*byte))
        }
        _ => return None,
    };
    let (body, behind) = after.split_at_checked(length)?;
    *rest = behind;
    Some((tag, body, &all[..all.len() - behind.len()]))
}

fn expect<'a>(rest: &mut &'a [u8], tag: u8) -> Option<&'a [u8]> {
    next(rest).filter(|found| found.0 == tag).map(|found| found.1)
}

/// The bytes of a bit string that has no odd bits.
fn bits<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
    expect(rest, BIT_STRING)?.strip_prefix(&[0])
}

/// `YYMMDDHHMMSSZ`, with the century in a generalized time.
fn time(rest: &mut &[u8]) -> Option<i64> {
    let (tag, body, _) = next(rest)?;
    let text = std::str::from_utf8(body).ok().filter(|text| text.is_ascii())?.strip_suffix('Z')?;
    let text = match tag {
        UTC_TIME => format!("{}{text}", if text.get(..2)? < "50" { "20" } else { "19" }),
        GENERALIZED_TIME => text.to_string(),
        _ => return None,
    };
    if text.len() != 14 {
        return None;
    }
    let iso = format!("{}-{}-{}T{}:{}:{}Z", &text[..4], &text[4..6], &text[6..8], &text[8..10], &text[10..12], &text[12..]);
    Some(js::parse_date(&iso)?.div_euclid(1000))
}

impl<'a> Certificate<'a> {
    pub fn parse(mut der: &'a [u8]) -> Option<Self> {
        let mut certificate = expect(&mut der, SEQUENCE)?;
        let (_, mut fields, signed) = next(&mut certificate).filter(|found| found.0 == SEQUENCE)?;
        let algorithm = expect(&mut certificate, SEQUENCE)?;
        let signature = bits(&mut certificate)?;
        let is_version_1 = fields.first() != Some(&VERSION);
        if !is_version_1 {
            next(&mut fields)?;
        }
        expect(&mut fields, INTEGER)?;
        // It is there twice, and only the outer one is not signed.
        if expect(&mut fields, SEQUENCE)? != algorithm {
            return None;
        }
        let issuer = expect(&mut fields, SEQUENCE)?;
        let mut validity = expect(&mut fields, SEQUENCE)?;
        let valid = (time(&mut validity)?, time(&mut validity)?);
        let subject = expect(&mut fields, SEQUENCE)?;
        let (_, mut key, info) = next(&mut fields).filter(|found| found.0 == SEQUENCE)?;
        let key = PublicKey { info, algorithm: expect(&mut key, SEQUENCE)?, bits: bits(&mut key)? };
        Some(Self { is_version_1, signed, algorithm, signature, issuer, subject, valid, key })
    }

    pub fn key(&self) -> &PublicKey<'a> {
        &self.key
    }

    pub fn is_valid_at(&self, now: UnixTime) -> bool {
        i64::try_from(now.as_secs()).is_ok_and(|now| (self.valid.0..=self.valid.1).contains(&now))
    }

    /// Whether the owner of `issuer` signed it.
    pub fn is_signed_by(&self, issuer: &Certificate, algorithms: &[&dyn SignatureVerificationAlgorithm]) -> bool {
        self.issuer == issuer.subject
            && algorithms
                .iter()
                .filter(|algorithm| algorithm.signature_alg_id().as_ref() == self.algorithm)
                .any(|algorithm| issuer.key.verifies(*algorithm, self.signed, self.signature))
    }

    /// Whether `host` is the last common name of the subject, which may begin with `*.`.
    pub fn names(&self, host: &str) -> bool {
        let mut rest = self.subject;
        let mut name = None;
        while let Some(mut attributes) = expect(&mut rest, SET) {
            while let Some(mut attribute) = expect(&mut attributes, SEQUENCE) {
                if expect(&mut attribute, OBJECT_ID) == Some(COMMON_NAME) {
                    name = next(&mut attribute).and_then(|(_, text, _)| std::str::from_utf8(text).ok());
                }
            }
        }
        let host = host.trim_end_matches('.');
        name.is_some_and(|name| match name.strip_prefix("*.") {
            Some(domain) => domain.contains('.') && host.split_once('.').is_some_and(|(first, rest)| !first.is_empty() && rest.eq_ignore_ascii_case(domain)),
            None => name.eq_ignore_ascii_case(host),
        })
    }
}

impl PublicKey<'_> {
    pub fn verifies(&self, algorithm: &dyn SignatureVerificationAlgorithm, message: &[u8], signature: &[u8]) -> bool {
        algorithm.public_key_alg_id().as_ref() == self.algorithm && algorithm.verify_signature(self.bits, message, signature).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::databases::testing::{Authority, version_1};
    use rustls::pki_types::CertificateDer;
    use rustls::pki_types::pem::PemObject;
    use std::time::Duration;

    fn der(pem: &str) -> CertificateDer<'static> {
        CertificateDer::from_pem_slice(pem.as_bytes()).unwrap()
    }

    #[test]
    fn a_certificate_is_read() {
        let authority = Authority::new();
        let algorithms = rustls::crypto::aws_lc_rs::default_provider().signature_verification_algorithms.all;
        let own = authority.issue(&["db.example.com"], "db.example.com");
        let (issuer, own, old) = (der(&authority.pem()), der(&own.certificate), der(&version_1(&own.certificate, &authority.key())));
        let stranger = der(&Authority::new().pem());
        let [issuer, own, old, stranger] = [&issuer, &own, &old, &stranger].map(|der| Certificate::parse(der).unwrap());
        assert_eq!((own.is_version_1, old.is_version_1), (false, true));
        for certificate in [own, old] {
            assert!(certificate.is_signed_by(&issuer, algorithms) && !certificate.is_signed_by(&stranger, algorithms));
            assert!(certificate.is_valid_at(UnixTime::since_unix_epoch(Duration::from_secs(1_800_000_000))));
            assert!(!certificate.is_valid_at(UnixTime::since_unix_epoch(Duration::from_secs(1))));
        }
    }

    #[test]
    fn names_of_a_subject() {
        let authority = Authority::new();
        for (name, host, fits) in [
            ("db.example.com", "DB.example.com", true),
            ("db.example.com", "db.example.com.", true),
            ("db.example.com", "x.db.example.com", false),
            ("*.example.com", "db.example.com", true),
            ("*.example.com", "a.db.example.com", false),
            ("*.example.com", "example.com", false),
            ("*.example.com", ".example.com", false),
            ("*.com", "example.com", false),
            ("*", "example", false),
        ] {
            let certificate = der(&authority.issue(&[], name).certificate);
            assert_eq!(Certificate::parse(&certificate).unwrap().names(host), fits, "{name} {host}");
        }
    }

    #[test]
    fn times_have_two_forms() {
        let read = |tag, text: &str| time(&mut &[&[tag, text.len() as u8], text.as_bytes()].concat()[..]);
        assert_eq!(read(UTC_TIME, "260102030405Z"), Some(1_767_323_045));
        assert_eq!(read(UTC_TIME, "700101000001Z"), Some(1));
        assert_eq!(read(GENERALIZED_TIME, "20260102030405Z"), Some(1_767_323_045));
        assert_eq!(read(GENERALIZED_TIME, "99991231235959Z"), Some(253_402_300_799));
        for (tag, text) in [
            (UTC_TIME, "2601020304Z"),
            (UTC_TIME, "Z"),
            (UTC_TIME, ""),
            (GENERALIZED_TIME, "20261302030405Z"),
            (UTC_TIME, "ü60102030405Z"),
            (4, "260102030405Z"),
        ] {
            assert_eq!(read(tag, text), None, "{text}");
        }
    }

    #[test]
    fn damaged_certificates_are_no_panics() {
        let authority = Authority::new();
        let whole = der(&authority.issue(&["db.example.com"], "db").certificate);
        for end in 0..whole.len() {
            assert!(Certificate::parse(&whole[..end]).is_none());
        }
        for place in 0..whole.len() {
            for wrong in [0, 0x30, 0x7f, 0x80, 0x83, 0xff] {
                let mut damaged = whole.to_vec();
                damaged[place] = wrong;
                if let Some(certificate) = Certificate::parse(&damaged) {
                    certificate.names("db");
                }
            }
        }
    }
}
