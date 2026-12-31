// Sum of the dB spectra of many short signals, for Apple's GPUs.
//
// A signal is 512 samples, zero-padded to N = 65,536, the amplitudes of a few slow modes and the
// spectrum of a room. Bins k = 256 q + r of one r are a 256-point FFT over q; r = 0..=128 is enough,
// the others are their mirror images. One thread group takes one r and one batch of ear pairs: 32
// threads, 16 for each ear, each with a column of the 16 x 16 points of the FFT in registers. The
// dB values are not added one by one: mantissas are multiplied, exponents added, and one logarithm
// is taken per bin at the end. Tables are in thread group memory: in registers they made it
// almost twice as slow.
//
// Neither `simdgroup_barrier` nor `max_total_threads_per_threadgroup(32)`: with them column 15 now
// and then read points before they were written (M1, macOS 15.8; `a_run_repeats_exactly`), and
// they were not faster.
#include <metal_stdlib>
using namespace metal;

constant uint HEAD = 256;       // samples of a cell, and points of the FFT
constant uint LOW = 16;         // values of q at each end whose bins have modes

struct Settings {
    uint modes, pairs, batch, stride;
    float scale;
    uint rooms;                 // 0: no room
};

// Cells with their modes' first 256 samples, tapered: `[signal][512]`.
kernel void bodies(constant Settings &s [[buffer(0)]], device const float *cells [[buffer(1)]],
                   device const float *tails [[buffer(2)]], device float *out [[buffer(3)]],
                   uint2 at [[thread_position_in_grid]]) {
    device const float *cell = cells + at.y * s.stride;
    out[at.y * 2 * HEAD + at.x] = cell[at.x] * s.scale;
    float tail = 0;
    for (uint m = 0; m < s.modes; m++) tail += cell[HEAD + m] * tails[m * HEAD + at.x];
    out[at.y * 2 * HEAD + HEAD + at.x] = tail * s.scale;
}

static inline float2 mul(float2 a, float2 b) { return float2(a.x * b.x - a.y * b.y, a.x * b.y + a.y * b.x); }
static inline float2 turned(float2 a) { return float2(a.y, -a.x); }  // times -i

static inline void dft4(thread float2 &a, thread float2 &b, thread float2 &c, thread float2 &d) {
    float2 p = a + c, q = a - c, r = b + d, s = turned(b - d);
    a = p + r; b = q + s; c = p - r; d = q - s;
}

// 16 points; the result `l` is in `v[4 * (l % 4) + l / 4]`.
static inline void dft16(thread float2 *v) {
    for (uint i = 0; i < 4; i++) dft4(v[i], v[i + 4], v[i + 8], v[i + 12]);
    const float a = 0.92387953251128674, b = 0.38268343236508977, h = 0.70710678118654752;
    v[5] = mul(v[5], float2(a, -b)); v[6] = mul(v[6], float2(h, -h)); v[7] = mul(v[7], float2(b, -a));
    v[9] = mul(v[9], float2(h, -h)); v[10] = turned(v[10]); v[11] = mul(v[11], float2(-h, -h));
    v[13] = mul(v[13], float2(b, -a)); v[14] = mul(v[14], float2(-h, -h)); v[15] = mul(v[15], float2(-a, b));
    for (uint i = 0; i < 16; i += 4) dft4(v[i], v[i + 1], v[i + 2], v[i + 3]);
}

// `turns[n]` = exp(-2 pi i n / N), n < 256 * 129. `rooms`: `[room][129][256]`; `room_of[pair]` counts
// ear pairs of them. `modes`: `[mode][129][32]`, q = 0..16 and 240..256. Writes `[batch][r][q]`.
kernel void average(constant Settings &s [[buffer(0)]], device const float *x [[buffer(1)]],
                    device const float2 *turns [[buffer(2)]], device const float2 *rooms [[buffer(3)]],
                    device const uint *room_of [[buffer(4)]], device const float2 *modes [[buffer(5)]],
                    device const float *cells [[buffer(6)]], device float *out [[buffer(7)]],
                    uint2 group [[threadgroup_position_in_grid]], uint thread_at [[thread_index_in_threadgroup]],
                    threadgroup float2 *points [[threadgroup(0)]]) {
    const uint r = group.x, column = thread_at % 16, ear = thread_at / 16;
    threadgroup float2 *mine = points + ear * HEAD;
    threadgroup float2 *first = points + 2 * HEAD + column, *second = points + 3 * HEAD + column;
    if (ear == 0) for (uint j = 0; j < 16; j++) {
        first[16 * j] = turns[(column + 16 * j) * r];
        second[16 * j] = turns[column * j * 256];
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    threadgroup float2 *slow = points + 4 * HEAD;
    if (ear == 0) for (uint m = 0; m < s.modes; m++) {
        device const float2 *mode = modes + (m * 129 + r) * 2 * LOW + column;
        slow[32 * m + column] = mode[0];
        slow[32 * m + LOW + column] = mode[LOW];
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    const float2 half_way = turns[256 * r];
    float product[16];
    int power[16];
    for (uint l = 0; l < 16; l++) { product[l] = 1; power[l] = 0; }

    const uint from = group.y * s.batch, to = min(from + s.batch, s.pairs);
    for (uint pair = from; pair < to; pair++) {
        const uint signal = 2 * pair + ear;
        device const float *body = x + signal * 2 * HEAD + column;
        float2 v[16];
        for (uint j = 0; j < 16; j++)
            v[j] = mul(float2(body[16 * j], 0) + body[HEAD + 16 * j] * half_way, first[16 * j]);
        dft16(v);
        for (uint m = 0; m < 16; m++) mine[16 * m + column] = mul(v[4 * (m % 4) + m / 4], second[16 * m]);
        threadgroup_barrier(mem_flags::mem_threadgroup);
        for (uint j = 0; j < 16; j++) v[j] = mine[16 * column + j];
        dft16(v);
        device const float *amount = cells + signal * s.stride + HEAD;
        for (uint m = 0; m < s.modes; m++) {
            const float a = amount[m] * s.scale;
            v[0] += a * slow[32 * m + column];
            v[15] += a * slow[32 * m + LOW + column];
        }
        if (s.rooms != 0) {
            device const float2 *room = rooms + ((2 * room_of[pair] + ear) * 129 + r) * HEAD + column;
            for (uint l = 0; l < 16; l++) v[4 * (l % 4) + l / 4] += room[16 * l];
        }
        for (uint l = 0; l < 16; l++) {
            const float2 z = v[4 * (l % 4) + l / 4];
            const uint bits = as_type<uint>(dot(z, z) + 1e-24f);
            // A batch has less than 126 pairs: below 2^126, no overflow.
            power[l] += int(bits >> 23) - 127;
            product[l] *= as_type<float>((bits & 0x007fffff) | 0x3f800000);
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);
    }
    device float *to_bins = out + ((group.y * 2 + ear) * 129 + r) * HEAD + column;
    for (uint l = 0; l < 16; l++) to_bins[16 * l] = 3.01029995663981195f * (float(power[l]) + log2(product[l]));
}
