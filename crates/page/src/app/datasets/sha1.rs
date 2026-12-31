//! SHA-1, by which git names a file's content, with the ARM instructions made for it.

use std::arch::aarch64::*;

pub struct Sha1 {
    state: [u32; 5],
    /// Of a block that is not full yet.
    rest: [u8; 64],
    held: usize,
    length: u64,
}

impl Sha1 {
    pub fn new() -> Sha1 {
        Sha1 { state: [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476, 0xc3d2e1f0], rest: [0; 64], held: 0, length: 0 }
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
fn blocks(state: &mut [u32; 5], data: &[u8]) {
    const K: [u32; 4] = [0x5a827999, 0x6ed9eba1, 0x8f1bbcdc, 0xca62c1d6];
    // SAFETY: every Apple silicon Mac has these instructions, and the compiler's target says so; the loads stay in
    // `state` and in blocks of 64 bytes.
    unsafe {
        let mut abcd = vld1q_u32(state.as_ptr());
        let mut e = state[4];
        for block in data.chunks_exact(64) {
            let (abcd0, e0) = (abcd, e);
            let word = |i: usize| vreinterpretq_u32_u8(vrev32q_u8(vld1q_u8(block.as_ptr().add(16 * i))));
            let mut w = [word(0), word(1), word(2), word(3)];
            // Four rounds at a time; the message goes on by four words each time.
            for i in 0..20 {
                let wk = vaddq_u32(w[0], vdupq_n_u32(K[i / 5]));
                let next = vsha1h_u32(vgetq_lane_u32::<0>(abcd));
                abcd = match i / 5 {
                    0 => vsha1cq_u32(abcd, e, wk),
                    2 => vsha1mq_u32(abcd, e, wk),
                    _ => vsha1pq_u32(abcd, e, wk),
                };
                e = next;
                let new = vsha1su1q_u32(vsha1su0q_u32(w[0], w[1], w[2]), w[3]);
                w = [w[1], w[2], w[3], new];
            }
            abcd = vaddq_u32(abcd, abcd0);
            e = e.wrapping_add(e0);
        }
        vst1q_u32(state.as_mut_ptr(), abcd);
        state[4] = e;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(data: &[u8], piece: usize) -> String {
        let mut s = Sha1::new();
        data.chunks(piece.max(1)).for_each(|c| s.update(c));
        s.hex()
    }

    #[test]
    fn known_sums() {
        assert_eq!(of(b"", 1), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(of(b"abc", 3), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(of(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq", 5), "84983e441c3bd26ebaae4aa1f95129e5e54670f1");
        assert_eq!(of(&vec![b'a'; 1_000_000], 65536), "34aa973cd4c4daa4f61eeb2bdbad27316534016f");
        // Any length, in any pieces.
        let data: Vec<u8> = (0..300u32).map(|i| (i * 7) as u8).collect();
        for n in 0..300 {
            assert_eq!(of(&data[..n], 13), of(&data[..n], 300));
        }
    }

    /// Run by hand: `--ignored --nocapture`.
    #[test]
    #[ignore]
    fn speed() {
        let data = vec![7u8; 200_000_000];
        let start = std::time::Instant::now();
        let sum = of(&data, 65536);
        println!("{:.2} GB/s {sum}", 0.2 / start.elapsed().as_secs_f64());
    }
}
