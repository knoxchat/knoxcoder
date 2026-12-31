// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The login with a Windows domain (NTLM version 2), as far as SQL Server needs it: no signed or sealed messages follow.

use super::{Bytes, to_utf16};
use anyhow::{Context as _, Result, ensure};
use hmac::{Hmac, KeyInit, Mac};
use md4::{Digest, Md4};
use md5::Md5;

const SIGNATURE: &[u8] = b"NTLMSSP\0";
/// Unicode, OEM, the target's name, NTLM, a domain in this message, always sign, extended security, version, 128 and 56 bits.
const REQUEST_FLAGS: u32 = 0xa208_9207;
/// Unicode, NTLM, always sign and extended security.
const ANSWER_FLAGS: u32 = 0x0008_8201;
/// From 1601, where the time of Windows begins, to 1970.
const WINDOWS_EPOCH_MS: u64 = 11_644_473_600_000;

pub(super) struct Account<'a> {
    pub domain: &'a str,
    pub user: &'a str,
    pub password: &'a str,
}

/// The time of Windows, in tenths of a microsecond, for one in milliseconds since 1970.
pub(super) fn windows_time(now: u64) -> u64 {
    (now + WINDOWS_EPOCH_MS) * 10_000
}

/// The first message of the client. A domain is ASCII there; a name with other letters follows in the second one.
pub(super) fn request(domain: &str) -> Vec<u8> {
    const HEADER: u32 = 40;
    let domain = if domain.is_ascii() { domain.as_bytes() } else { &[] };
    let length = (domain.len() as u16).to_le_bytes();
    [
        SIGNATURE,
        &1_u32.to_le_bytes(),
        &REQUEST_FLAGS.to_le_bytes(),
        &length,
        &length,
        &HEADER.to_le_bytes(),
        &[0; 4],
        &HEADER.to_le_bytes(),
        // Windows 5.0.2195, and revision 15 of the protocol.
        &[5, 0, 0x93, 0x08, 0, 0, 0, 15],
        domain,
    ]
    .concat()
}

/// What the server answers to [`request`]: a number to sign, and what it says of itself.
fn challenge(message: &[u8]) -> Result<([u8; 8], &[u8])> {
    let mut rest = Bytes(message);
    ensure!(rest.take(SIGNATURE.len())? == SIGNATURE && rest.number(4)? == 2, "The answer of the server to the login is damaged");
    rest.take(12)?;
    let nonce = rest.take(8)?.try_into()?;
    rest.take(8)?;
    let length = rest.number(2)?;
    rest.take(2)?;
    let start = rest.number(4)?;
    let target = message.get(start..).and_then(|rest| rest.get(..length)).context("The answer of the server is cut off")?;
    Ok((nonce, target))
}

fn hmac_md5(key: &[u8], parts: &[&[u8]]) -> Vec<u8> {
    // HMAC takes a key of any length, so this cannot fail.
    let Ok(mut mac) = Hmac::<Md5>::new_from_slice(key) else { return Vec::new() };
    for part in parts {
        mac.update(part);
    }
    mac.finalize().into_bytes().to_vec()
}

impl Account<'_> {
    /// The second message of the client. `nonce` is random, `time` comes from [`windows_time`].
    pub fn answer(&self, message: &[u8], nonce: [u8; 8], time: u64) -> Result<Vec<u8>> {
        const HEADER: usize = 64;
        let (challenge, target) = challenge(message)?;
        let key = hmac_md5(&Md4::digest(to_utf16(self.password)), &[&to_utf16(&(self.user.to_uppercase() + self.domain))]);
        let facts = [&[1, 1, 0, 0, 0, 0, 0, 0][..], &time.to_le_bytes(), &nonce, &[0; 4], target, &[0; 4]].concat();
        let lan_manager = [hmac_md5(&key, &[&challenge, &nonce]), nonce.to_vec()].concat();
        let windows = [hmac_md5(&key, &[&challenge, &facts]), facts].concat();
        let (domain, user) = (to_utf16(self.domain), to_utf16(self.user));

        let mut packet = [SIGNATURE, &3_u32.to_le_bytes()].concat();
        let mut field = |start: usize, part: &[u8]| -> Result<()> {
            let length = u16::try_from(part.len()).context("The login is too long")?.to_le_bytes();
            packet.extend([&length[..], &length, &u32::try_from(start)?.to_le_bytes()].concat());
            Ok(())
        };
        let names = HEADER + domain.len() + user.len();
        field(names, &lan_manager)?;
        field(names + lan_manager.len(), &windows)?;
        field(HEADER, &domain)?;
        field(HEADER + domain.len(), &user)?;
        // The name of this computer, and a key for messages that do not follow.
        field(HEADER, &[])?;
        field(HEADER, &[])?;
        packet.extend(ANSWER_FLAGS.to_le_bytes());
        packet.extend([&domain[..], &user, &lan_manager, &windows].concat());
        Ok(packet)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::databases::testing::hex;
    use crate::testing::fixture;
    use serde_json::Value;

    /// The messages of the example in the specification (MS-NLMP 4.2.4.3).
    fn example(name: &str) -> Vec<u8> {
        hex(fixture::<Value>("databases.json")["ntlm"][name].as_str().unwrap())
    }

    /// The part of a message that one of its fields describes.
    fn field(message: &[u8], place: usize) -> &[u8] {
        let number = |place: usize, bytes| Bytes(&message[place..]).number(bytes).unwrap();
        &message[number(place + 4, 4)..][..number(place, 2)]
    }

    #[test]
    fn answers_as_in_the_specification() {
        let (challenge, expected) = (example("challenge"), example("answer"));
        let account = Account { domain: "Domain", user: "User", password: "Password" };
        let answer = account.answer(&challenge, [0xaa; 8], 0).unwrap();
        // The proofs of the older and the newer version, the domain and the user.
        for place in [12, 20, 28, 36] {
            assert_eq!(field(&answer, place), field(&expected, place), "{place}");
        }
        assert_eq!(answer[..12], expected[..12]);
        assert_eq!(answer.len(), 64 + 12 + 8 + 24 + 84);
        for name in ["Domain", "Dömäne"] {
            let request = request(name);
            assert_eq!((&request[..12], field(&request, 16)), (&b"NTLMSSP\0\x01\0\0\0"[..], if name.is_ascii() { name.as_bytes() } else { &[] }));
        }
        // 2026-01-02T03:04:05Z
        assert_eq!(windows_time(1_767_323_045_000), 134_117_966_450_000_000);
    }

    #[test]
    fn a_damaged_challenge_is_an_error() {
        let challenge = example("challenge");
        let account = Account { domain: "D", user: "u", password: "SECRET" };
        for end in 0..challenge.len() {
            let error = format!("{:?}", account.answer(&challenge[..end], [1; 8], 1).unwrap_err());
            assert!(!error.contains("SECRET"));
        }
        for place in 0..challenge.len() {
            let mut damaged = challenge.clone();
            damaged[place] = 0xff;
            // An error or not, but no panic.
            account.answer(&damaged, [1; 8], 1).ok();
        }
    }
}
