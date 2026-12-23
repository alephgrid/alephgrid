//! Merkle trees as RFC 9162 (Certificate Transparency 2.0) defines them, for the receipt log
//! and for content-addressed files.
//!
//! * A leaf hashes as `SHA-256(0x00 || data)` and an inner node as `SHA-256(0x01 || left ||
//!   right)`; the domain separation gives second-preimage resistance.
//! * The tree over `n` leaves splits at the largest power of two below `n`, so every left
//!   subtree is complete. Complete subtrees are addressed by `(level, index)`: the node at
//!   level `l`, index `i` covers leaves `[i * 2^l, (i + 1) * 2^l)`. A log stores those nodes
//!   (tile friendly: the nodes at levels 0, 8, 16, ... are the C2SP tiles) and computes
//!   everything else from them.
//! * Inclusion proofs show a leaf is in a tree of size `n`; consistency proofs show a tree of
//!   size `m` is a prefix of a tree of size `n`. Both have about `log2(n)` hashes.
//!
//! [`Builder`] computes a root while leaves stream in (files, evidence packs), keeping only
//! `log2(n)` hashes. [`Range`] is the same idea for a run of leaves inside a bigger tree: the
//! hashes left and right of it let a verifier rebuild the root from the run alone.

use anyhow::{anyhow, bail, Result};
use sha2::{Digest, Sha256};

/// A SHA-256 hash.
pub type Hash = [u8; 32];

/// `SHA-256(0x00 || data)`.
pub fn leaf_hash(data: &[u8]) -> Hash {
    let mut h = Sha256::new();
    h.update([0u8]);
    h.update(data);
    h.finalize().into()
}

/// `SHA-256(0x01 || left || right)`.
pub fn node_hash(left: &Hash, right: &Hash) -> Hash {
    let mut h = Sha256::new();
    h.update([1u8]);
    h.update(left);
    h.update(right);
    h.finalize().into()
}

/// The root of the empty tree: `SHA-256("")`.
pub fn empty_root() -> Hash {
    Sha256::digest(b"").into()
}

/// Where complete subtree hashes come from (a store, or memory).
pub trait Nodes {
    /// The hash of the complete subtree at `level`, `index`.
    fn node(&mut self, level: u32, index: u64) -> Result<Hash>;
}

impl<F: FnMut(u32, u64) -> Result<Hash>> Nodes for F {
    fn node(&mut self, level: u32, index: u64) -> Result<Hash> {
        self(level, index)
    }
}

/// The largest power of two that is at most `n` (n > 0).
fn floor_pow2(n: u64) -> u64 {
    1u64 << (63 - n.leading_zeros())
}

/// The largest power of two strictly below `n` (n > 1).
fn split(n: u64) -> u64 {
    floor_pow2(n - 1)
}

/// The hash of leaves `[lo, hi)` as RFC 9162 defines it for that run. Valid where RFC 9162's
/// recursion reaches: `lo` is a multiple of the largest power of two at most `hi - lo`.
pub fn range_hash(nodes: &mut impl Nodes, lo: u64, hi: u64) -> Result<Hash> {
    if hi <= lo {
        return Ok(empty_root());
    }
    let mut parts = Vec::new();
    let (mut at, mut left) = (lo, hi - lo);
    while left > 0 {
        let p = floor_pow2(left);
        if at % p != 0 {
            bail!("the leaves {lo}..{hi} do not start on a subtree boundary");
        }
        parts.push(nodes.node(p.trailing_zeros(), at / p)?);
        at += p;
        left -= p;
    }
    let mut h = parts.pop().expect("at least one part");
    while let Some(l) = parts.pop() {
        h = node_hash(&l, &h);
    }
    Ok(h)
}

/// The root of the tree of the first `size` leaves.
pub fn root(nodes: &mut impl Nodes, size: u64) -> Result<Hash> {
    range_hash(nodes, 0, size)
}

