//! Signed notes, checkpoints and witness cosignatures in the C2SP text formats
//! (c2sp.org/signed-note, c2sp.org/tlog-checkpoint, c2sp.org/tlog-cosignature).
//!
//! A checkpoint is three lines: the log's origin (a unique name), the tree size in decimal,
//! and the root hash in standard base64, then optional extension lines. It is published as a
//! signed note: the text, a blank line, and one line per signature,
//! `— <key name> <base64(key id || signature)>`. The key id is the first four bytes of
//! `SHA-256(key name || "\n" || signature type || public key)`. Ed25519 is type 0x01.
//!
//! A witness cosignature (type 0x04, `cosignature/v1`) signs
//! `"cosignature/v1\ntime <seconds>\n" || checkpoint text` with Ed25519; the line carries the
//! eight-byte big-endian time before the signature. Verifiers ignore signatures from keys they
//! do not know, so a note can carry more signatures than any one verifier checks: Alephgrid
//! adds ML-DSA-65 and SLH-DSA lines to sealed checkpoints (key ids over type 0xff and the
//! algorithm's name, see [`pq_key_id`]).

use anyhow::{anyhow, bail, Context, Result};
use base64::Engine;
use ed25519_dalek::{Signer, SigningKey, Verifier as _, VerifyingKey};
use sha2::{Digest, Sha256};

use crate::merkle::Hash;

/// Ed25519 note signatures.
pub const TYPE_ED25519: u8 = 0x01;
/// Ed25519 witness cosignatures (`cosignature/v1`).
pub const TYPE_COSIGNATURE: u8 = 0x04;
/// Signature types named by a string after the type byte (Alephgrid's post-quantum lines).
pub const TYPE_NAMED: u8 = 0xff;

const DASH: &str = "\u{2014} ";

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

/// The key id of a note key: the first four bytes of `SHA-256(name || "\n" || type || public)`.
pub fn key_id(name: &str, sig_type: u8, public: &[u8]) -> [u8; 4] {
    let mut h = Sha256::new();
    h.update(name.as_bytes());
    h.update(b"\n");
    h.update([sig_type]);
    h.update(public);
    let d = h.finalize();
    [d[0], d[1], d[2], d[3]]
}

/// The key id of a post-quantum note key: type 0xff followed by the algorithm's name
/// (`ml-dsa-65`, `slh-dsa-sha2-128s`) and the public key.
pub fn pq_key_id(name: &str, alg: &str, public: &[u8]) -> [u8; 4] {
    let mut p = alg.as_bytes().to_vec();
    p.push(0);
    p.extend_from_slice(public);
    key_id(name, TYPE_NAMED, &p)
}

/// Whether `name` can name a note key: not empty, no spaces, no `+`.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && !name.chars().any(|c| c.is_whitespace() || c == '+' || c.is_control())
}

/// A checkpoint (c2sp.org/tlog-checkpoint).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkpoint {
    pub origin: String,
    pub size: u64,
    pub root: Hash,
    /// Extension lines, without their newlines.
    pub extensions: Vec<String>,
}

impl Checkpoint {
    /// The note text: every line ends with a newline.
    pub fn body(&self) -> String {
        let mut s = format!("{}\n{}\n{}\n", self.origin, self.size, b64().encode(self.root));
        for e in &self.extensions {
            s.push_str(e);
            s.push('\n');
        }
        s
    }

    /// Parse the note text of a checkpoint.
    pub fn parse(text: &str) -> Result<Checkpoint> {
        let body = text.strip_suffix('\n').ok_or_else(|| anyhow!("a checkpoint ends with a newline"))?;
        let mut lines = body.split('\n');
        let origin = lines.next().filter(|o| !o.is_empty()).ok_or_else(|| anyhow!("a checkpoint starts with its origin"))?.to_string();
        let size_line = lines.next().ok_or_else(|| anyhow!("a checkpoint's second line is its size"))?;
        if size_line.is_empty() || !size_line.bytes().all(|b| b.is_ascii_digit()) || (size_line.len() > 1 && size_line.starts_with('0')) {
            bail!("a checkpoint's size is a decimal number: {size_line:?}");
        }
        let size = size_line.parse().context("the checkpoint's size")?;
        let root_line = lines.next().ok_or_else(|| anyhow!("a checkpoint's third line is its root hash"))?;
        let root: Hash = b64().decode(root_line).ok().and_then(|v| v.try_into().ok()).ok_or_else(|| anyhow!("a checkpoint's root is 32 bytes in base64"))?;
        let extensions: Vec<String> = lines.map(str::to_string).collect();
        if extensions.iter().any(|e| e.is_empty()) {
            bail!("a checkpoint has no empty lines");
        }
        Ok(Checkpoint { origin, size, root, extensions })
    }
}

