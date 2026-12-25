//! ChaCha20-Poly1305 (RFC 8439), std only. Used by the Workspace OS sync transport to encrypt and authenticate each message.
//! Written here because the project takes no third-party code; verified against the RFC's own test vectors (see the tests below).

fn qr(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(16);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(12);
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(8);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(7);
}

fn block(key: &[u8; 32], counter: u32, nonce: &[u8; 12]) -> [u8; 64] {
    let mut st = [0u32; 16];
    st[..4].copy_from_slice(&[0x6170_7865, 0x3320_646e, 0x7962_2d32, 0x6b20_6574]);
    for i in 0..8 {
        st[4 + i] = u32::from_le_bytes([key[4 * i], key[4 * i + 1], key[4 * i + 2], key[4 * i + 3]]);
    }
    st[12] = counter;
    for i in 0..3 {
        st[13 + i] = u32::from_le_bytes([nonce[4 * i], nonce[4 * i + 1], nonce[4 * i + 2], nonce[4 * i + 3]]);
    }
    let mut w = st;
    for _ in 0..10 {
        qr(&mut w, 0, 4, 8, 12);
        qr(&mut w, 1, 5, 9, 13);
        qr(&mut w, 2, 6, 10, 14);
        qr(&mut w, 3, 7, 11, 15);
        qr(&mut w, 0, 5, 10, 15);
        qr(&mut w, 1, 6, 11, 12);
        qr(&mut w, 2, 7, 8, 13);
        qr(&mut w, 3, 4, 9, 14);
    }
    let mut out = [0u8; 64];
    for i in 0..16 {
        out[4 * i..4 * i + 4].copy_from_slice(&w[i].wrapping_add(st[i]).to_le_bytes());
    }
    out
}

fn chacha_xor(key: &[u8; 32], counter: u32, nonce: &[u8; 12], data: &mut [u8]) {
    for (n, chunk) in data.chunks_mut(64).enumerate() {
        let ks = block(key, counter.wrapping_add(n as u32), nonce);
        for (b, k) in chunk.iter_mut().zip(ks.iter()) {
            *b ^= k;
        }
    }
}