/// The inclusion proof of leaf `index` in the tree of `size` leaves (RFC 9162 2.1.3.1).
pub fn inclusion_proof(nodes: &mut impl Nodes, index: u64, size: u64) -> Result<Vec<Hash>> {
    if index >= size {
        bail!("leaf {index} is not in a tree of {size}");
    }
    let mut out = Vec::new();
    path(nodes, index, 0, size, &mut out)?;
    Ok(out)
}

fn path(nodes: &mut impl Nodes, m: u64, lo: u64, hi: u64, out: &mut Vec<Hash>) -> Result<()> {
    let n = hi - lo;
    if n <= 1 {
        return Ok(());
    }
    let k = split(n);
    if m < k {
        path(nodes, m, lo, lo + k, out)?;
        out.push(range_hash(nodes, lo + k, hi)?);
    } else {
        path(nodes, m - k, lo + k, hi, out)?;
        out.push(range_hash(nodes, lo, lo + k)?);
    }
    Ok(())
}

/// The consistency proof from the tree of `old` leaves to the tree of `new` (RFC 9162
/// 2.1.4.1). Empty when `old` is 0 or equals `new`.
pub fn consistency_proof(nodes: &mut impl Nodes, old: u64, new: u64) -> Result<Vec<Hash>> {
    if old > new {
        bail!("a tree of {old} cannot be a prefix of a tree of {new}");
    }
    let mut out = Vec::new();
    if old == 0 || old == new {
        return Ok(out);
    }
    subproof(nodes, old, 0, new, true, &mut out)?;
    Ok(out)
}

fn subproof(nodes: &mut impl Nodes, m: u64, lo: u64, hi: u64, whole: bool, out: &mut Vec<Hash>) -> Result<()> {
    let n = hi - lo;
    if m == n {
        if !whole {
            out.push(range_hash(nodes, lo, hi)?);
        }
        return Ok(());
    }
    let k = split(n);
    if m <= k {
        subproof(nodes, m, lo, lo + k, whole, out)?;
        out.push(range_hash(nodes, lo + k, hi)?);
    } else {
        subproof(nodes, m - k, lo + k, hi, false, out)?;
        out.push(range_hash(nodes, lo, lo + k)?);
    }
    Ok(())
}

/// The root an inclusion proof leads to (RFC 9162 2.1.3.2), or an error when the proof has
/// the wrong shape for `index` and `size`.
pub fn root_from_inclusion(leaf: &Hash, index: u64, size: u64, proof: &[Hash]) -> Result<Hash> {
    if index >= size {
        bail!("leaf {index} is not in a tree of {size}");
    }
    let (mut fnn, mut sn) = (index, size - 1);
    let mut r = *leaf;
    for p in proof {
        if sn == 0 {
            bail!("the inclusion proof is too long");
        }
        if fnn & 1 == 1 || fnn == sn {
            r = node_hash(p, &r);
            if fnn & 1 == 0 {
                while fnn & 1 == 0 && fnn != 0 {
                    fnn >>= 1;
                    sn >>= 1;
                }
            }
        } else {
            r = node_hash(&r, p);
        }
        fnn >>= 1;
        sn >>= 1;
    }
    if sn != 0 {
        bail!("the inclusion proof is too short");
    }
    Ok(r)
}

/// Whether `proof` shows leaf `index` with hash `leaf` is in the tree of `size` with `root`.
pub fn verify_inclusion(leaf: &Hash, index: u64, size: u64, proof: &[Hash], root: &Hash) -> bool {
    root_from_inclusion(leaf, index, size, proof).is_ok_and(|r| &r == root)
}

/// Whether `proof` shows the tree of `old` leaves with `old_root` is a prefix of the tree of
/// `new` leaves with `new_root` (RFC 9162 2.1.4.2).
pub fn verify_consistency(old: u64, new: u64, old_root: &Hash, new_root: &Hash, proof: &[Hash]) -> bool {
    check_consistency(old, new, old_root, new_root, proof).is_ok()
}

