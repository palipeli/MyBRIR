//! SHA-256, which names the contents of snapshots and backups, with the ARM instructions made for it.

use std::arch::aarch64::*;

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

pub struct Sha256 {
    state: [u32; 8],
    /// Of a block that is not full yet.
    rest: [u8; 64],
    held: usize,
    length: u64,
}

impl Sha256 {
    pub fn new() -> Sha256 {
        Sha256 { state: [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19], rest: [0; 64], held: 0, length: 0 }
    }

    pub fn of(data: &[u8]) -> String {
        let mut s = Sha256::new();
        s.update(data);
        s.hex()
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.length += data.len() as u64;
        if self.held > 0 {
            let n = data.len().min(64 - self.held);
            self.rest[self.held..self.held + n].copy_from_slice(&data[..n]);
            self.held += n;
            data = &data[n..];
            if self.held < 64 {
                return;
            }
            self.held = 0;
            blocks(&mut self.state, &self.rest);
        }
        let (whole, rest) = data.split_at(data.len() / 64 * 64);
        blocks(&mut self.state, whole);
        self.rest[..rest.len()].copy_from_slice(rest);
        self.held = rest.len();
    }

    pub fn hex(mut self) -> String {
        let bits = self.length * 8;
        let mut end = [0u8; 72];
        end[0] = 0x80;
        // So that the length ends a block.
        let n = if self.held < 56 { 56 - self.held } else { 120 - self.held };
        end[n..n + 8].copy_from_slice(&bits.to_be_bytes());
        self.update(&end[..n + 8]);
        self.state.iter().map(|w| format!("{w:08x}")).collect()
    }
}

/// `data`: whole blocks of 64 bytes.
fn blocks(state: &mut [u32; 8], data: &[u8]) {
    // SAFETY: every Apple silicon Mac has these instructions, and the compiler's target says so; the loads stay in
    // `state`, `K` and blocks of 64 bytes.
    unsafe {
        let mut abcd = vld1q_u32(state.as_ptr());
        let mut efgh = vld1q_u32(state.as_ptr().add(4));
        for block in data.chunks_exact(64) {
            let before = (abcd, efgh);
            let word = |i: usize| vreinterpretq_u32_u8(vrev32q_u8(vld1q_u8(block.as_ptr().add(16 * i))));
            let mut w = [word(0), word(1), word(2), word(3)];
            // Four rounds at a time; the message goes on by four words each time.
            for i in 0..16 {
                let wk = vaddq_u32(w[0], vld1q_u32(K.as_ptr().add(4 * i)));
                let old = abcd;
                abcd = vsha256hq_u32(abcd, efgh, wk);
                efgh = vsha256h2q_u32(efgh, old, wk);
                let new = vsha256su1q_u32(vsha256su0q_u32(w[0], w[1]), w[2], w[3]);
                w = [w[1], w[2], w[3], new];
            }
            abcd = vaddq_u32(abcd, before.0);
            efgh = vaddq_u32(efgh, before.1);
        }
        vst1q_u32(state.as_mut_ptr(), abcd);
        vst1q_u32(state.as_mut_ptr().add(4), efgh);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_sums() {
        assert_eq!(Sha256::of(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(Sha256::of(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(Sha256::of(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"), "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1");
        assert_eq!(Sha256::of(&vec![b'a'; 1_000_000]), "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0");
        // Any length, in any pieces.
        let data: Vec<u8> = (0..300u32).map(|i| (i * 7) as u8).collect();
        for n in 0..300 {
            let mut s = Sha256::new();
            data[..n].chunks(13).for_each(|c| s.update(c));
            assert_eq!(s.hex(), Sha256::of(&data[..n]));
        }
    }
}