/// One signature line of a note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    pub name: String,
    pub key_id: [u8; 4],
    /// What follows the key id: the signature (and, for a cosignature, the time first).
    pub data: Vec<u8>,
}

impl Signature {
    /// The line, with its newline.
    pub fn line(&self) -> String {
        let mut raw = self.key_id.to_vec();
        raw.extend_from_slice(&self.data);
        format!("{DASH}{} {}\n", self.name, b64().encode(raw))
    }

    pub fn parse(line: &str) -> Result<Signature> {
        let rest = line.strip_prefix(DASH).ok_or_else(|| anyhow!("a signature line starts with an em dash and a space"))?;
        let (name, sig) = rest.split_once(' ').ok_or_else(|| anyhow!("a signature line holds a key name and a signature"))?;
        if !valid_name(name) {
            bail!("invalid key name {name:?}");
        }
        let raw = b64().decode(sig.trim_end()).map_err(|_| anyhow!("the signature of {name} is not base64"))?;
        if raw.len() < 5 {
            bail!("the signature of {name} is too short");
        }
        Ok(Signature { name: name.to_string(), key_id: [raw[0], raw[1], raw[2], raw[3]], data: raw[4..].to_vec() })
    }
}

/// A note split into its text (with the final newline) and its signatures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub text: String,
    pub signatures: Vec<Signature>,
}

impl Note {
    pub fn parse(note: &str) -> Result<Note> {
        if note.len() > 1 << 20 {
            bail!("the note is too long");
        }
        let at = note.rfind("\n\n").ok_or_else(|| anyhow!("a signed note has a blank line before its signatures"))?;
        let text = &note[..at + 1];
        if text.chars().any(|c| c.is_control() && c != '\n') {
            bail!("a note has no control characters");
        }
        let signatures = note[at + 2..].split_inclusive('\n').map(|l| {
            if !l.ends_with('\n') {
                bail!("every signature line ends with a newline");
            }
            Signature::parse(&l[..l.len() - 1])
        });
        let signatures = signatures.collect::<Result<Vec<_>>>()?;
        if signatures.is_empty() {
            bail!("the note carries no signature");
        }
        Ok(Note { text: text.to_string(), signatures })
    }

    /// The note as text: its text, a blank line and its signature lines.
    pub fn render(&self) -> String {
        let mut s = self.text.clone();
        s.push('\n');
        for sig in &self.signatures {
            s.push_str(&sig.line());
        }
        s
    }
}

/// An Ed25519 note key that signs (a log key or a witness key).
pub struct NoteSigner {
    pub name: String,
    key: SigningKey,
}

impl NoteSigner {
    pub fn new(name: &str, seed: &[u8; 32]) -> Result<NoteSigner> {
        if !valid_name(name) {
            bail!("invalid key name {name:?}: no spaces, no +");
        }
        Ok(NoteSigner { name: name.to_string(), key: SigningKey::from_bytes(seed) })
    }

    pub fn public(&self) -> [u8; 32] {
        self.key.verifying_key().to_bytes()
    }

    /// The verifier key text for a note signer: `name+keyid+base64(0x01 || public)`.
    pub fn verifier_key(&self) -> String {
        let mut p = vec![TYPE_ED25519];
        p.extend_from_slice(&self.public());
        format!("{}+{}+{}", self.name, crate::hex(&key_id(&self.name, TYPE_ED25519, &self.public())), b64().encode(p))
    }