/// [`verify_consistency`], saying what is wrong.
pub fn check_consistency(old: u64, new: u64, old_root: &Hash, new_root: &Hash, proof: &[Hash]) -> Result<()> {
    if old > new {
        bail!("the old tree ({old}) is larger than the new one ({new})");
    }
    if old == new {
        if !proof.is_empty() || old_root != new_root {
            bail!("two trees of the same size must have the same root and an empty proof");
        }
        return Ok(());
    }
    if old == 0 {
        if !proof.is_empty() {
            bail!("a proof from the empty tree must be empty");
        }
        return Ok(());
    }
    let mut path: Vec<Hash> = Vec::with_capacity(proof.len() + 1);
    if old.is_power_of_two() {
        path.push(*old_root);
    }
    path.extend_from_slice(proof);
    let (first, rest) = path.split_first().ok_or_else(|| anyhow!("the consistency proof is empty"))?;
    let (mut fnn, mut sn) = (old - 1, new - 1);
    while fnn & 1 == 1 {
        fnn >>= 1;
        sn >>= 1;
    }
    let (mut fr, mut sr) = (*first, *first);
    for c in rest {
        if sn == 0 {
            bail!("the consistency proof is too long");
        }
        if fnn & 1 == 1 || fnn == sn {
            fr = node_hash(c, &fr);
            sr = node_hash(c, &sr);
            if fnn & 1 == 0 {
                while fnn & 1 == 0 && fnn != 0 {
                    fnn >>= 1;
                    sn >>= 1;
                }
            }
        } else {
            sr = node_hash(&sr, c);
        }
        fnn >>= 1;
        sn >>= 1;
    }
    if sn != 0 {
        bail!("the consistency proof is too short");
    }
    if &fr != old_root {
        bail!("the proof does not lead to the old root");
    }
    if &sr != new_root {
        bail!("the proof does not lead to the new root");
    }
    Ok(())
}

/// Leaves appended one by one (or as aligned complete subtrees), keeping only the hashes of
/// the complete subtrees so far. [`Builder::root`] is the RFC 9162 root of what was added.
#[derive(Debug, Clone, Default)]
pub struct Builder {
    /// `(size, hash)` of complete subtrees, largest first.
    stack: Vec<(u64, Hash)>,
    size: u64,
}

impl Builder {
    pub fn new() -> Builder {
        Builder::default()
    }

    /// Leaves added so far.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Add a leaf by its data.
    pub fn push(&mut self, data: &[u8]) {
        self.push_hash(leaf_hash(data));
    }

    /// Add a leaf by its leaf hash.
    pub fn push_hash(&mut self, h: Hash) {
        self.push_subtree(1, h).expect("a single leaf is always aligned");
    }

    /// Add the complete subtree of `count` leaves (a power of two) with hash `h`. It must start
    /// on its own boundary: the size so far is a multiple of `count`, and no smaller subtree
    /// is still open.
    pub fn push_subtree(&mut self, count: u64, h: Hash) -> Result<()> {
        if !count.is_power_of_two() || !self.size.is_multiple_of(count) || self.stack.last().is_some_and(|(s, _)| *s < count) {
            bail!("a subtree of {count} leaves cannot follow {} leaves", self.size);
        }
        let mut cur = (count, h);
        while let Some(&(s, top)) = self.stack.last() {
            if s != cur.0 {
                break;
            }
            self.stack.pop();
            cur = (s * 2, node_hash(&top, &cur.1));
        }
        self.stack.push(cur);
        self.size += count;
        Ok(())
    }

    /// The root of the leaves added so far.
    pub fn root(&self) -> Hash {
        let mut it = self.stack.iter().rev();
        let Some(&(_, mut h)) = it.next() else { return empty_root() };
        for (_, l) in it {
            h = node_hash(l, &h);
        }
        h
    }

    /// The complete subtree hashes so far, largest first: the left side of a [`Range`] that
    /// starts here.
    pub fn hashes(&self) -> Vec<Hash> {
        self.stack.iter().map(|(_, h)| *h).collect()
    }

