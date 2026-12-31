// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! TLS to a database: what `ssl` of a connection says, with the names that Node gives these options, and the check of the server.
//!
//! The certificate and the name of the server are checked unless the connection says otherwise. No error holds a key.

use super::x509;
use crate::context::params::Params;
use anyhow::{Context as _, Result, anyhow, bail, ensure};
use knox_util::i18n::t_with;
use knox_util::log::Logger;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::{verify_server_cert_signed_by_trust_anchor, verify_server_name};
use rustls::crypto::{WebPkiSupportedAlgorithms, aws_lc_rs, verify_tls12_signature, verify_tls13_signature, verify_tls13_signature_with_raw_key};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, SubjectPublicKeyInfoDer, UnixTime};
use rustls::server::ParsedCertificate;
use rustls::version::{TLS12, TLS13};
use rustls::{CertificateError, ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme, SupportedProtocolVersion};
use serde_json::Value;
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

const LOG: Logger = Logger("databases");

/// The authorities of Amazon RDS, which `ssl: "Amazon RDS"` trusts.
const AMAZON_RDS: &str = include_str!("amazon-rds.pem");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Check {
    Full,
    /// Not the name of the server.
    Issuer,
    Nothing,
}

/// The options that tell people how to trust a server, in the words of their connection.
pub struct Hints {
    pub ca: &'static str,
    pub trust: &'static str,
    /// For a certificate that is good but has another name.
    pub any_name: &'static str,
    /// For no TLS at all.
    pub off: &'static str,
}

pub struct Tls {
    pub check: Check,
    /// Who may sign the certificate of the server; empty for the authorities of the system and of Mozilla.
    pub ca: Vec<CertificateDer<'static>>,
    pub identity: Option<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>)>,
    /// Instead of the host.
    pub server_name: Option<String>,
    pub versions: Vec<&'static SupportedProtocolVersion>,
    /// The protocol inside, for a server that wants to know it.
    pub protocol: Option<&'static [u8]>,
}

impl Default for Tls {
    fn default() -> Self {
        Self { check: Check::Full, ca: Vec::new(), identity: None, server_name: None, versions: vec![&TLS13, &TLS12], protocol: None }
    }
}

/// A text or a list of texts, one below the other.
fn joined(options: &Params, key: &str) -> Option<String> {
    match options.get(key)? {
        Value::Array(parts) => Some(parts.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n")),
        _ => options.text(key),
    }
}

fn certificates(pem: &str, name: &str) -> Result<Vec<CertificateDer<'static>>> {
    let found = CertificateDer::pem_slice_iter(pem.as_bytes()).collect::<Result<Vec<_>, _>>();
    found.ok().filter(|found| !found.is_empty()).with_context(|| format!("`{name}` has no certificate in the PEM format"))
}

impl Tls {
    /// `ssl` of a connection; `None` for no TLS.
    pub fn from_setting(setting: Option<&Value>) -> Result<Option<Self>> {
        Ok(match setting {
            None | Some(Value::Null | Value::Bool(false)) => None,
            Some(Value::String(text)) => match text.as_str() {
                "" | "0" | "false" | "disable" => None,
                "no-verify" => Some(Self { check: Check::Nothing, ..Self::default() }),
                "Amazon RDS" => Some(Self { ca: certificates(AMAZON_RDS, "ssl")?, ..Self::default() }),
                _ => Some(Self::default()),
            },
            Some(options @ Value::Object(_)) => Some(Self::from_options(&Params::from(Some(options)))?),
            Some(_) => Some(Self::default()),
        })
    }