    /// The verifier key text for this key as a witness: type 0x04.
    pub fn witness_key(&self) -> String {
        let mut p = vec![TYPE_COSIGNATURE];
        p.extend_from_slice(&self.public());
        format!("{}+{}+{}", self.name, crate::hex(&key_id(&self.name, TYPE_COSIGNATURE, &self.public())), b64().encode(p))
    }

    /// The Ed25519 signature line over `text`.
    pub fn sign(&self, text: &str) -> Signature {
        let sig = self.key.sign(text.as_bytes());
        Signature { name: self.name.clone(), key_id: key_id(&self.name, TYPE_ED25519, &self.public()), data: sig.to_bytes().to_vec() }
    }

    /// A `cosignature/v1` line over checkpoint text `text`, at `time` (seconds).
    pub fn cosign(&self, text: &str, time: u64) -> Signature {
        let sig = self.key.sign(cosigned_message(text, time).as_bytes());
        let mut data = time.to_be_bytes().to_vec();
        data.extend_from_slice(&sig.to_bytes());
        Signature { name: self.name.clone(), key_id: key_id(&self.name, TYPE_COSIGNATURE, &self.public()), data }
    }
}

/// What a `cosignature/v1` signs.
pub fn cosigned_message(text: &str, time: u64) -> String {
    format!("cosignature/v1\ntime {time}\n{text}")
}

/// A note key that verifies, from its verifier key text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteVerifier {
    pub name: String,
    pub key_id: [u8; 4],
    pub sig_type: u8,
    pub public: [u8; 32],
}

impl NoteVerifier {
    /// Parse `name+keyid+base64(type || key)` (type 0x01 for a log, 0x04 for a witness).
    pub fn parse(vkey: &str) -> Result<NoteVerifier> {
        let vkey = vkey.trim();
        let mut parts = vkey.splitn(3, '+');
        let (Some(name), Some(id), Some(key)) = (parts.next(), parts.next(), parts.next()) else { bail!("a verifier key is name+keyid+key: {vkey:?}") };
        if !valid_name(name) {
            bail!("invalid key name {name:?}");
        }
        let id: [u8; 4] = crate::unhex(id).and_then(|v| v.try_into().ok()).ok_or_else(|| anyhow!("a verifier key's id is 8 hex digits"))?;
        let raw = b64().decode(key).map_err(|_| anyhow!("a verifier key's key is base64"))?;
        if raw.len() != 33 || !matches!(raw[0], TYPE_ED25519 | TYPE_COSIGNATURE) {
            bail!("only Ed25519 note keys (types 0x01 and 0x04) are supported");
        }
        let public: [u8; 32] = raw[1..].try_into().expect("32 bytes");
        if key_id(name, raw[0], &public) != id {
            bail!("the verifier key's id does not match its key");
        }
        VerifyingKey::from_bytes(&public).map_err(|_| anyhow!("not an Ed25519 public key"))?;
        Ok(NoteVerifier { name: name.to_string(), key_id: id, sig_type: raw[0], public })
    }

    pub fn encode(&self) -> String {
        let mut p = vec![self.sig_type];
        p.extend_from_slice(&self.public);
        format!("{}+{}+{}", self.name, crate::hex(&self.key_id), b64().encode(p))
    }

    fn key(&self) -> Option<VerifyingKey> {
        VerifyingKey::from_bytes(&self.public).ok()
    }

    /// Whether `sig` is this key's and valid over `text`. For a witness key (type 0x04) the
    /// signature is a cosignature, and its time is returned.
    pub fn verify(&self, text: &str, sig: &Signature) -> Option<u64> {
        if sig.name != self.name || sig.key_id != self.key_id {
            return None;
        }
        let key = self.key()?;
        match self.sig_type {
            TYPE_ED25519 => {
                let s = ed25519_dalek::Signature::from_slice(&sig.data).ok()?;
                key.verify(text.as_bytes(), &s).ok().map(|_| 0)
            }
            TYPE_COSIGNATURE => {
                if sig.data.len() != 72 {
                    return None;
                }
                let time = u64::from_be_bytes(sig.data[..8].try_into().ok()?);
                let s = ed25519_dalek::Signature::from_slice(&sig.data[8..]).ok()?;
                key.verify(cosigned_message(text, time).as_bytes(), &s).ok().map(|_| time)
            }
            _ => None,
        }
    }

