//! Rijndael with a 256-bit block (stable encrypts score submissions with it;
//! AES only standardised the 128-bit block, so no common crate covers it)
//! and password helpers.

use md5::{Digest, Md5};

const NB: usize = 8; // block size in 32-bit words
const NK: usize = 8; // key size in 32-bit words
const NR: usize = 14;
const SHIFTS: [usize; 4] = [0, 1, 3, 4];

const SBOX: [u8; 256] = {
    let mut sbox = [0u8; 256];
    // Generate from the multiplicative inverse + affine transform so no
    // hand-copied table can contain a typo.
    let mut p: u8 = 1;
    let mut q: u8 = 1;
    loop {
        // p * 3
        p = p ^ (p << 1) ^ if p & 0x80 != 0 { 0x1b } else { 0 };
        // q / 3
        q ^= q << 1;
        q ^= q << 2;
        q ^= q << 4;
        if q & 0x80 != 0 {
            q ^= 0x09;
        }
        let x = q ^ q.rotate_left(1) ^ q.rotate_left(2) ^ q.rotate_left(3) ^ q.rotate_left(4);
        sbox[p as usize] = x ^ 0x63;
        if p == 1 {
            break;
        }
    }
    sbox[0] = 0x63;
    sbox
};

const INV_SBOX: [u8; 256] = {
    let mut inv = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        inv[SBOX[i] as usize] = i as u8;
        i += 1;
    }
    inv
};

fn xtime(b: u8) -> u8 {
    (b << 1) ^ if b & 0x80 != 0 { 0x1b } else { 0 }
}

fn mul(mut a: u8, mut b: u8) -> u8 {
    let mut r = 0;
    while b != 0 {
        if b & 1 != 0 {
            r ^= a;
        }
        a = xtime(a);
        b >>= 1;
    }
    r
}

pub struct Rijndael256 {
    round_keys: [[u8; 4 * NB]; NR + 1],
}

impl Rijndael256 {
    pub fn new(key: &[u8; 32]) -> Self {
        let total = NB * (NR + 1);
        let mut w = vec![[0u8; 4]; total];
        for (i, word) in w.iter_mut().take(NK).enumerate() {
            word.copy_from_slice(&key[4 * i..4 * i + 4]);
        }
        let mut rcon = 1u8;
        for i in NK..total {
            let mut t = w[i - 1];
            if i % NK == 0 {
                t.rotate_left(1);
                t = t.map(|b| SBOX[b as usize]);
                t[0] ^= rcon;
                rcon = xtime(rcon);
            } else if i % NK == 4 {
                t = t.map(|b| SBOX[b as usize]);
            }
            for j in 0..4 {
                w[i][j] = w[i - NK][j] ^ t[j];
            }
        }
        let mut round_keys = [[0u8; 4 * NB]; NR + 1];
        for (r, rk) in round_keys.iter_mut().enumerate() {
            for c in 0..NB {
                rk[4 * c..4 * c + 4].copy_from_slice(&w[r * NB + c]);
            }
        }
        Self { round_keys }
    }

    fn add_round_key(state: &mut [u8; 32], rk: &[u8; 32]) {
        for (s, k) in state.iter_mut().zip(rk) {
            *s ^= k;
        }
    }

    /// Byte index of row `r`, column `c` (column-major layout).
    fn idx(r: usize, c: usize) -> usize {
        r + 4 * c
    }

    fn shift_rows(state: &mut [u8; 32], inverse: bool) {
        let old = *state;
        for r in 1..4 {
            for c in 0..NB {
                let from = if inverse { (c + NB - SHIFTS[r]) % NB } else { (c + SHIFTS[r]) % NB };
                state[Self::idx(r, c)] = old[Self::idx(r, from)];
            }
        }
    }

    fn mix_columns(state: &mut [u8; 32], inverse: bool) {
        let m: [u8; 4] = if inverse { [14, 11, 13, 9] } else { [2, 3, 1, 1] };
        for c in 0..NB {
            let col = [state[4 * c], state[4 * c + 1], state[4 * c + 2], state[4 * c + 3]];
            for r in 0..4 {
                state[4 * c + r] =
                    mul(col[r], m[0]) ^ mul(col[(r + 1) % 4], m[1]) ^ mul(col[(r + 2) % 4], m[2]) ^ mul(col[(r + 3) % 4], m[3]);
            }
        }
    }

    #[cfg(test)]
    pub fn encrypt_block(&self, block: &mut [u8; 32]) {
        Self::add_round_key(block, &self.round_keys[0]);
        for (round, key) in self.round_keys.iter().enumerate().skip(1) {
            block.iter_mut().for_each(|b| *b = SBOX[*b as usize]);
            Self::shift_rows(block, false);
            if round != NR {
                Self::mix_columns(block, false);
            }
            Self::add_round_key(block, key);
        }
    }