    /// The options of Node's `tls.connect` that a file can hold, and `verifyIdentity` of `mysql2`.
    pub fn from_options(options: &Params) -> Result<Self> {
        ensure!(options.get("pfx").is_none(), "`ssl.pfx` cannot be used; give the certificate and its key as `ssl.cert` and `ssl.key`");
        let check = match (options.flag("rejectUnauthorized"), options.flag("verifyIdentity")) {
            (Some(false), _) => Check::Nothing,
            (_, Some(false)) => Check::Issuer,
            _ => Check::Full,
        };
        let identity = match (joined(options, "cert"), joined(options, "key")) {
            (Some(certificate), Some(key)) => {
                Some((certificates(&certificate, "ssl.cert")?, private_key(&key, options.text("passphrase").as_deref()).context("Cannot use `ssl.key`")?))
            }
            (None, None) => None,
            _ => bail!("`ssl.cert` and `ssl.key` belong together"),
        };
        let version = |key| options.text(key).map(|text| text.trim_start_matches("TLSv").parse().unwrap_or(0.0_f64));
        let (min, max) = (version("minVersion").unwrap_or(0.0), version("maxVersion").unwrap_or(2.0));
        let versions: Vec<_> = [(1.3, &TLS13), (1.2, &TLS12)].into_iter().filter(|(number, _)| (min..=max).contains(number)).map(|found| found.1).collect();
        ensure!(!versions.is_empty(), "`ssl` asks for a version of TLS that is neither 1.2 nor 1.3");
        Ok(Self {
            check,
            ca: joined(options, "ca").map(|pem| certificates(&pem, "ssl.ca")).transpose()?.unwrap_or_default(),
            identity,
            server_name: options.text("servername"),
            versions,
            protocol: None,
        })
    }

    /// Talks TLS on `stream`, which leads to `host`.
    pub async fn connect<S: AsyncRead + AsyncWrite + Unpin>(self, stream: S, host: &str, hints: &Hints) -> Result<TlsStream<S>> {
        let name = self.server_name.clone().unwrap_or_else(|| host.to_string());
        let name = ServerName::try_from(name).map_err(|_| anyhow!("`{host}` cannot be the name of a TLS server"))?;
        let connector = TlsConnector::from(Arc::new(self.config().await?));
        connector.connect(name, stream).await.map_err(|error| match error.get_ref().and_then(|error| error.downcast_ref()) {
            Some(rustls::Error::InvalidCertificate(reason @ (CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. }))) => {
                anyhow!(t_with("databaseNameRefused", &[("error", &reason), ("option", &hints.any_name)]))
            }
            Some(rustls::Error::InvalidCertificate(reason)) => {
                anyhow!(t_with("databaseCertificateRefused", &[("error", &reason), ("ca", &hints.ca), ("option", &hints.trust)]))
            }
            _ => anyhow!(error).context("TLS with the server failed"),
        })
    }

    async fn config(self) -> Result<ClientConfig> {
        let provider = Arc::new(aws_lc_rs::default_provider());
        let mut roots = RootCertStore::empty();
        if !self.ca.is_empty() {
            for certificate in &self.ca {
                let is_old = x509::Certificate::parse(certificate).is_some_and(|it| it.is_version_1);
                if !is_old {
                    roots.add(certificate.clone()).context("Cannot use a certificate of `ssl.ca`")?;
                }
            }
        } else if self.check != Check::Nothing {
            roots = tokio::task::spawn_blocking(known_authorities).await?;
        }
        let verifier = Verifier { check: self.check, roots, ca: self.ca, algorithms: provider.signature_verification_algorithms };
        let builder = ClientConfig::builder_with_provider(provider).with_protocol_versions(&self.versions)?;
        let builder = builder.dangerous().with_custom_certificate_verifier(Arc::new(verifier));
        let mut config = match self.identity {
            Some((chain, key)) => builder.with_client_auth_cert(chain, key).map_err(|_| anyhow!("`ssl.cert` and `ssl.key` do not fit together"))?,
            None => builder.with_no_client_auth(),
        };
        config.alpn_protocols.extend(self.protocol.map(<[u8]>::to_vec));
        Ok(config)
    }
}