    /// A builder that resumes after `size` leaves given the complete subtree hashes of
    /// `[0, size)`, largest first (as [`Builder::hashes`] returns them).
    pub fn resume(size: u64, hashes: &[Hash]) -> Result<Builder> {
        let sizes: Vec<u64> = (0..64).rev().map(|b| 1u64 << b).filter(|p| size & p != 0).collect();
        if sizes.len() != hashes.len() {
            bail!("a tree of {size} leaves needs {} left hashes, not {}", sizes.len(), hashes.len());
        }
        Ok(Builder { stack: sizes.into_iter().zip(hashes.iter().copied()).collect(), size })
    }
}

/// The complete subtrees that cover leaves `[begin, end)`, left to right, each aligned on its
/// own boundary: `(level, index)` pairs.
pub fn cover(begin: u64, end: u64) -> Vec<(u32, u64)> {
    let mut out = Vec::new();
    let mut at = begin;
    while at < end {
        let align = if at == 0 { floor_pow2(end - at) } else { 1u64 << at.trailing_zeros() };
        let p = align.min(floor_pow2(end - at));
        out.push((p.trailing_zeros(), at / p));
        at += p;
    }
    out
}

/// What proves a run of leaves `[begin, end)` is in a tree of `size` leaves with a known root:
/// the complete subtree hashes left of the run (`[0, begin)`) and right of it (`[end, size)`).
/// With the run's own leaves, a verifier rebuilds the root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Range {
    pub begin: u64,
    pub end: u64,
    pub size: u64,
    pub left: Vec<Hash>,
    pub right: Vec<Hash>,
}

impl Range {
    /// The proof for `[begin, end)` in the tree of `size`, from stored complete nodes.
    pub fn prove(nodes: &mut impl Nodes, begin: u64, end: u64, size: u64) -> Result<Range> {
        if begin > end || end > size {
            bail!("leaves {begin}..{end} are not in a tree of {size}");
        }
        let mut left = Vec::new();
        for (l, i) in cover(0, begin) {
            left.push(nodes.node(l, i)?);
        }
        let mut right = Vec::new();
        for (l, i) in cover(end, size) {
            right.push(nodes.node(l, i)?);
        }
        Ok(Range { begin, end, size, left, right })
    }

    /// The root from this proof and the leaf hashes of the run (in order).
    pub fn root(&self, leaves: impl IntoIterator<Item = Hash>) -> Result<Hash> {
        let mut b = Builder::resume(self.begin, &self.left)?;
        for h in leaves {
            b.push_hash(h);
        }
        if b.size() != self.end {
            bail!("the run holds {} leaves, the proof says {}", b.size() - self.begin, self.end - self.begin);
        }
        let right = cover(self.end, self.size);
        if right.len() != self.right.len() {
            bail!("the proof has {} right hashes, a tree of {} needs {}", self.right.len(), self.size, right.len());
        }
        for ((level, _), h) in right.into_iter().zip(&self.right) {
            b.push_subtree(1u64 << level, *h)?;
        }
        Ok(b.root())
    }
}

/// Bytes per leaf of a file's tree.
pub const CHUNK: usize = 64 * 1024;

/// The root of a file's tree: leaves are its 64 KiB chunks (the last one shorter; an empty
/// file is the empty tree), plus its SHA-256 and length, read in one pass.
pub fn file_root(mut r: impl std::io::Read) -> std::io::Result<(Hash, Hash, u64)> {
    let mut h = FileHasher::default();
    let mut buf = vec![0u8; CHUNK];
    loop {
        let n = r.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finish())
}

/// A file's tree root, SHA-256 and length while its bytes are written in pieces.
#[derive(Default)]
pub struct FileHasher {
    tree: Builder,
    whole: Sha256,
    chunk: Vec<u8>,
    total: u64,
}

impl FileHasher {
    pub fn update(&mut self, mut data: &[u8]) {
        self.whole.update(data);
        self.total += data.len() as u64;
        while !data.is_empty() {
            let take = (CHUNK - self.chunk.len()).min(data.len());
            self.chunk.extend_from_slice(&data[..take]);
            data = &data[take..];
            if self.chunk.len() == CHUNK {
                self.tree.push(&self.chunk);
                self.chunk.clear();
            }
        }
    }