/// Poly1305 with 26-bit limbs.
fn poly1305(key: &[u8; 32], msg: &[u8]) -> [u8; 16] {
    let le = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as u64;
    let r0 = le(&key[0..]) & 0x3ff_ffff;
    let r1 = (le(&key[3..]) >> 2) & 0x3ff_ff03;
    let r2 = (le(&key[6..]) >> 4) & 0x3ff_c0ff;
    let r3 = (le(&key[9..]) >> 6) & 0x3f0_3fff;
    let r4 = (le(&key[12..]) >> 8) & 0x00f_ffff;
    let (s1, s2, s3, s4) = (r1 * 5, r2 * 5, r3 * 5, r4 * 5);
    let (mut h0, mut h1, mut h2, mut h3, mut h4) = (0u64, 0u64, 0u64, 0u64, 0u64);
    for chunk in msg.chunks(16) {
        let mut b = [0u8; 17];
        b[..chunk.len()].copy_from_slice(chunk);
        b[chunk.len()] = 1;
        h0 += le(&b[0..]) & 0x3ff_ffff;
        h1 += (le(&b[3..]) >> 2) & 0x3ff_ffff;
        h2 += (le(&b[6..]) >> 4) & 0x3ff_ffff;
        h3 += (le(&b[9..]) >> 6) & 0x3ff_ffff;
        h4 += (le(&b[12..]) >> 8) | ((b[16] as u64) << 24);
        let d0 = h0 * r0 + h1 * s4 + h2 * s3 + h3 * s2 + h4 * s1;
        let d1 = h0 * r1 + h1 * r0 + h2 * s4 + h3 * s3 + h4 * s2;
        let d2 = h0 * r2 + h1 * r1 + h2 * r0 + h3 * s4 + h4 * s3;
        let d3 = h0 * r3 + h1 * r2 + h2 * r1 + h3 * r0 + h4 * s4;
        let d4 = h0 * r4 + h1 * r3 + h2 * r2 + h3 * r1 + h4 * r0;
        let mut c = d0 >> 26;
        h0 = d0 & 0x3ff_ffff;
        let d1 = d1 + c;
        c = d1 >> 26;
        h1 = d1 & 0x3ff_ffff;
        let d2 = d2 + c;
        c = d2 >> 26;
        h2 = d2 & 0x3ff_ffff;
        let d3 = d3 + c;
        c = d3 >> 26;
        h3 = d3 & 0x3ff_ffff;
        let d4 = d4 + c;
        c = d4 >> 26;
        h4 = d4 & 0x3ff_ffff;
        h0 += c * 5;
        c = h0 >> 26;
        h0 &= 0x3ff_ffff;
        h1 += c;
    }
    // full carry
    let mut c = h1 >> 26;
    h1 &= 0x3ff_ffff;
    h2 += c;
    c = h2 >> 26;
    h2 &= 0x3ff_ffff;
    h3 += c;
    c = h3 >> 26;
    h3 &= 0x3ff_ffff;
    h4 += c;
    c = h4 >> 26;
    h4 &= 0x3ff_ffff;
    h0 += c * 5;
    c = h0 >> 26;
    h0 &= 0x3ff_ffff;
    h1 += c;
    // g = h + 5 - 2^130
    let mut g0 = h0 + 5;
    c = g0 >> 26;
    g0 &= 0x3ff_ffff;
    let mut g1 = h1 + c;
    c = g1 >> 26;
    g1 &= 0x3ff_ffff;
    let mut g2 = h2 + c;
    c = g2 >> 26;
    g2 &= 0x3ff_ffff;
    let mut g3 = h3 + c;
    c = g3 >> 26;
    g3 &= 0x3ff_ffff;
    let g4 = (h4 + c).wrapping_sub(1 << 26);
    let mask = (g4 >> 63).wrapping_sub(1); // all ones if g4 did not underflow (h >= p)
    let nm = !mask;
    h0 = (h0 & nm) | (g0 & mask);
    h1 = (h1 & nm) | (g1 & mask);
    h2 = (h2 & nm) | (g2 & mask);
    h3 = (h3 & nm) | (g3 & mask);
    h4 = (h4 & nm) | (g4 & mask & 0x3ff_ffff);
    let f0 = (h0 | (h1 << 26)) & 0xffff_ffff;
    let f1 = ((h1 >> 6) | (h2 << 20)) & 0xffff_ffff;
    let f2 = ((h2 >> 12) | (h3 << 14)) & 0xffff_ffff;
    let f3 = ((h3 >> 18) | (h4 << 8)) & 0xffff_ffff;
    let pad = |i: usize| u32::from_le_bytes([key[16 + i], key[17 + i], key[18 + i], key[19 + i]]) as u64;
    let mut out = [0u8; 16];
    let mut acc = f0 + pad(0);
    out[0..4].copy_from_slice(&(acc as u32).to_le_bytes());
    acc = f1 + pad(4) + (acc >> 32);
    out[4..8].copy_from_slice(&(acc as u32).to_le_bytes());
    acc = f2 + pad(8) + (acc >> 32);
    out[8..12].copy_from_slice(&(acc as u32).to_le_bytes());
    acc = f3 + pad(12) + (acc >> 32);
    out[12..16].copy_from_slice(&(acc as u32).to_le_bytes());
    out
}

fn tag(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], ct: &[u8]) -> [u8; 16] {
    let mut otk = [0u8; 32];
    otk.copy_from_slice(&block(key, 0, nonce)[..32]);
    let pad = |v: &mut Vec<u8>| {
        while !v.len().is_multiple_of(16) {
            v.push(0);
        }
    };
    let mut m = aad.to_vec();
    pad(&mut m);
    m.extend_from_slice(ct);
    pad(&mut m);
    m.extend_from_slice(&(aad.len() as u64).to_le_bytes());
    m.extend_from_slice(&(ct.len() as u64).to_le_bytes());
    poly1305(&otk, &m)
}

/// Returns ciphertext || 16-byte tag.
pub fn seal(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], plain: &[u8]) -> Vec<u8> {
    let mut out = plain.to_vec();
    chacha_xor(key, 1, nonce, &mut out);
    let t = tag(key, nonce, aad, &out);
    out.extend_from_slice(&t);
    out
}

