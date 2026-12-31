// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Help for the tests of the databases: bytes from fixtures, certificates, and a MySQL server.

use crate::testing::fixture;
use base64::prelude::{BASE64_STANDARD, Engine as _};
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair};
use rustls::crypto::aws_lc_rs::sign::any_supported_type;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::sign::{CertifiedKey, SingleCertAndKey};
use rustls::version::{TLS12, TLS13};
use rustls::{RootCertStore, ServerConfig};
use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::time::{sleep, timeout};
use tokio_rustls::TlsAcceptor;

pub fn hex(text: &str) -> Vec<u8> {
    (0..text.len()).step_by(2).map(|place| u8::from_str_radix(&text[place..place + 2], 16).unwrap()).collect()
}

/// An authority that nobody else knows.
pub struct Authority {
    issuer: CertifiedIssuer<'static, KeyPair>,
}

/// A certificate and its key, both as PEM.
pub struct Identity {
    pub certificate: String,
    pub key: String,
}

impl Authority {
    pub fn new() -> Self {
        let mut params = CertificateParams::new([]).unwrap();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.distinguished_name.push(DnType::CommonName, "Knox Test Authority");
        Self { issuer: CertifiedIssuer::self_signed(params, KeyPair::generate().unwrap()).unwrap() }
    }

    pub fn pem(&self) -> String {
        self.issuer.pem()
    }

    pub fn key(&self) -> String {
        self.issuer.key().serialize_pem()
    }

    /// `names` stand in the list of names, `common_name` in the subject.
    pub fn issue(&self, names: &[&str], common_name: &str) -> Identity {
        let mut params = CertificateParams::new(names.iter().map(|name| name.to_string()).collect::<Vec<_>>()).unwrap();
        params.distinguished_name.push(DnType::CommonName, common_name);
        let key = KeyPair::generate().unwrap();
        Identity { certificate: params.signed_by(&key, &self.issuer).unwrap().pem(), key: key.serialize_pem() }
    }

    /// A server with `identity`. With `needs_client` it takes only clients with a certificate of this authority.
    pub fn acceptor(&self, identity: &Identity, needs_client: bool) -> TlsAcceptor {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let builder = ServerConfig::builder_with_provider(Arc::clone(&provider)).with_protocol_versions(&[&TLS13, &TLS12]).unwrap();
        let builder = if needs_client {
            let mut roots = RootCertStore::empty();
            roots.add(self.issuer.der().clone()).unwrap();
            builder.with_client_cert_verifier(rustls::server::WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider).build().unwrap())
        } else {
            builder.with_no_client_auth()
        };
        let chain = CertificateDer::pem_slice_iter(identity.certificate.as_bytes()).collect::<Result<_, _>>().unwrap();
        let key = PrivateKeyDer::from_pem_slice(identity.key.as_bytes()).unwrap();
        // The shorter way refuses certificates of version 1.
        let identity = CertifiedKey::new(chain, any_supported_type(&key).unwrap());
        let mut config = builder.with_cert_resolver(Arc::new(SingleCertAndKey::from(identity)));
        config.alpn_protocols = vec![b"postgresql".to_vec()];
        TlsAcceptor::from(Arc::new(config))
    }
}

pub fn pem(kind: &str, der: &[u8]) -> String {
    format!("-----BEGIN {kind}-----\n{}\n-----END {kind}-----\n", BASE64_STANDARD.encode(der))
}

/// A value of a certificate with its tag and its length.
fn der(tag: u8, body: &[u8]) -> Vec<u8> {
    let length = body.len() as u16;
    let [high, low] = length.to_be_bytes();
    let head: &[u8] = if length < 0x80 { &[tag, low] } else { &[tag, 0x82, high, low] };
    [head, body].concat()
}

/// The values one after the other, each with its tag.
fn values(mut rest: &[u8]) -> Vec<(u8, &[u8])> {
    let mut found = Vec::new();
    while let Some(value) = super::x509::next(&mut rest) {
        found.push((value.0, value.2));
    }
    found
}

