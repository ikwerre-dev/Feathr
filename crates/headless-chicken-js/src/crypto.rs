//! What `crypto.subtle` needs, from the library that also does TLS.
//!
//! Keys cross as bytes: PKCS #8 for private keys, and for public ones the
//! uncompressed point (EC), 32 bytes (Ed25519, X25519) or PKCS #1 (RSA).

use aws_lc_rs::aead::{self, Aad, LessSafeKey, Nonce, UnboundKey};
use aws_lc_rs::cipher::{self, DecryptionContext, EncryptionContext, UnboundCipherKey};
use aws_lc_rs::encoding::{AsBigEndian, AsDer, Curve25519SeedBin, EcPrivateKeyBin, Pkcs8V1Der};
use aws_lc_rs::iv::FixedLength;
use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use aws_lc_rs::rsa::{self, KeySize, OaepPrivateDecryptingKey, OaepPublicEncryptingKey};
use aws_lc_rs::signature::{self as sig, Ed25519KeyPair, KeyPair};
use aws_lc_rs::{agreement, digest, hkdf, hmac, pbkdf2};

/// The most rounds of a key derivation, about a second of work.
const MAX_ROUNDS: u64 = 5_000_000;

/// The largest output of a key derivation and of the random generator.
const MAX_OUTPUT: usize = 64 * 1024;

type Bytes = Vec<u8>;

/// Runs one operation. `None` when the input is not valid for it.
pub(crate) fn run(op: &str, name: &str, args: &[Bytes], number: f64) -> Option<Vec<Bytes>> {
    let arg = |i: usize| args.get(i).map(Vec::as_slice);
    // Lengths and counts are never negative or huge; `as` clamps them.
    let count = number as usize;
    let one = |bytes: Bytes| Some(vec![bytes]);
    match op {
        "random" => {
            let mut out = vec![0; count.min(MAX_OUTPUT)];
            SystemRandom::new().fill(&mut out).ok()?;
            one(out)
        }
        "digest" => {
            let algorithm = match name {
                "SHA-1" => &digest::SHA1_FOR_LEGACY_USE_ONLY,
                "SHA-256" => &digest::SHA256,
                "SHA-384" => &digest::SHA384,
                "SHA-512" => &digest::SHA512,
                _ => return None,
            };
            one(digest::digest(algorithm, arg(0)?).as_ref().to_vec())
        }
        "hmac" => {
            let algorithm = match name {
                "SHA-1" => hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY,
                "SHA-256" => hmac::HMAC_SHA256,
                "SHA-384" => hmac::HMAC_SHA384,
                "SHA-512" => hmac::HMAC_SHA512,
                _ => return None,
            };
            let key = hmac::Key::new(algorithm, arg(0)?);
            one(hmac::sign(&key, arg(1)?).as_ref().to_vec())
        }
        "encrypt" | "decrypt" => {
            aes(op == "encrypt", name, arg(0)?, arg(1)?, arg(2)?, arg(3)?).and_then(one)
        }
        "pbkdf2" => {
            let algorithm = match name {
                "SHA-1" => pbkdf2::PBKDF2_HMAC_SHA1,
                "SHA-256" => pbkdf2::PBKDF2_HMAC_SHA256,
                "SHA-384" => pbkdf2::PBKDF2_HMAC_SHA384,
                "SHA-512" => pbkdf2::PBKDF2_HMAC_SHA512,
                _ => return None,
            };
            let rounds = u32::try_from(count)
                .ok()
                .and_then(std::num::NonZeroU32::new)?;
            let mut out = vec![0; length(arg(2)?)?];
            let blocks = out.len().div_ceil(20) as u64;
            if u64::from(rounds.get()) * blocks > MAX_ROUNDS {
                return None;
            }
            pbkdf2::derive(algorithm, rounds, arg(1)?, arg(0)?, &mut out);
            one(out)
        }
        "hkdf" => {
            let algorithm = match name {
                "SHA-1" => hkdf::HKDF_SHA1_FOR_LEGACY_USE_ONLY,
                "SHA-256" => hkdf::HKDF_SHA256,
                "SHA-384" => hkdf::HKDF_SHA384,
                "SHA-512" => hkdf::HKDF_SHA512,
                _ => return None,
            };
            let mut out = vec![0; count.min(MAX_OUTPUT)];
            let key = hkdf::Salt::new(algorithm, arg(1)?).extract(arg(0)?);
            let info = [arg(2)?];
            key.expand(&info, Length(out.len()))
                .ok()?
                .fill(&mut out)
                .ok()?;
            one(out)
        }
        "generate" => generate(name, count),
        "public" => one(public(name, arg(0)?)?),
        "secret" => one(secret(name, arg(0)?)?),
        "import" => one(import(name, arg(0)?, arg(1)?)?),
        "agree" => one(agree(name, arg(0)?, arg(1)?)?),
        "sign" => one(sign(name, arg(0)?, arg(1)?)?),
        "verify" => {
            let ok = verify(name, arg(0)?, arg(1)?, arg(2)?)?;
            one(vec![u8::from(ok)])
        }
        "seal" | "unseal" => one(oaep(op == "seal", name, arg(0)?, arg(1)?, arg(2)?)?),
        _ => None,
    }
}