/// Checks the tag first (constant time), then decrypts. `None` when anything was changed.
pub fn open(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], sealed: &[u8]) -> Option<Vec<u8>> {
    if sealed.len() < 16 {
        return None;
    }
    let (ct, t) = sealed.split_at(sealed.len() - 16);
    let want = tag(key, nonce, aad, ct);
    let mut diff = 0u8;
    for (a, b) in want.iter().zip(t.iter()) {
        diff |= a ^ b;
    }
    if diff != 0 {
        return None;
    }
    let mut out = ct.to_vec();
    chacha_xor(key, 1, nonce, &mut out);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn unhex(s: &str) -> Vec<u8> {
        let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    // Covers: the RFC 8439 section 2.8.2 AEAD example, byte for byte (ciphertext and tag).
    #[test]
    fn rfc8439_aead_vector_matches() {
        let key: [u8; 32] = unhex("808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f").try_into().unwrap();
        let nonce: [u8; 12] = unhex("070000004041424344454647").try_into().unwrap();
        let aad = unhex("50515253c0c1c2c3c4c5c6c7");
        let plain = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.";
        let sealed = seal(&key, &nonce, &aad, plain);
        let want_ct = unhex("d31a8d34648e60db7b86afbc53ef7ec2a4aded51296e08fea9e2b5a736ee62d63dbea45e8ca9671282fafb69da92728b1a71de0a9e060b2905d6a5b67ecd3b3692ddbd7f2d778b8c9803aee328091b58fab324e4fad675945585808b4831d7bc3ff4def08e4b7a9de576d26586cec64b6116");
        let want_tag = unhex("1ae10b594f09e26a7e902ecbd0600691");
        assert_eq!(&sealed[..sealed.len() - 16], &want_ct[..]);
        assert_eq!(&sealed[sealed.len() - 16..], &want_tag[..]);
        assert_eq!(open(&key, &nonce, &aad, &sealed).unwrap(), plain.to_vec());
    }

    // Covers: the RFC 8439 section 2.5.2 Poly1305 example tag.
    #[test]
    fn rfc8439_poly1305_vector_matches() {
        let key: [u8; 32] = unhex("85d6be7857556d337f4452fe42d506a80103808afb0db2fd4abff6af4149f51b").try_into().unwrap();
        assert_eq!(poly1305(&key, b"Cryptographic Forum Research Group").to_vec(), unhex("a8061dc1305136c6c22b8baf0c0127a9"));
    }

    // Covers: any change to ciphertext, tag, nonce or associated data is refused, as is a short or empty input.
    #[test]
    fn tampering_is_refused() {
        let key = [7u8; 32];
        let nonce = [9u8; 12];
        let sealed = seal(&key, &nonce, b"aad", b"hello world, this is longer than one block of sixty-four bytes, truly it is");
        assert!(open(&key, &nonce, b"aad", &sealed).is_some());
        for i in 0..sealed.len() {
            let mut t = sealed.clone();
            t[i] ^= 1;
            assert!(open(&key, &nonce, b"aad", &t).is_none(), "byte {}", i);
        }
        assert!(open(&key, &nonce, b"other", &sealed).is_none());
        assert!(open(&key, &[1u8; 12], b"aad", &sealed).is_none());
        assert!(open(&key, &nonce, b"aad", &sealed[..10]).is_none());
        assert_eq!(open(&key, &nonce, b"", &seal(&key, &nonce, b"", b"")).unwrap(), Vec::<u8>::new());
    }

    // Covers: lengths around block boundaries (0, 1, 15, 16, 17, 63, 64, 65, 129) round-trip.
    #[test]
    fn lengths_around_block_edges_round_trip() {
        let key = [3u8; 32];
        let nonce = [4u8; 12];
        for n in [0usize, 1, 15, 16, 17, 63, 64, 65, 129, 1000] {
            let p: Vec<u8> = (0..n).map(|i| (i * 7 + 1) as u8).collect();
            assert_eq!(open(&key, &nonce, b"x", &seal(&key, &nonce, b"x", &p)).unwrap(), p, "len {}", n);
        }
    }
}