/// `certificate` without its version and extensions, and signed again by the owner of `key`.
pub fn version_1(certificate: &str, key: &str) -> String {
    use rcgen::SigningKey;
    let key = KeyPair::from_pem(key).unwrap();
    let certificate = CertificateDer::from_pem_slice(certificate.as_bytes()).unwrap();
    let inside = |whole: &[u8]| values(whole).first().map(|value| super::x509::next(&mut &*value.1).unwrap().1.to_vec()).unwrap();
    let parts = inside(&certificate);
    let parts = values(&parts);
    let fields = inside(parts[0].1);
    let kept: Vec<u8> = values(&fields).into_iter().filter(|field| !matches!(field.0, 0xa0 | 0xa3)).flat_map(|field| field.1.to_vec()).collect();
    let signed = der(0x30, &kept);
    let signature = der(0x03, &[&[0], &key.sign(&signed).unwrap()[..]].concat());
    pem("CERTIFICATE", &der(0x30, &[&signed, parts[1].1, &signature].concat()))
}

/// A MySQL server that says again what a real one said (`databases.json`).
pub struct MySql {
    pub port: u16,
    /// What the client sent after the greeting: the number of the packet and its body.
    pub got: Arc<Mutex<Vec<(u8, Vec<u8>)>>>,
}

/// The answer to a packet of the client, with its number and body; `None` closes the connection.
pub type Answers = dyn Fn(u8, &[u8]) -> Option<Vec<u8>> + Send + Sync;

impl MySql {
    pub async fn start(greeting: Vec<u8>, tls: Option<TlsAcceptor>, answers: impl Fn(u8, &[u8]) -> Option<Vec<u8>> + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (port, got) = (listener.local_addr().unwrap().port(), Arc::<Mutex<Vec<_>>>::default());
        let seen = Arc::clone(&got);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                stream.write_all(&greeting).await.unwrap();
                match &tls {
                    // The end of a connection is an error of reading.
                    None => drop(Self::serve(stream, &seen, &answers).await),
                    Some(tls) => {
                        // The first 32 bytes ask for TLS.
                        if Self::packet(&mut stream).await.is_ok_and(|(_, body)| body.len() == 32)
                            && let Ok(stream) = tls.accept(stream).await
                        {
                            Self::serve(stream, &seen, &answers).await.ok();
                        }
                    }
                }
            }
        });
        Self { port, got }
    }

    pub async fn recorded(name: &str) -> Self {
        let recorded = fixture::<Value>("databases.json")["mysql"][name].clone();
        let bytes = |value: &Value| hex(value.as_str().unwrap());
        let greeting = bytes(&recorded["greeting"]);
        Self::start(greeting, None, move |number, body| match (number, body) {
            (0, [1]) => None,
            (0, [3, sql @ ..]) => Some(bytes(&recorded["answers"][std::str::from_utf8(sql).unwrap()])),
            _ => Some(bytes(&recorded["login"][0])),
        })
        .await
    }

    /// Waits until the client has said goodbye, and gives what it sent.
    pub async fn ended(&self) -> Vec<(u8, Vec<u8>)> {
        let is_over = || self.got.lock().unwrap().last().is_some_and(|last| last.1 == [1]);
        timeout(Duration::from_secs(5), async {
            while !is_over() {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the client says goodbye");
        self.got.lock().unwrap().clone()
    }

    async fn packet(stream: &mut (impl AsyncRead + Unpin)) -> std::io::Result<(u8, Vec<u8>)> {
        let header = stream.read_u32_le().await?;
        let mut body = vec![0; header as usize & 0xff_ffff];
        stream.read_exact(&mut body).await?;
        Ok(((header >> 24) as u8, body))
    }

    async fn serve(mut stream: impl AsyncRead + AsyncWrite + Unpin, got: &Mutex<Vec<(u8, Vec<u8>)>>, answers: &Answers) -> std::io::Result<()> {
        loop {
            let (number, body) = Self::packet(&mut stream).await?;
            got.lock().unwrap().push((number, body.clone()));
            let Some(answer) = answers(number, &body) else { return Ok(()) };
            stream.write_all(&answer).await?;
            stream.flush().await?;
        }
    }
}
