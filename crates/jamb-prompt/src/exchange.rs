//! The protocol `sx-aes-1`, in which a program receives a password over the session bus. No other program can read it there.
//!
//! Both sides make a common key with the group 5 of RFC 3526, HKDF and SHA-256. AES in the CBC mode encrypts the password.

use std::fmt::{self, Debug, Formatter};

use aes::Aes128;
use aes::cipher::{BlockModeEncrypt, KeyIvInit, block_padding::Pkcs7};
use anyhow::{Context, Result, ensure};
use base64::prelude::{BASE64_STANDARD, Engine as _};
use crypto_bigint::modular::ConstMontyForm;
use crypto_bigint::{U1536, const_monty_params};
use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use sha2::Sha256;

const PROTOCOL: &str = "[sx-aes-1]";

/// The length of a number of the group, in bytes.
const LENGTH: usize = 192;

/// The length of the common key and of a block, in bytes.
const BLOCK: usize = 16;

const_monty_params!(
    Group,
    U1536,
    "ffffffffffffffffc90fdaa22168c234c4c6628b80dc1cd129024e088a67cc74\
     020bbea63b139b22514a08798e3404ddef9519b3cd3a431b302b0a6df25f1437\
     4fe1356d6d51c245e485b576625e7ec6f44c42e9a637ed6b0bff5cb6f406b7ed\
     ee386bfb5a899fa5ae9f24117c4b1fe649286651ece45b3dc2007cb8a163bf05\
     98da48361c55d39a69163fa8fd24cf5f83655d23dca3ad961c62f356208552bb\
     9ed529077096966d670c354e4abc9804f1746c08ca237327ffffffffffffffff",
    "The numbers below the prime of the group."
);

type Number = ConstMontyForm<Group, { U1536::LIMBS }>;

/// The zeros at the start of the common number. About one of 256 numbers has some, and both sides need the same key.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Zeros {
    /// The number always has the same length, as in oo7.
    Kept,
    /// GCR uses the number from `GnuTLS`, which drops them.
    Dropped,
}

/// The secret number of this side. A client makes the common key only once, so all its questions need the same number.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Key(String);

impl Debug for Key {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str("Key")
    }
}

impl Key {
    pub fn new() -> Result<Self> {
        let mut bytes = [0; LENGTH];
        getrandom::fill(&mut bytes).context("Could not make a key")?;
        Ok(Self(BASE64_STANDARD.encode(bytes)))
    }

    fn power(&self, base: &U1536) -> Result<[u8; LENGTH]> {
        let key = number(&BASE64_STANDARD.decode(&self.0)?).context("The key is too long")?;
        let mut bytes = [0; LENGTH];
        bytes.copy_from_slice(Number::new(base).pow(&key).retrieve().to_be_bytes().as_ref());
        Ok(bytes)
    }

    /// Returns the message with the public number, without a password.
    pub fn open(&self) -> Result<String> {
        let public = BASE64_STANDARD.encode(self.power(&U1536::from_u8(2))?);
        Ok(format!("{PROTOCOL}\npublic={public}\n"))
    }

    /// Returns the message with a password for the other side, which has sent `theirs`.
    pub fn seal(&self, theirs: &str, zeros: Zeros, password: &str) -> Result<String> {
        let mut start = [0; BLOCK];
        getrandom::fill(&mut start).context("Could not encrypt the password")?;
        self.seal_from(theirs, zeros, password, start)
    }

    fn seal_from(
        &self,
        theirs: &str,
        zeros: Zeros,
        password: &str,
        start: [u8; BLOCK],
    ) -> Result<String> {
        let common = self.common(theirs)?;
        let common = match zeros {
            Zeros::Kept => &common[..],
            Zeros::Dropped => without_zeros(&common),
        };
        let mut key = [0; BLOCK];
        let expanded = Hkdf::<Sha256>::new(None, common).expand(&[], &mut key);
        ensure!(expanded.is_ok(), "Could not make the common key");
        let cipher = cbc::Encryptor::<Aes128>::new(&key.into(), &start.into());
        let secret = cipher.encrypt_padded_vec::<Pkcs7>(password.as_bytes());
        let [secret, start] = [secret, start.to_vec()].map(|bytes| BASE64_STANDARD.encode(bytes));
        Ok(format!("{}secret={secret}\niv={start}\n", self.open()?))
    }

    fn common(&self, theirs: &str) -> Result<[u8; LENGTH]> {
        let public = field(theirs, "public").context("The other side has sent no public number")?;
        let public = number(&public).context("The public number is too long")?;
        // With these numbers, anyone knows the common key.
        let largest = Number::new(&U1536::ONE).neg().retrieve();
        ensure!(public > U1536::ONE && public < largest, "The public number is not safe");
        self.power(&public)
    }
}

/// Reads a number. The other side can add a zero before it.
fn number(bytes: &[u8]) -> Option<U1536> {
    let bytes = without_zeros(bytes);
    let mut whole = [0; LENGTH];
    whole.get_mut(LENGTH.checked_sub(bytes.len())?..)?.copy_from_slice(bytes);
    Some(U1536::from_be_slice(&whole))
}

fn without_zeros(bytes: &[u8]) -> &[u8] {
    let zeros = bytes.iter().take_while(|byte| **byte == 0).count();
    bytes.get(zeros..).unwrap_or_default()
}