    /// `(tree root, SHA-256, length)`.
    pub fn finish(mut self) -> (Hash, Hash, u64) {
        if !self.chunk.is_empty() {
            self.tree.push(&self.chunk);
        }
        (self.tree.root(), self.whole.finalize().into(), self.total)
    }
}

/// The leaf of a file in a content-addressed set (an evidence pack, a backup):
/// `"<path>\n<bytes>\n<file root hex>\n"`.
pub fn file_entry(path: &str, bytes: u64, root: &Hash) -> String {
    format!("{path}\n{bytes}\n{}\n", crate::hex(root))
}

/// The content id of a set of files and each file's inclusion proof: the RFC 9162 root over
/// their entries ([`file_entry`]) in the order given.
pub fn content_id(entries: &[String]) -> (Hash, Vec<Vec<Hash>>) {
    let leaves: Vec<Hash> = entries.iter().map(|e| leaf_hash(e.as_bytes())).collect();
    let mut levels: Vec<Vec<Hash>> = vec![leaves];
    while levels.last().is_some_and(|l| l.len() > 1) {
        let prev = levels.last().unwrap();
        levels.push(prev.chunks(2).filter(|c| c.len() == 2).map(|c| node_hash(&c[0], &c[1])).collect());
    }
    let mut nodes = |l: u32, i: u64| levels.get(l as usize).and_then(|v| v.get(i as usize)).copied().ok_or_else(|| anyhow!("no node {l}/{i}"));
    let n = entries.len() as u64;
    let root = root(&mut nodes, n).expect("complete nodes are all present");
    let proofs = (0..n).map(|i| inclusion_proof(&mut nodes, i, n).expect("in range")).collect();
    (root, proofs)
}