/// A length given as four bytes, most significant first.
fn length(bytes: &[u8]) -> Option<usize> {
    let length = u32::from_be_bytes(bytes.try_into().ok()?) as usize;
    (length <= MAX_OUTPUT).then_some(length)
}

struct Length(usize);

impl hkdf::KeyType for Length {
    fn len(&self) -> usize {
        self.0
    }
}

fn aes(encrypt: bool, name: &str, key: &[u8], iv: &[u8], data: &[u8], aad: &[u8]) -> Option<Bytes> {
    let mut data = data.to_vec();
    if name == "AES-GCM" {
        let algorithm = match key.len() {
            16 => &aead::AES_128_GCM,
            24 => &aead::AES_192_GCM,
            32 => &aead::AES_256_GCM,
            _ => return None,
        };
        let key = LessSafeKey::new(UnboundKey::new(algorithm, key).ok()?);
        let nonce = Nonce::try_assume_unique_for_key(iv).ok()?;
        if encrypt {
            key.seal_in_place_append_tag(nonce, Aad::from(aad), &mut data)
                .ok()?;
        } else {
            let plain = key.open_in_place(nonce, Aad::from(aad), &mut data).ok()?;
            let len = plain.len();
            data.truncate(len);
        }
        return Some(data);
    }
    let algorithm = match key.len() {
        16 => &cipher::AES_128,
        24 => &cipher::AES_192,
        32 => &cipher::AES_256,
        _ => return None,
    };
    let key = UnboundCipherKey::new(algorithm, key).ok()?;
    let iv = FixedLength::<16>::from(<[u8; 16]>::try_from(iv).ok()?);
    match (name, encrypt) {
        // The same both ways.
        ("AES-CTR", _) => {
            let key = cipher::EncryptingKey::ctr(key).ok()?;
            key.less_safe_encrypt(&mut data, EncryptionContext::Iv128(iv))
                .ok()?;
        }
        ("AES-CBC", true) => {
            let key = cipher::PaddedBlockEncryptingKey::cbc_pkcs7(key).ok()?;
            key.less_safe_encrypt(&mut data, EncryptionContext::Iv128(iv))
                .ok()?;
        }
        ("AES-CBC", false) => {
            let key = cipher::PaddedBlockDecryptingKey::cbc_pkcs7(key).ok()?;
            let plain = key.decrypt(&mut data, DecryptionContext::Iv128(iv)).ok()?;
            let len = plain.len();
            data.truncate(len);
        }
        _ => return None,
    }
    Some(data)
}

/// The signing algorithm of `curve/hash`.
fn ecdsa(name: &str) -> Option<&'static sig::EcdsaSigningAlgorithm> {
    Some(match name {
        "P-256/SHA-256" | "P-256" => &sig::ECDSA_P256_SHA256_FIXED_SIGNING,
        "P-384/SHA-384" | "P-384" => &sig::ECDSA_P384_SHA384_FIXED_SIGNING,
        "P-521/SHA-256" => &sig::ECDSA_P521_SHA256_FIXED_SIGNING,
        "P-521/SHA-384" => &sig::ECDSA_P521_SHA384_FIXED_SIGNING,
        "P-521/SHA-512" | "P-521" => &sig::ECDSA_P521_SHA512_FIXED_SIGNING,
        _ => return None,
    })
}

fn curve(name: &str) -> Option<&'static agreement::Algorithm> {
    Some(match name {
        "P-256" => &agreement::ECDH_P256,
        "P-384" => &agreement::ECDH_P384,
        "P-521" => &agreement::ECDH_P521,
        "X25519" => &agreement::X25519,
        _ => return None,
    })
}

