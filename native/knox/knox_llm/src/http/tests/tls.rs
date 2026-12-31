// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Custom certificates against a TLS server with its own authority.

use super::*;
use knox_util::testing::TempDir;
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair};
use std::path::PathBuf;
use std::sync::Arc;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use tokio_rustls::rustls::server::WebPkiClientVerifier;
use tokio_rustls::rustls::{RootCertStore, ServerConfig, crypto::aws_lc_rs};

/// With a name of its own: Windows takes a certificate that is called like its issuer for one that signed itself.
fn certificate_of(name: &str, hosts: Vec<String>) -> CertificateParams {
    let mut params = CertificateParams::new(hosts).unwrap();
    params.distinguished_name.push(DnType::CommonName, name);
    params
}

struct Authority {
    issuer: CertifiedIssuer<'static, KeyPair>,
    dir: TempDir,
}

impl Authority {
    fn new() -> Self {
        let mut params = certificate_of("Knox Test Authority", Vec::new());
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let issuer = CertifiedIssuer::self_signed(params, KeyPair::generate().unwrap()).unwrap();
        Self { issuer, dir: TempDir::new("tls") }
    }

    fn write(&self, name: &str, text: &str) -> String {
        let path: PathBuf = self.dir.path().join(name);
        std::fs::write(&path, text).unwrap();
        path.to_string_lossy().into_owned()
    }

    fn signed(&self, name: &str) -> (rcgen::Certificate, KeyPair) {
        let key = KeyPair::generate().unwrap();
        (certificate_of(name, vec![name.to_string()]).signed_by(&key, &self.issuer).unwrap(), key)
    }

    async fn server(&self, client_certificate: bool) -> Server {
        let (certificate, key) = self.signed("127.0.0.1");
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from(self.issuer.der().to_vec())).unwrap();
        let provider = Arc::new(aws_lc_rs::default_provider());
        let config = ServerConfig::builder_with_provider(provider.clone()).with_safe_default_protocol_versions().unwrap();
        let config = if client_certificate {
            config.with_client_cert_verifier(WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider).build().unwrap())
        } else {
            config.with_no_client_auth()
        };
        let config = config.with_single_cert(vec![certificate.der().clone()], PrivatePkcs8KeyDer::from(key.serialize_der()).into()).unwrap();
        Server::start_tls(TlsAcceptor::from(Arc::new(config)), |_| Reply::json("{}")).await
    }
}

async fn get(server: &Server, json: Value) -> Result<Response> {
    Http::new(options(json)).send(Request::get(server.url("/")), &CancellationToken::new()).await
}

#[tokio::test]
async fn an_unknown_authority_needs_a_bundle_or_no_verification() {
    let authority = Authority::new();
    let server = authority.server(false).await;
    let bundle = authority.write("ca.pem", &authority.issuer.pem());
    let error = get(&server, json!({})).await.unwrap_err();
    assert_eq!(error.downcast_ref::<LlmError>().unwrap().kind, LlmErrorKind::Connection, "{error}");
    assert!(get(&server, json!({"verifySsl": true})).await.is_err());
    get(&server, json!({"verifySsl": false})).await.unwrap();
    get(&server, json!({"caBundlePath": bundle})).await.unwrap();
    get(&server, json!({"caBundlePath": [bundle]})).await.unwrap();
    let error = get(&server, json!({"caBundlePath": "/no/such.pem"})).await.unwrap_err();
    assert_eq!(error.to_string(), "Cannot read the CA bundle /no/such.pem");
}

#[tokio::test]
async fn a_client_certificate_with_a_plain_or_an_encrypted_key() {
    let authority = Authority::new();
    let server = authority.server(true).await;
    let bundle = authority.write("ca.pem", &authority.issuer.pem());
    let (certificate, key) = authority.signed("client");
    let cert = authority.write("client.pem", &certificate.pem());
    let plain = authority.write("client.key", &key.serialize_pem());
    let der = key.serialize_der();
    let info = pkcs8::PrivateKeyInfoRef::try_from(der.as_slice()).unwrap();
    let encrypted = info.encrypt("fake passphrase").unwrap().to_pem("ENCRYPTED PRIVATE KEY", pkcs8::der::pem::LineEnding::LF).unwrap();
    let encrypted = authority.write("encrypted.key", &encrypted);

    assert!(get(&server, json!({"caBundlePath": bundle})).await.is_err());
    get(&server, json!({"caBundlePath": bundle, "clientCertificate": {"cert": cert, "key": plain}})).await.unwrap();
    get(&server, json!({"caBundlePath": bundle, "clientCertificate": {"cert": cert, "key": encrypted, "passphrase": "fake passphrase"}})).await.unwrap();
    let wrong = json!({"caBundlePath": bundle, "clientCertificate": {"cert": cert, "key": encrypted, "passphrase": "wrong"}});
    assert!(get(&server, wrong).await.unwrap_err().to_string().starts_with("Cannot decrypt the client key"));
}