/// Standard base64 (with padding), as checkpoints and proofs carry hashes.
pub fn b64(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// A 32-byte hash from standard base64.
pub fn unb64_hash(s: &str) -> Result<Hash> {
    use base64::Engine;
    let v = base64::engine::general_purpose::STANDARD.decode(s.trim()).map_err(|_| anyhow!("not base64: {s:?}"))?;
    v.try_into().map_err(|_| anyhow!("a hash is 32 bytes"))
}

/// A 32-byte hash from hex.
pub fn unhex_hash(s: &str) -> Result<Hash> {
    crate::unhex(s.trim()).and_then(|v| v.try_into().ok()).ok_or_else(|| anyhow!("not a 64-digit hex hash: {s:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The leaves of the RFC 6962 / RFC 9162 test vectors used by Certificate Transparency.
    fn leaves() -> Vec<Vec<u8>> {
        ["", "00", "10", "2021", "3031", "40414243", "5051525354555657", "606162636465666768696a6b6c6d6e6f"].iter().map(|h| crate::unhex(h).unwrap()).collect()
    }

    /// Every complete node over `leaves`, in memory.
    fn nodes(leaves: &[Vec<u8>]) -> impl FnMut(u32, u64) -> Result<Hash> {
        let mut levels: Vec<Vec<Hash>> = vec![leaves.iter().map(|l| leaf_hash(l)).collect()];
        while levels.last().unwrap().len() > 1 {
            let prev = levels.last().unwrap();
            levels.push(prev.chunks(2).filter(|c| c.len() == 2).map(|c| node_hash(&c[0], &c[1])).collect());
        }
        move |l: u32, i: u64| levels.get(l as usize).and_then(|v| v.get(i as usize)).copied().ok_or_else(|| anyhow!("no node {l}/{i}"))
    }

    fn h(s: &str) -> Hash {
        unhex_hash(s).unwrap()
    }

    #[test]
    fn roots_match_the_published_vectors() {
        let expected = [
            "6e340b9cffb37a989ca544e6bb780a2c78901d3fb33738768511a30617afa01d",
            "fac54203e7cc696cf0dfcb42c92a1d9dbaf70ad9e621f4bd8d98662f00e3c125",
            "aeb6bcfe274b70a14fb067a5e5578264db0fa9b51af5e0ba159158f329e06e77",
            "d37ee418976dd95753c1c73862b9398fa2a2cf9b4ff0fdfe8b30cd95209614b7",
            "4e3bbb1f7b478dcfe71fb631631519a3bca12c9aefca1612bfce4c13a86264d4",
            "76e67dadbcdf1e10e1b74ddc608abd2f98dfb16fbce75277b5232a127f2087ef",
            "ddb89be403809e325750d3d263cd78929c2942b7942a34b77e122c9594a74c8c",
            "5dc9da79a70659a9ad559cb701ded9a2ab9d823aad2f4960cfe370eff4604328",
        ];
        let l = leaves();
        let mut n = nodes(&l);
        let mut b = Builder::new();
        for (i, want) in expected.iter().enumerate() {
            b.push(&l[i]);
            assert_eq!(root(&mut n, i as u64 + 1).unwrap(), h(want), "size {}", i + 1);
            assert_eq!(b.root(), h(want), "builder, size {}", i + 1);
        }
        assert_eq!(root(&mut n, 0).unwrap(), h("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"));
    }

    #[test]
    fn inclusion_proofs_match_the_published_vectors_and_verify() {
        let l = leaves();
        let mut n = nodes(&l);
        let cases: [(u64, u64, &[&str]); 4] = [
            (0, 8, &["96a296d224f285c67bee93c30f8a309157f0daa35dc5b87e410b78630a09cfc7", "5f083f0a1a33ca076a95279832580db3e0ef4584bdff1f54c8a360f50de3031e", "6b47aaf29ee3c2af9af889bc1fb9254dabd31177f16232dd6aab035ca39bf6e4"]),
            (5, 8, &["bc1a0643b12e4d2d7c77918f44e0f4f79a838b6cf9ec5b5c283e1f4d88599e6b", "ca854ea128ed050b41b35ffc1b87b8eb2bde461e9e3b5596ece6b9d5975a0ae0", "d37ee418976dd95753c1c73862b9398fa2a2cf9b4ff0fdfe8b30cd95209614b7"]),
            (2, 3, &["fac54203e7cc696cf0dfcb42c92a1d9dbaf70ad9e621f4bd8d98662f00e3c125"]),
            (1, 5, &["6e340b9cffb37a989ca544e6bb780a2c78901d3fb33738768511a30617afa01d", "5f083f0a1a33ca076a95279832580db3e0ef4584bdff1f54c8a360f50de3031e", "bc1a0643b12e4d2d7c77918f44e0f4f79a838b6cf9ec5b5c283e1f4d88599e6b"]),
        ];
        for (m, size, want) in cases {
            let proof = inclusion_proof(&mut n, m, size).unwrap();
            assert_eq!(proof, want.iter().map(|s| h(s)).collect::<Vec<_>>(), "leaf {m} of {size}");
            let r = root(&mut n, size).unwrap();
            assert!(verify_inclusion(&leaf_hash(&l[m as usize]), m, size, &proof, &r));
            assert!(!verify_inclusion(&leaf_hash(b"other"), m, size, &proof, &r), "another leaf");
            // The size is bound by the signed checkpoint, not by the root: where the path to
            // the leaf has the same shape (leaf 1 of 5 and of 6), RFC 9162 2.1.3.2 accepts the
            // same proof for both sizes. A tree twice as large has one more level.
            assert!(!verify_inclusion(&leaf_hash(&l[m as usize]), m, size * 2, &proof, &r), "another size");
        }
        // Every leaf of every size up to 8.
        for size in 1..=8u64 {
            let r = root(&mut n, size).unwrap();
            for m in 0..size {
                let p = inclusion_proof(&mut n, m, size).unwrap();
                assert!(verify_inclusion(&leaf_hash(&l[m as usize]), m, size, &p, &r), "{m} of {size}");
            }
        }
    }

    #[test]
    fn consistency_proofs_match_the_published_vectors_and_verify() {
        let l = leaves();
        let mut n = nodes(&l);
        let cases: [(u64, u64, &[&str]); 5] = [
            (1, 8, &["96a296d224f285c67bee93c30f8a309157f0daa35dc5b87e410b78630a09cfc7", "5f083f0a1a33ca076a95279832580db3e0ef4584bdff1f54c8a360f50de3031e", "6b47aaf29ee3c2af9af889bc1fb9254dabd31177f16232dd6aab035ca39bf6e4"]),
            (6, 8, &["0ebc5d3437fbe2db158b9f126a1d118e308181031d0a949f8dededebc558ef6a", "ca854ea128ed050b41b35ffc1b87b8eb2bde461e9e3b5596ece6b9d5975a0ae0", "d37ee418976dd95753c1c73862b9398fa2a2cf9b4ff0fdfe8b30cd95209614b7"]),
            (2, 5, &["5f083f0a1a33ca076a95279832580db3e0ef4584bdff1f54c8a360f50de3031e", "bc1a0643b12e4d2d7c77918f44e0f4f79a838b6cf9ec5b5c283e1f4d88599e6b"]),
            (3, 7, &["0298d122906dcfc10892cb53a73992fc5b9f493ea4c9badb27b791b4127a7fe7", "07506a85fd9dd2f120eb694f86011e5bb4662e5c415a62917033d4a9624487e7", "fac54203e7cc696cf0dfcb42c92a1d9dbaf70ad9e621f4bd8d98662f00e3c125", "837dbb152e9b079010717e84e865da4ebc0fa198a806d59d31bf15accef22d0e"]),
            (4, 8, &["6b47aaf29ee3c2af9af889bc1fb9254dabd31177f16232dd6aab035ca39bf6e4"]),
        ];
        for (m, size, want) in cases {
            let proof = consistency_proof(&mut n, m, size).unwrap();
            assert_eq!(proof, want.iter().map(|s| h(s)).collect::<Vec<_>>(), "{m} to {size}");
        }
        for new in 1..=8u64 {
            let nr = root(&mut n, new).unwrap();
            for old in 0..=new {
                let or = root(&mut n, old).unwrap();
                let p = consistency_proof(&mut n, old, new).unwrap();
                assert!(verify_consistency(old, new, &or, &nr, &p), "{old} to {new}");
                if old > 0 && old < new {
                    let mut bad = p.clone();
                    bad[0][0] ^= 1;
                    assert!(!verify_consistency(old, new, &or, &nr, &bad), "tampered {old} to {new}");
                    assert!(!verify_consistency(old, new, &leaf_hash(b"x"), &nr, &p), "another old root {old} to {new}");
                }
            }
        }
    }

    #[test]
    fn a_run_of_leaves_rebuilds_the_root_from_its_range_proof() {
        let l = leaves();
        let mut n = nodes(&l);
        for size in 0..=8u64 {
            let r = root(&mut n, size).unwrap();
            for begin in 0..=size {
                for end in begin..=size {
                    let range = Range::prove(&mut n, begin, end, size).unwrap();
                    let run = (begin..end).map(|i| leaf_hash(&l[i as usize]));
                    assert_eq!(range.root(run).unwrap(), r, "{begin}..{end} of {size}");
                }
            }
        }
        let range = Range::prove(&mut n, 2, 5, 8).unwrap();
        assert!(range.root((2..4).map(|i| leaf_hash(&l[i]))).is_err(), "a leaf short");
    }

    #[test]
    fn file_roots_cover_chunks() {
        let (root0, sha0, n0) = file_root(&b""[..]).unwrap();
        assert_eq!((root0, n0), (empty_root(), 0));
        assert_eq!(sha0, empty_root());
        let data = vec![7u8; CHUNK * 2 + 10];
        let (r, sha, n) = file_root(&data[..]).unwrap();
        let mut b = Builder::new();
        for c in data.chunks(CHUNK) {
            b.push(c);
        }
        assert_eq!((r, n), (b.root(), data.len() as u64));
        assert_eq!(sha, <[u8; 32]>::from(Sha256::digest(&data)));
    }
}