    pub fn decrypt_block(&self, block: &mut [u8; 32]) {
        Self::add_round_key(block, &self.round_keys[NR]);
        for round in (0..NR).rev() {
            Self::shift_rows(block, true);
            block.iter_mut().for_each(|b| *b = INV_SBOX[*b as usize]);
            Self::add_round_key(block, &self.round_keys[round]);
            if round != 0 {
                Self::mix_columns(block, true);
            }
        }
    }

    /// CBC decryption with PKCS#7 padding removal. `None` on malformed input.
    pub fn decrypt_cbc(&self, iv: &[u8; 32], data: &[u8]) -> Option<Vec<u8>> {
        if data.is_empty() || !data.len().is_multiple_of(32) {
            return None;
        }
        let mut out = Vec::with_capacity(data.len());
        let mut prev = *iv;
        for chunk in data.as_chunks::<32>().0 {
            let mut block = *chunk;
            self.decrypt_block(&mut block);
            for (b, p) in block.iter_mut().zip(prev) {
                *b ^= p;
            }
            out.extend_from_slice(&block);
            prev = *chunk;
        }
        let pad = *out.last()? as usize;
        if pad == 0 || pad > 32 || out[out.len() - pad..].iter().any(|&b| b as usize != pad) {
            return None;
        }
        out.truncate(out.len() - pad);
        Some(out)
    }

    /// CBC encryption with PKCS#7 padding, to build test submissions.
    #[cfg(test)]
    pub fn encrypt_cbc(&self, iv: &[u8; 32], data: &[u8]) -> Vec<u8> {
        let pad = 32 - data.len() % 32;
        let mut buf = data.to_vec();
        buf.extend(std::iter::repeat_n(pad as u8, pad));
        let mut prev = *iv;
        for block in buf.as_chunks_mut::<32>().0 {
            for (b, p) in block.iter_mut().zip(prev) {
                *b ^= p;
            }
            self.encrypt_block(block);
            prev = *block;
        }
        buf
    }
}

/// Key stable uses for score submissions: `osu!-scoreburgr---------{osuver}`.
pub fn score_key(osu_version: &str) -> Option<[u8; 32]> {
    format!("osu!-scoreburgr---------{osu_version}").into_bytes().try_into().ok()
}

pub fn md5_hex(data: impl AsRef<[u8]>) -> String {
    hex::encode(Md5::digest(data.as_ref()))
}

/// Passwords are stored as a salted Argon2id hash (OWASP's parameters: 19 MiB, 2 passes) over the
/// lowercase hex md5, because stable only ever sends the md5. lazer and the website hash the
/// plaintext they receive the same way first. The PHC string carries salt and parameters.
pub fn hash_password_md5_with_memory(password_md5: &str, memory: &mut Vec<argon2::Block>) -> anyhow::Result<String> {
    use argon2::password_hash::{
        generate_salt,
        phc::{Output, ParamsString, PasswordHash, Salt},
    };
    let hasher = argon2::Argon2::default();
    let blocks_len = hasher.params().block_count();
    if memory.len() < blocks_len {
        memory.resize(blocks_len, argon2::Block::new());
    }
    let salt_bytes = generate_salt();
    let salt = Salt::new(&salt_bytes).map_err(|e| anyhow::anyhow!("{e}"))?;
    let output_len = hasher.params().output_len().unwrap_or(argon2::Params::DEFAULT_OUTPUT_LEN);
    let mut buf = [0u8; Output::MAX_LENGTH];
    let out = buf.get_mut(..output_len).ok_or_else(|| anyhow::anyhow!("invalid Argon2id output length"))?;
    hasher
        .hash_password_into_with_memory(password_md5.to_ascii_lowercase().as_bytes(), &salt, out, &mut memory[..blocks_len])
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let hash = PasswordHash {
        algorithm: argon2::Algorithm::default().ident(),
        version: Some(argon2::Version::default().into()),
        params: ParamsString::try_from(hasher.params()).map_err(|e| anyhow::anyhow!("{e}"))?,
        salt: Some(salt),
        hash: Some(Output::new(out).map_err(|e| anyhow::anyhow!("{e}"))?),
    };
    Ok(hash.to_string())
}