fn private_key(pem: &str, passphrase: Option<&str>) -> Result<PrivateKeyDer<'static>> {
    let decrypted = match passphrase {
        Some(passphrase) if pem.contains("ENCRYPTED") => Some(knox_llm::http::decrypt_key(pem, passphrase)?),
        _ => None,
    };
    PrivateKeyDer::from_pem_slice(decrypted.as_deref().unwrap_or(pem).as_bytes()).map_err(|_| anyhow!("it is no private key in the PEM format"))
}

/// The authorities of Mozilla, which Node has built in, and those of the system.
fn known_authorities() -> RootCertStore {
    let mut roots = RootCertStore::empty();
    roots.add_parsable_certificates(webpki_root_certs::TLS_SERVER_ROOT_CERTS.iter().cloned());
    let system = rustls_native_certs::load_native_certs();
    for error in system.errors {
        LOG.debug(format!("a certificate of the system cannot be read: {error}"));
    }
    roots.add_parsable_certificates(system.certs);
    roots
}

#[derive(Debug)]
struct Verifier {
    check: Check,
    roots: RootCertStore,
    ca: Vec<CertificateDer<'static>>,
    algorithms: WebPkiSupportedAlgorithms,
}

impl Verifier {
    /// webpki takes neither certificates of version 1 nor an authority that is the server itself, which is what a certificate that signs
    /// itself mostly is. `ca` names both cases exactly: the certificate, or the one that signed it.
    fn is_directly_trusted(&self, certificate: &CertificateDer, own: &x509::Certificate) -> bool {
        let is_issuer = |it: x509::Certificate| (own.is_version_1 || it.is_version_1) && own.is_signed_by(&it, self.algorithms.all);
        self.ca.contains(certificate) || self.ca.iter().filter_map(|authority| x509::Certificate::parse(authority)).any(is_issuer)
    }