    /// The first valid signature of this key on `note`.
    pub fn verify_note(&self, note: &Note) -> Option<u64> {
        note.signatures.iter().find_map(|s| self.verify(&note.text, s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The example of golang.org/x/mod/sumdb/note (checked against OpenSSL's Ed25519).
    #[test]
    fn the_published_signed_note_example_verifies_and_signs_identically() {
        let raw = b64().decode("AYEKFALVFGyNhPJEMzD1QIDr+Y7hfZx09iUvxdXHKDFz").unwrap();
        let seed: [u8; 32] = raw[1..].try_into().unwrap();
        let signer = NoteSigner::new("PeterNeumann", &seed).unwrap();
        assert_eq!(signer.verifier_key(), "PeterNeumann+c74f20a3+ARpc2QcUPDhMQegwxbzhKqiBfsVkmqq/LDE4izWy10TW");
        let text = "If you think cryptography is the answer to your problem,\nthen you don't know what your problem is.\n";
        let expected = format!("{text}\n\u{2014} PeterNeumann x08go/ZJkuBS9UG/SffcvIAQxVBtiFupLLr8pAcElZInNIuGUgYN1FFYC2pZSNXgKvqfqdngotpRZb6KE6RyyBwJnAM=\n");
        let note = Note { text: text.into(), signatures: vec![signer.sign(text)] };
        assert_eq!(note.render(), expected);
        let parsed = Note::parse(&expected).unwrap();
        let v = NoteVerifier::parse("PeterNeumann+c74f20a3+ARpc2QcUPDhMQegwxbzhKqiBfsVkmqq/LDE4izWy10TW").unwrap();
        assert_eq!(v.verify_note(&parsed), Some(0));
        let mut changed = parsed.clone();
        changed.text = changed.text.replace("cryptography", "Cryptography");
        assert_eq!(v.verify_note(&changed), None);
        assert!(NoteVerifier::parse("PeterNeumann+c74f20a4+ARpc2QcUPDhMQegwxbzhKqiBfsVkmqq/LDE4izWy10TW").is_err(), "wrong key id");
    }

    #[test]
    fn checkpoints_round_trip_and_cosignatures_verify() {
        let cp = Checkpoint { origin: "example.com/log".into(), size: 8, root: crate::merkle::unhex_hash("5dc9da79a70659a9ad559cb701ded9a2ab9d823aad2f4960cfe370eff4604328").unwrap(), extensions: vec![] };
        assert_eq!(cp.body(), "example.com/log\n8\nXcnaeacGWamtVZy3Ad7ZoqudgjqtL0lgz+Nw7/RgQyg=\n");
        assert_eq!(Checkpoint::parse(&cp.body()).unwrap(), cp);
        assert!(Checkpoint::parse("example.com/log\n08\nXcnaeacGWamtVZy3Ad7ZoqudgjqtL0lgz+Nw7/RgQyg=\n").is_err(), "leading zero");
        let log = NoteSigner::new("example.com/log", &[1u8; 32]).unwrap();
        let witness = NoteSigner::new("witness.example", &[2u8; 32]).unwrap();
        let mut note = Note { text: cp.body(), signatures: vec![log.sign(&cp.body())] };
        note.signatures.push(witness.cosign(&cp.body(), 1_700_000_000));
        let parsed = Note::parse(&note.render()).unwrap();
        assert_eq!(NoteVerifier::parse(&log.verifier_key()).unwrap().verify_note(&parsed), Some(0));
        let w = NoteVerifier::parse(&witness.witness_key()).unwrap();
        assert_eq!(w.verify_note(&parsed), Some(1_700_000_000));
        // A witness key is not a log key: the cosignature does not verify as a plain signature.
        assert_eq!(NoteVerifier::parse(&witness.verifier_key()).unwrap().verify_note(&parsed), None);
        let mut other = parsed.clone();
        other.text = Checkpoint { size: 9, ..cp.clone() }.body();
        assert_eq!(w.verify_note(&other), None);
    }
}
