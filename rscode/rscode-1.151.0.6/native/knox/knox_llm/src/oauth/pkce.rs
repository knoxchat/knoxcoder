// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! PKCE with `S256` (RFC 7636) and the `state` against forged callbacks (`core/auth/knoxOAuth/pkce.ts`).

use super::LOG;
use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use knox_types::protocol::oauth::OAuthErrorKind;
use sha2::{Digest, Sha256};

/// Made for one sign-in. The verifier leaves this process only in the exchange, and must not be logged.
pub(super) struct Secrets {
    pub verifier: String,
    pub challenge: String,
    pub state: String,
}

impl Secrets {
    pub fn generate() -> Result<Self, OAuthErrorKind> {
        let verifier = random()?;
        Ok(Self { challenge: challenge(&verifier), verifier, state: random()? })
    }
}

/// 32 random bytes as 43 characters, the shortest verifier that is allowed.
fn random() -> Result<String, OAuthErrorKind> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|error| {
        LOG.error(format!("no random numbers from the system: {error}"));
        OAuthErrorKind::Exchange
    })?;
    Ok(BASE64_URL_SAFE_NO_PAD.encode(bytes))
}

fn challenge(verifier: &str) -> String {
    BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(verifier))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_example_of_rfc_7636() {
        assert_eq!(challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }

    #[test]
    fn generated_secrets() {
        let [a, b] = [Secrets::generate().unwrap(), Secrets::generate().unwrap()];
        assert!(re!(r"^[A-Za-z0-9\-._~]{43}$").is_match(&a.verifier));
        assert_eq!(a.challenge, challenge(&a.verifier));
        assert!(a.verifier != b.verifier && a.state != b.state && a.state != a.verifier);
    }
}