    fn check_name(certificate: &CertificateDer, parsed: Option<&ParsedCertificate>, name: &ServerName) -> Result<(), rustls::Error> {
        let result = parsed.map_or(Err(CertificateError::NotValidForName.into()), |parsed| verify_server_name(parsed, name));
        let has_names =
            matches!(&result, Err(rustls::Error::InvalidCertificate(CertificateError::NotValidForNameContext { presented, .. })) if !presented.is_empty());
        match name {
            // The common name counts only for a certificate without a list of names.
            ServerName::DnsName(host) if result.is_err() && !has_names => {
                let named = x509::Certificate::parse(certificate).is_some_and(|it| it.names(host.as_ref()));
                if named { Ok(()) } else { result }
            }
            _ => result,
        }
    }
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        certificate: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        _ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if self.check == Check::Nothing {
            return Ok(ServerCertVerified::assertion());
        }
        let parsed = ParsedCertificate::try_from(certificate);
        let own = x509::Certificate::parse(certificate);
        match (&parsed, own) {
            (_, Some(own)) if self.is_directly_trusted(certificate, &own) => {
                if !own.is_valid_at(now) {
                    return Err(CertificateError::Expired.into());
                }
            }
            (Ok(parsed), _) => verify_server_cert_signed_by_trust_anchor(parsed, &self.roots, intermediates, now, self.algorithms.all)?,
            (Err(_), Some(own)) if own.is_version_1 => return Err(CertificateError::UnknownIssuer.into()),
            (Err(error), _) => return Err(error.clone()),
        }
        if self.check == Check::Full {
            Self::check_name(certificate, parsed.as_ref().ok(), name)?;
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        // Whoever is not checked needs no proof either, and very old certificates have keys that rustls refuses.
        if self.check == Check::Nothing {
            return Ok(HandshakeSignatureValid::assertion());
        }
        if ParsedCertificate::try_from(certificate).is_ok() {
            return verify_tls12_signature(message, certificate, signed, &self.algorithms);
        }
        let own = x509::Certificate::parse(certificate).ok_or(CertificateError::BadEncoding)?;
        let mut algorithms = self.algorithms.mapping.iter().filter(|(scheme, _)| *scheme == signed.scheme).flat_map(|(_, algorithms)| algorithms.iter());
        if algorithms.any(|algorithm| own.key().verifies(*algorithm, message, signed.signature())) {
            Ok(HandshakeSignatureValid::assertion())
        } else {
            Err(CertificateError::BadSignature.into())
        }
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        if self.check == Check::Nothing {
            return Ok(HandshakeSignatureValid::assertion());
        }
        if ParsedCertificate::try_from(certificate).is_ok() {
            return verify_tls13_signature(message, certificate, signed, &self.algorithms);
        }
        let own = x509::Certificate::parse(certificate).ok_or(CertificateError::BadEncoding)?;
        verify_tls13_signature_with_raw_key(message, &SubjectPublicKeyInfoDer::from(own.key().info), signed, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::databases::testing::{Authority, Identity, version_1};
    use serde_json::json;

    const HINTS: Hints = Hints { ca: "CA", trust: "TRUST", any_name: "ANY", off: "OFF" };

    /// Whether a client with `options` talks to a server with `identity`, or why not.
    async fn connect(authority: &Authority, identity: &Identity, needs_client: bool, host: &str, options: Value) -> Result<(), String> {
        let (client, server) = tokio::io::duplex(1 << 16);
        let acceptor = authority.acceptor(identity, needs_client);
        let server = tokio::spawn(async move { tokio::io::AsyncReadExt::read_u8(&mut acceptor.accept(server).await?).await });
        let mut stream = Tls::from_setting(Some(&options)).unwrap().unwrap().connect(client, host, &HINTS).await.map_err(|error| format!("{error:#}"))?;
        tokio::io::AsyncWriteExt::write_all(&mut stream, b"x").await.map_err(|error| error.to_string())?;
        // With TLS 1.3 only the server knows whether it takes the certificate of the client.
        server.await.unwrap().map(drop).map_err(|error| error.to_string())
    }

    #[tokio::test]
    async fn the_server_is_checked_unless_the_connection_says_otherwise() {
        let authority = Authority::new();
        let own = authority.issue(&["db.example.com", "10.0.0.1"], "other.example.com");
        let run = async |host: &str, options: Value| connect(&authority, &own, false, host, options).await;
        let ca = authority.pem();
        for (host, options) in [
            ("db.example.com", json!({ "ca": ca })),
            ("10.0.0.1", json!({ "ca": [Authority::new().pem(), ca] })),
            ("db.example.com", json!({ "ca": ca, "maxVersion": "TLSv1.2" })),
            ("else.example.com", json!({ "ca": ca, "servername": "db.example.com" })),
            ("else.example.com", json!({ "ca": ca, "verifyIdentity": false })),
            ("else.example.com", json!({ "rejectUnauthorized": false })),
            ("db.example.com", json!("no-verify")),
        ] {
            assert_eq!(run(host, options.clone()).await, Ok(()), "{host} {options}");
        }
        for (host, options, words) in [
            ("db.example.com", json!(true), ["refused", "`CA`", "`TRUST`"]),
            ("db.example.com", json!({}), ["refused", "`CA`", "`TRUST`"]),
            ("db.example.com", json!("Amazon RDS"), ["refused", "`CA`", "`TRUST`"]),
            ("db.example.com", json!({ "ca": Authority::new().pem() }), ["refused", "`CA`", "`TRUST`"]),
            ("db.example.com", json!({ "ca": Authority::new().pem(), "verifyIdentity": false }), ["refused", "`CA`", "`TRUST`"]),
            ("else.example.com", json!({ "ca": ca }), ["another name", "db.example.com", "`ANY`"]),
            // The common name does not count beside a list of names.
            ("other.example.com", json!({ "ca": ca }), ["another name", "db.example.com", "`ANY`"]),
            ("10.0.0.2", json!({ "ca": ca }), ["another name", "10.0.0.2", "`ANY`"]),
        ] {
            let error = run(host, options.clone()).await.unwrap_err();
            assert!(words.iter().all(|word| error.contains(word)), "{host} {options}: {error}");
        }
    }

    #[tokio::test]
    async fn old_kinds_of_certificates_work() {
        let authority = Authority::new();
        let ca = authority.pem();
        let named = authority.issue(&[], "db.example.com");
        let old = Identity { certificate: version_1(&named.certificate, &authority.key()), key: named.key.clone() };
        let old_ca = version_1(&ca, &authority.key());
        for (identity, ca) in [(&named, &ca), (&old, &ca), (&named, &old_ca), (&old, &old_ca), (&named, &named.certificate), (&old, &old.certificate)] {
            for version in ["TLSv1.2", "TLSv1.3"] {
                let run =
                    async |host: &str| connect(&authority, identity, false, host, json!({ "ca": ca, "minVersion": version, "maxVersion": version })).await;
                assert_eq!(run("db.example.com").await, Ok(()), "{version}");
                assert!(run("else.example.com").await.unwrap_err().contains("another name"));
            }
        }
        for identity in [&named, &old] {
            for ca in [Authority::new().pem(), authority.issue(&[], "db.example.com").certificate] {
                assert!(connect(&authority, identity, false, "db.example.com", json!({ "ca": ca })).await.unwrap_err().contains("refused"));
            }
            assert_eq!(connect(&authority, identity, false, "db.example.com", json!({ "rejectUnauthorized": false })).await, Ok(()));
        }
    }

    #[tokio::test]
    async fn a_client_shows_its_certificate() {
        let authority = Authority::new();
        let (own, client) = (authority.issue(&["db"], "db"), authority.issue(&[], "me"));
        let options = json!({ "ca": authority.pem(), "cert": client.certificate, "key": client.key });
        assert_eq!(connect(&authority, &own, true, "db", options).await, Ok(()));
        assert!(connect(&authority, &own, true, "db", json!({ "ca": authority.pem() })).await.is_err());
        let stranger = Authority::new().issue(&[], "me");
        let mixed = json!({ "ca": authority.pem(), "cert": client.certificate, "key": stranger.key });
        assert_eq!(connect(&authority, &own, true, "db", mixed).await.unwrap_err(), "`ssl.cert` and `ssl.key` do not fit together");
    }

    #[test]
    fn settings_are_those_of_node() {
        let read = |setting: Value| Tls::from_setting(Some(&setting));
        assert!(Tls::from_setting(None).unwrap().is_none());
        for off in [json!(null), json!(false), json!(""), json!("false"), json!("disable")] {
            assert!(read(off).unwrap().is_none());
        }
        for (setting, check) in [
            (json!(true), Check::Full),
            (json!({}), Check::Full),
            (json!("require"), Check::Full),
            (json!({ "verifyIdentity": true }), Check::Full),
            (json!({ "verifyIdentity": false }), Check::Issuer),
            (json!({ "rejectUnauthorized": false, "verifyIdentity": true }), Check::Nothing),
        ] {
            assert_eq!(read(setting.clone()).unwrap().unwrap().check, check, "{setting}");
        }
        assert_eq!(read(json!("Amazon RDS")).unwrap().unwrap().ca.len(), 92);
        assert_eq!(read(json!({ "minVersion": "TLSv1.3" })).unwrap().unwrap().versions, [&TLS13]);
        assert_eq!(read(json!({ "minVersion": "TLSv1", "maxVersion": "TLSv1.2" })).unwrap().unwrap().versions, [&TLS12]);
        for (setting, part) in [
            (json!({ "maxVersion": "TLSv1.1" }), "neither 1.2 nor 1.3"),
            (json!({ "pfx": "SECRET" }), "`ssl.cert` and `ssl.key`"),
            (json!({ "ca": "SECRET" }), "`ssl.ca` has no certificate"),
            (json!({ "key": "SECRET" }), "belong together"),
            (json!({ "cert": Authority::new().pem(), "key": "SECRET" }), "Cannot use `ssl.key`"),
        ] {
            let error = format!("{:?}", read(setting).err().unwrap());
            assert!(error.contains(part) && !error.contains("SECRET"), "{error}");
        }
    }
}
