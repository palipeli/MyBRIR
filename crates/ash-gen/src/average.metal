// Sum of the dB spectra of many short signals over their rooms, for Apple's GPUs: the same as
// `average.rs` does on the threads, whose layouts and tables these are.
//
// `coefficients` makes the cubics of 144 signals, `products` multiplies the powers at the needed
// bins, four to a thread: mantissas are multiplied, exponents added, and one logarithm is taken
// per bin at the end.
//
// Neither `simdgroup_barrier` nor `max_total_threads_per_threadgroup`: with them some threads now
// and then read points before they were written (M1, macOS 15.8; `a_run_repeats_exactly`).
#include <metal_stdlib>
using namespace metal;

constant uint HEAD = 256;       // samples of a cell
constant uint POINTS = 1024;    // of a transform
constant uint BLOCKS = 513;
constant uint ORDER = 4;

struct Settings {
    uint modes, stride;
    uint vectors, near;         // four bins each; the first `near` take the modes from tables
    uint pairs;                 // ear pairs of a batch
    uint rooms;                 // 0: no room
    float scale;
};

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

// One group of 64 threads takes an ear pair and a power `j` of the distance to the peak: a transform
// of left + i right, whose bins 4 q + r are 256 points for each r. `turns[n]` = exp(-2 pi i n / 1024),
// `cubics`: `[mode][ORDER][BLOCKS]`. Writes `[BLOCKS][signal][ORDER]`:
// `products` reads them one after the other.
kernel void coefficients(constant Settings &s [[buffer(0)]], device const float *cells [[buffer(1)]],
                         device const float *weights [[buffer(2)]], constant float2 *turns [[buffer(3)]],
                         device const float2 *cubics [[buffer(4)]], device float2 *out [[buffer(5)]],
                         uint2 group [[threadgroup_position_in_grid]], uint at [[thread_index_in_threadgroup]],
                         threadgroup float2 *z [[threadgroup(0)]]) {
    const uint j = group.y, r = at / 16, column = at % 16;
    threadgroup float2 *mine = z + r * HEAD;
    device const float *left = cells + 2 * group.x * s.stride, *right = left + s.stride, *weight = weights + j * HEAD;
    float2 v[16];
    for (uint i = 0; i < 16; i++) {
        const uint n = 16 * i + column;
        v[i] = mul(float2(left[n], right[n]) * (weight[n] * s.scale), turns[n * r]);
    }
    dft16(v);
    for (uint m = 0; m < 16; m++) mine[16 * m + column] = mul(v[4 * (m % 4) + m / 4], turns[4 * column * m]);
    threadgroup_barrier(mem_flags::mem_threadgroup);
    for (uint i = 0; i < 16; i++) v[i] = mine[16 * column + i];
    dft16(v);
    threadgroup_barrier(mem_flags::mem_threadgroup);
    for (uint l = 0; l < 16; l++) z[4 * (16 * l + column) + r] = v[4 * (l % 4) + l / 4];
    threadgroup_barrier(mem_flags::mem_threadgroup);

    for (uint b = at; b < BLOCKS; b += 64) {
        const float2 a = z[b], m = z[(POINTS - b) % POINTS];
        float2 ears[2] = { 0.5f * float2(a.x + m.x, a.y - m.y), 0.5f * float2(a.y + m.y, m.x - a.x) };
        for (uint ear = 0; ear < 2; ear++) {
            float2 c = ears[ear];
            if (j & 1) c = turned(c);
            if (j & 2) c = -c;
            device const float *amount = left + ear * s.stride + HEAD;
            for (uint m = 0; m < s.modes; m++) c += amount[m] * s.scale * cubics[(m * ORDER + j) * BLOCKS + b];
            out[(b * 2 * s.pairs + 2 * group.x + ear) * ORDER + j] = c;
        }
    }
}

struct Four { float4 re, im; };

// `rooms`: `[room][ear][re, im][bins]`; `room_of[pair]` counts ear pairs of them. `low`: `[mode][near]`.
kernel void products(constant Settings &s [[buffer(0)]], device const float *cells [[buffer(1)]],
                     device const float2 *cubics [[buffer(2)]], device const float4 *place [[buffer(3)]],
                     device const ushort *block [[buffer(4)]], device const float4 *rooms [[buffer(5)]],
                     device const uint *room_of [[buffer(6)]], device const Four *low [[buffer(7)]],
                     device float4 *out [[buffer(8)]], uint at [[thread_position_in_grid]]) {
    const float4 t = place[at];
    const uint b = block[at];
    float4 product = 1;
    uint4 power = 0;
    Four room[2] = { { 0, 0 }, { 0, 0 } };
    uint held = ~0u;
    for (uint pair = 0; pair < s.pairs; pair++) {
        if (s.rooms != 0 && room_of[pair] != held) {
            held = room_of[pair];
            for (uint ear = 0; ear < 2; ear++) {
                device const float4 *from = rooms + (2 * held + ear) * 2 * s.vectors + at;
                room[ear] = { from[0], from[s.vectors] };
            }
        }
        for (uint ear = 0; ear < 2; ear++) {
            const uint signal = 2 * pair + ear;
            device const float2 *c = cubics + (b * 2 * s.pairs + signal) * ORDER;
            const float2 c0 = c[0], c1 = c[1], c2 = c[2], c3 = c[3];
            float4 x = fma(fma(fma(c3.x, t, c2.x), t, c1.x), t, c0.x + room[ear].re);
            float4 y = fma(fma(fma(c3.y, t, c2.y), t, c1.y), t, c0.y + room[ear].im);
            if (at < s.near) {
                device const float *amount = cells + signal * s.stride + HEAD;
                for (uint m = 0; m < s.modes; m++) {
                    const float a = amount[m] * s.scale;
                    x += a * low[m * s.near + at].re;
                    y += a * low[m * s.near + at].im;
                }
            }
            const uint4 p = as_type<uint4>(fma(x, x, fma(y, y, 1e-24f)));
            power += p >> 23;
            product *= as_type<float4>((p & 0x007fffff) | 0x3f800000);
        }
        // Below 2 to the power of 127.
        if (pair % 32 == 31) {
            const uint4 p = as_type<uint4>(product);
            power += (p >> 23) - 127;
            product = as_type<float4>((p & 0x007fffff) | 0x3f800000);
        }
    }
    out[at] = 3.01029995663981195f * (float4(int4(power - 127 * 2 * s.pairs)) + log2(product));
}