/// Checks a password md5 against a stored hash: Argon2id (reusing `memory` when large enough),
/// or bcrypt from before Argon2id (see [`needs_rehash`]).
pub fn verify_password_md5_with_memory(password_md5: &str, hash: &str, memory: &mut Vec<argon2::Block>) -> bool {
    use argon2::password_hash::phc::{Output, PasswordHash};
    let candidate = password_md5.to_ascii_lowercase();
    if hash.starts_with("$2") {
        return bcrypt::verify(candidate, hash).unwrap_or(false);
    }
    let Ok(parsed) = PasswordHash::new(hash) else {
        return false;
    };
    let (Some(salt), Some(expected)) = (&parsed.salt, &parsed.hash) else {
        return false;
    };
    let Ok(alg) = argon2::Algorithm::try_from(parsed.algorithm.as_str()) else {
        return false;
    };
    let Ok(version) = parsed.version.map(argon2::Version::try_from).transpose() else {
        return false;
    };
    let Ok(params) = argon2::Params::try_from(&parsed) else {
        return false;
    };
    let output_len = params.output_len().unwrap_or(argon2::Params::DEFAULT_OUTPUT_LEN);
    let mut buf = [0u8; Output::MAX_LENGTH];
    let Some(out) = buf.get_mut(..output_len) else {
        return false;
    };
    let blocks_len = params.block_count();
    let hasher = argon2::Argon2::new(alg, version.unwrap_or_default(), params);
    if memory.len() < blocks_len {
        if blocks_len <= argon2::Params::DEFAULT_M_COST as usize {
            memory.resize(blocks_len, argon2::Block::new());
        } else {
            return hasher.hash_password_into(candidate.as_bytes(), salt, out).is_ok()
                && Output::new(out).is_ok_and(|computed| &computed == expected);
        }
    }
    hasher.hash_password_into_with_memory(candidate.as_bytes(), salt, out, &mut memory[..blocks_len]).is_ok()
        && Output::new(out).is_ok_and(|computed| &computed == expected)
}

/// Whether a stored hash predates Argon2id and should be replaced at the next successful login.
pub fn needs_rehash(hash: &str) -> bool {
    hash.starts_with("$2")
}

pub fn random_token(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::fill(&mut buf[..]);
    hex::encode(buf)
}

#[cfg(test)]
mod tests {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;

    use super::*;

    #[test]
    fn sbox_spot_checks() {
        assert_eq!(SBOX[0x00], 0x63);
        assert_eq!(SBOX[0x01], 0x7c);
        assert_eq!(SBOX[0x53], 0xed);
        assert_eq!(SBOX[0xff], 0x16);
        assert_eq!(INV_SBOX[0x63], 0x00);
    }

    /// Vector produced by py3rijndael (the implementation bancho.py uses).
    #[test]
    fn matches_reference_implementation() {
        let key = score_key("20250107").unwrap();
        let iv: [u8; 32] = STANDARD.decode("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=").unwrap().try_into().unwrap();
        let ct = STANDARD
            .decode("GIYtZWj4X3gtIIoBZFVI1nlsl3BIJd6hJiqwHgVWaHpcgpueVAZJeayQ8R6bUiyFg66CNLjdqHj+xNdWORiuPl3x/+tT6FJ+x1rbc0oVLEXeXjrdesOFCeO3s19cOM/VOHUL9eUZ9dVDGpAIJVV28inD8VwyBB96p/t0Unu5xmU=")
            .unwrap();
        let plain =
            b"a5b99395a42bd55bc5eb1d2411cbdf8b:Sylvia:checksum:100:2:0:30:1:0:123456:150:False:A:72:True:0:251113120000:20250107        ";
        let cipher = Rijndael256::new(&key);
        assert_eq!(cipher.decrypt_cbc(&iv, &ct).unwrap(), plain);
        assert_eq!(cipher.encrypt_cbc(&iv, plain), ct);
    }

    #[test]
    fn rejects_bad_padding() {
        let cipher = Rijndael256::new(&[7; 32]);
        let mut ct = cipher.encrypt_cbc(&[0; 32], b"hello");
        let last = ct.len() - 1;
        ct[last] ^= 0xff;
        assert!(cipher.decrypt_cbc(&[0; 32], &ct).is_none());
    }

    #[test]
    fn reusable_argon2_memory_matches_default_argon2() {
        use argon2::password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash};
        let md5 = md5_hex("correct horse");
        let mut mem = Vec::new();
        let h1 = hash_password_md5_with_memory(&md5, &mut mem).unwrap();
        assert!(argon2::Argon2::default().verify_password(md5.as_bytes(), &PasswordHash::new(&h1).unwrap()).is_ok());
        assert!(verify_password_md5_with_memory(&md5, &h1, &mut mem));
        assert!(!verify_password_md5_with_memory(&md5_hex("wrong"), &h1, &mut mem));

        let h2 = argon2::Argon2::default().hash_password(md5.as_bytes()).unwrap().to_string();
        assert!(verify_password_md5_with_memory(&md5, &h2, &mut mem));
        assert!(!verify_password_md5_with_memory(&md5_hex("wrong"), &h2, &mut mem));
    }
}