fn field(message: &str, name: &str) -> Option<Vec<u8>> {
    let lines = message.trim_start().strip_prefix(PROTOCOL)?.lines();
    let mut fields = lines.filter_map(|line| line.split_once('='));
    let (_, value) = fields.find(|(key, _)| key.trim() == name)?;
    BASE64_STANDARD.decode(value.trim()).ok()
}

#[cfg(test)]
mod tests {
    use sha2::Digest;

    use super::*;

    // An independent calculation with Python and OpenSSL has these values.
    const OURS: &str = "qA++HvL5FHztohcWkrc3D+fwgEtPTwgBP9A9BGQ/HJaahmR5Ae8S3ErpepknW79zcsYgIlKpMpiJ4CTdn9gjCv4x\
        CF7KMJ5wSlbFAtAz0eM1y3ai8XIagG8LOLDFAVQKvsHyIz6GBRSncR+/efhsVdaRxRrn9lESURiwcK/+Koe+w7ee5eVjEiyx0E0hQE22+Uzq\
        KJ8PfFo02+PpAh9TUi8P92Zibvi0nXahJPfcFPS6cpMqwbvF0oJ4lR//Do6z";
    const THEIRS: &str = "rYuNa+RPQ8LIksdvBto4qKcS3fwfXwa5QdaEASIJeKnDunakLP7NuN0KB0p6VTgCx/VIsf4o61IHk1kEqxhXLePz\
        LaJpdbfA7WTc6AlOPM11ITgfG8BtV4QZvj/O+PFgMtTj6qYamL4PfJlbPs5+0OtL9K6INNuiJMa3pRk3LEMeK3iTcRopTEar7NTCD3sC4XEL\
        okUyW+aWKN7EYUNHJUSPtLI5bidSNxASgBKQCmpY04rz25hkgHrSWg8JuTQ6";

    fn key() -> Key {
        Key(BASE64_STANDARD.encode(Sha256::digest("ours").repeat(6)))
    }

    fn message(public: &str) -> String {
        format!("{PROTOCOL}\npublic={public}\n")
    }

    fn seal(theirs: &str, password: &str) -> Result<String> {
        seal_with(Zeros::Kept, theirs, password)
    }

    fn seal_with(zeros: Zeros, theirs: &str, password: &str) -> Result<String> {
        let start = std::array::from_fn(|index| u8::try_from(index).unwrap());
        key().seal_from(theirs, zeros, password, start)
    }

    fn secret(sealed: &str) -> String {
        BASE64_STANDARD.encode(field(sealed, "secret").unwrap())
    }

    #[test]
    fn a_password_is_encrypted_for_the_other_side() {
        let expected = |secret: &str| {
            format!("{}secret={secret}\niv=AAECAwQFBgcICQoLDA0ODw==\n", message(OURS))
        };
        let theirs = message(THEIRS);
        assert_eq!(key().open().unwrap(), message(OURS));
        assert_eq!(seal(&theirs, "correct horse").unwrap(), expected("oMezTyX+u4aYqDpPV1jB4A=="));
        assert_eq!(seal(&theirs, "").unwrap(), expected("8TT5NnednkMPxVB2m05v+Q=="));
    }

    #[test]
    fn each_message_starts_with_another_block() {
        let start =
            || field(&key().seal(&message(THEIRS), Zeros::Kept, "word").unwrap(), "iv").unwrap();
        assert_ne!(start(), start());
        assert_ne!(Key::new().unwrap(), Key::new().unwrap());
    }

    #[test]
    fn the_key_follows_the_zeros_of_the_other_side() {
        let theirs = message("A/wB");
        assert_eq!(key().common(&theirs).unwrap()[0], 0);
        let sealed = |zeros| secret(&seal_with(zeros, &theirs, "word").unwrap());
        assert_eq!(sealed(Zeros::Kept), "cPeJwxMasLr1t2r7FZ49yg==");
        assert_eq!(sealed(Zeros::Dropped), "B6/rqx3tR1yA3HKbOOlb+g==");
        // Other numbers have the same key for both.
        let theirs = message(THEIRS);
        let sealed = |zeros| secret(&seal_with(zeros, &theirs, "word").unwrap());
        assert_eq!(sealed(Zeros::Kept), sealed(Zeros::Dropped));
    }

    #[test]
    fn a_public_number_can_have_a_zero_before_it() {
        let mut longer = vec![0];
        longer.extend(BASE64_STANDARD.decode(THEIRS).unwrap());
        let longer = message(&BASE64_STANDARD.encode(longer));
        assert_eq!(seal(&longer, "word").unwrap(), seal(&message(THEIRS), "word").unwrap());
    }

    #[test]
    fn an_unsafe_number_is_refused() {
        let prime = Number::new(&U1536::ONE).neg().retrieve().to_be_bytes();
        for bytes in [&[][..], &[0], &[1], prime.as_ref(), &[0xff; LENGTH], &[1; LENGTH + 1]] {
            assert!(seal(&message(&BASE64_STANDARD.encode(bytes)), "word").is_err(), "{bytes:?}");
        }
        assert!(seal("", "word").is_err() && seal(PROTOCOL, "word").is_err());
    }

    #[test]
    fn a_key_is_not_in_a_report() {
        assert_eq!(format!("{:?}", key()), "Key");
    }
}