fn generate(name: &str, bits: usize) -> Option<Vec<Bytes>> {
    let key = match name {
        "Ed25519" => Ed25519KeyPair::generate()
            .ok()?
            .to_pkcs8v1()
            .ok()?
            .as_ref()
            .to_vec(),
        "X25519" => {
            let mut seed = vec![0; 32];
            SystemRandom::new().fill(&mut seed).ok()?;
            x25519_pkcs8(&seed)
        }
        "RSA" => {
            let size = match bits {
                2048 => KeySize::Rsa2048,
                3072 => KeySize::Rsa3072,
                4096 => KeySize::Rsa4096,
                _ => return None,
            };
            let key = rsa::KeyPair::generate(size).ok()?;
            AsDer::<Pkcs8V1Der<'_>>::as_der(&key)
                .ok()?
                .as_ref()
                .to_vec()
        }
        _ => sig::EcdsaKeyPair::generate(ecdsa(name)?)
            .ok()?
            .to_pkcs8v1()
            .ok()?
            .as_ref()
            .to_vec(),
    };
    Some(vec![public(name, &key)?, key])
}

const X25519_PREFIX: [u8; 16] = [
    0x30, 0x2e, 2, 1, 0, 0x30, 5, 6, 3, 0x2b, 0x65, 0x6e, 4, 0x22, 4, 0x20,
];

fn x25519_pkcs8(seed: &[u8]) -> Bytes {
    [&X25519_PREFIX, seed].concat()
}

fn x25519(pkcs8: &[u8]) -> Option<agreement::PrivateKey> {
    let seed = pkcs8.strip_prefix(&X25519_PREFIX)?.get(..32)?;
    agreement::PrivateKey::from_private_key(&agreement::X25519, seed).ok()
}

/// The public half of a private key.
fn public(name: &str, key: &[u8]) -> Option<Bytes> {
    Some(match name {
        "Ed25519" => {
            let pair = Ed25519KeyPair::from_pkcs8_maybe_unchecked(key).ok()?;
            pair.public_key().as_ref().to_vec()
        }
        "X25519" => x25519(key)?.compute_public_key().ok()?.as_ref().to_vec(),
        "RSA" => {
            let pair = rsa::KeyPair::from_pkcs8(key).ok()?;
            pair.public_key().as_ref().to_vec()
        }
        _ => {
            let pair = sig::EcdsaKeyPair::from_pkcs8(ecdsa(name)?, key).ok()?;
            pair.public_key().as_ref().to_vec()
        }
    })
}

/// The number that is the private key of a curve.
fn secret(name: &str, key: &[u8]) -> Option<Bytes> {
    Some(match name {
        "Ed25519" => {
            let pair = Ed25519KeyPair::from_pkcs8_maybe_unchecked(key).ok()?;
            let seed = pair.seed().ok()?;
            AsBigEndian::<Curve25519SeedBin<'_>>::as_be_bytes(&seed)
                .ok()?
                .as_ref()
                .to_vec()
        }
        "X25519" => key.strip_prefix(&X25519_PREFIX)?.to_vec(),
        _ => {
            let pair = sig::EcdsaKeyPair::from_pkcs8(ecdsa(name)?, key).ok()?;
            let key = pair.private_key();
            AsBigEndian::<EcPrivateKeyBin<'_>>::as_be_bytes(&key)
                .ok()?
                .as_ref()
                .to_vec()
        }
    })
}

/// PKCS #8 from the numbers of a curve's key.
fn import(name: &str, secret: &[u8], public: &[u8]) -> Option<Bytes> {
    Some(match name {
        "Ed25519" => {
            let pair = Ed25519KeyPair::from_seed_and_public_key(secret, public).ok()?;
            pair.to_pkcs8v1().ok()?.as_ref().to_vec()
        }
        "X25519" => {
            let key = x25519_pkcs8(secret);
            x25519(&key)?;
            key
        }
        _ => {
            let algorithm = ecdsa(name)?;
            let pair =
                sig::EcdsaKeyPair::from_private_key_and_public_key(algorithm, secret, public);
            pair.ok()?.to_pkcs8v1().ok()?.as_ref().to_vec()
        }
    })
}

fn agree(name: &str, key: &[u8], peer: &[u8]) -> Option<Bytes> {
    let algorithm = curve(name)?;
    let key = if name == "X25519" {
        x25519(key)?
    } else {
        let number = secret(name, key)?;
        agreement::PrivateKey::from_private_key(algorithm, &number).ok()?
    };
    let peer = agreement::UnparsedPublicKey::new(algorithm, peer);
    agreement::agree(&key, peer, (), |shared| Ok(shared.to_vec())).ok()
}

fn sign(name: &str, key: &[u8], data: &[u8]) -> Option<Bytes> {
    let random = SystemRandom::new();
    if name == "Ed25519" {
        let pair = Ed25519KeyPair::from_pkcs8_maybe_unchecked(key).ok()?;
        return Some(pair.sign(data).as_ref().to_vec());
    }
    if let Some(algorithm) = ecdsa(name) {
        let pair = sig::EcdsaKeyPair::from_pkcs8(algorithm, key).ok()?;
        return Some(pair.sign(&random, data).ok()?.as_ref().to_vec());
    }
    let encoding: &'static dyn sig::RsaEncoding = match name {
        "RSASSA-PKCS1-v1_5/SHA-256" => &sig::RSA_PKCS1_SHA256,
        "RSASSA-PKCS1-v1_5/SHA-384" => &sig::RSA_PKCS1_SHA384,
        "RSASSA-PKCS1-v1_5/SHA-512" => &sig::RSA_PKCS1_SHA512,
        "RSA-PSS/SHA-256" => &sig::RSA_PSS_SHA256,
        "RSA-PSS/SHA-384" => &sig::RSA_PSS_SHA384,
        "RSA-PSS/SHA-512" => &sig::RSA_PSS_SHA512,
        _ => return None,
    };
    let pair = rsa::KeyPair::from_pkcs8(key).ok()?;
    let mut out = vec![0; pair.public_modulus_len()];
    pair.sign(encoding, &random, data, &mut out).ok()?;
    Some(out)
}

fn verify(name: &str, key: &[u8], data: &[u8], signature: &[u8]) -> Option<bool> {
    let algorithm: &'static dyn sig::VerificationAlgorithm = match name {
        "Ed25519" => &sig::ED25519,
        "P-256/SHA-256" => &sig::ECDSA_P256_SHA256_FIXED,
        "P-384/SHA-384" => &sig::ECDSA_P384_SHA384_FIXED,
        "P-521/SHA-256" => &sig::ECDSA_P521_SHA256_FIXED,
        "P-521/SHA-384" => &sig::ECDSA_P521_SHA384_FIXED,
        "P-521/SHA-512" => &sig::ECDSA_P521_SHA512_FIXED,
        "RSASSA-PKCS1-v1_5/SHA-1" => &sig::RSA_PKCS1_2048_8192_SHA1_FOR_LEGACY_USE_ONLY,
        "RSASSA-PKCS1-v1_5/SHA-256" => &sig::RSA_PKCS1_2048_8192_SHA256,
        "RSASSA-PKCS1-v1_5/SHA-384" => &sig::RSA_PKCS1_2048_8192_SHA384,
        "RSASSA-PKCS1-v1_5/SHA-512" => &sig::RSA_PKCS1_2048_8192_SHA512,
        "RSA-PSS/SHA-256" => &sig::RSA_PSS_2048_8192_SHA256,
        "RSA-PSS/SHA-384" => &sig::RSA_PSS_2048_8192_SHA384,
        "RSA-PSS/SHA-512" => &sig::RSA_PSS_2048_8192_SHA512,
        _ => return None,
    };
    let key = sig::UnparsedPublicKey::new(algorithm, key);
    Some(key.verify(data, signature).is_ok())
}

/// RSA-OAEP. The public key comes as a `SubjectPublicKeyInfo`.
fn oaep(encrypt: bool, hash: &str, key: &[u8], data: &[u8], label: &[u8]) -> Option<Bytes> {
    let algorithm = match hash {
        "SHA-1" => &rsa::OAEP_SHA1_MGF1SHA1,
        "SHA-256" => &rsa::OAEP_SHA256_MGF1SHA256,
        "SHA-384" => &rsa::OAEP_SHA384_MGF1SHA384,
        "SHA-512" => &rsa::OAEP_SHA512_MGF1SHA512,
        _ => return None,
    };
    let label = (!label.is_empty()).then_some(label);
    if encrypt {
        let key = rsa::PublicEncryptingKey::from_der(key).ok()?;
        let key = OaepPublicEncryptingKey::new(key).ok()?;
        let mut out = vec![0; key.ciphertext_size()];
        let sealed = key.encrypt(algorithm, data, &mut out, label).ok()?;
        return Some(sealed.to_vec());
    }
    let key = rsa::PrivateDecryptingKey::from_pkcs8(key).ok()?;
    let key = OaepPrivateDecryptingKey::new(key).ok()?;
    let mut out = vec![0; key.min_output_size()];
    let plain = key.decrypt(algorithm, data, &mut out, label).ok()?;
    Some(plain.to_vec())
}
