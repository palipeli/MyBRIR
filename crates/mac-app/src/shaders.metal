// The page's drawing on the GPU (`metal.rs`). Everything is mixed in sRGB as it is, multiplied by alpha, as
// Core Graphics and browsers do. The coverage of a shape is summed up in the GPU's own tile memory: `area` holds the
// signed area of its edges, exact for each pixel, `clip` what the open clips leave.
#include <metal_stdlib>
using namespace metal;

struct Draw {
    float4 bounds;   // of the quad, device pixels
    float4 within;   // the straight clips around it
    float4 box;      // the shape itself, if it is a straight box; for shadows the whole of the patch
    float4 back;     // from device pixels to the space of the brush
    float4 back_at;  // and where that begins
    float4 colour;   // not multiplied by alpha
    float4 from;     // gradients: start x, y, radius or angle; shadows: corner sides x, y, patch side, patch size
    float4 to;       // gradients: the same for the end
    uint4 what;      // operation, shape, paint, level
    uint4 stops;     // first, count, extend, not multiplied
    float4 more;     // alpha
};
struct Stop { float4 colour; float4 at; };
struct Edge { float4 line; float4 bounds; };
struct Letter { float4 place; float4 source; };
struct View { float2 origin, size; };

// Operations, shapes, paints: as in `metal.rs`.
enum { PAINT = 0, CLIP = 1, UNCLIP = 2, OPEN = 3, CLOSE = 4 };
enum { BOX = 0, NONZERO = 1, EVENODD = 2, ALL = 3, OUTSIDE = 4 };
enum { SOLID = 0, LINEAR = 1, RADIAL = 2, SWEEP = 3, IMAGE = 4, SHADOW = 5, INSET = 6 };

struct Out {
    float4 page [[color(0)]];
    float4 one [[color(1)]];
    float4 two [[color(2)]];
    float area [[color(3)]];
    float clip [[color(4)]];
};
struct Corner { float4 at [[position]]; };
struct EdgeCorner { float4 at [[position]]; float4 line [[flat]]; };
struct LetterCorner { float4 at [[position]]; float2 source; };

static float4 placed(float4 b, uint i, constant View &v) {
    float2 p = float2(i & 1 ? b.z : b.x, i & 2 ? b.w : b.y) - v.origin;
    return float4(p.x / v.size.x * 2 - 1, 1 - p.y / v.size.y * 2, 0, 1);
}

vertex Corner corner_of(uint i [[vertex_id]], uint n [[instance_id]], constant Draw &d [[buffer(0)]], constant View &v [[buffer(1)]]) {
    // Four bands around a middle in which there is nothing (`more.y` is set), else all of it.
    float4 b = d.bounds, m = d.to;
    if (d.more.y > 0) {
        if (n == 0) b.w = m.y;
        else if (n == 1) b.y = m.w;
        else { b.yw = m.yw; if (n == 2) b.z = m.x; else b.x = m.z; }
    }
    return { placed(b, i, v) };
}

// One edge of a shape: it changes the pixels it goes through and all right of them, up to the shape's end.
vertex EdgeCorner edge(uint i [[vertex_id]], uint n [[instance_id]], const device Edge *edges [[buffer(0)]], constant View &v [[buffer(1)]]) {
    const device Edge &e = edges[n];
    float4 b = float4(floor(min(e.line.x, e.line.z)), floor(min(e.line.y, e.line.w)), e.bounds.z, ceil(max(e.line.y, e.line.w)));
    b.x = clamp(b.x, e.bounds.x, e.bounds.z);
    b.yw = clamp(b.yw, e.bounds.y, e.bounds.w);
    return { placed(b, i, v), e.line };
}

// The integral of clamp(x, 0, 1).
static float ramp(float x) { return x <= 0 ? 0 : x >= 1 ? x - 0.5 : 0.5 * x * x; }

struct Area { float area [[color(3)]]; };
fragment Area edge_area(EdgeCorner in [[stage_in]], constant View &v [[buffer(1)]]) {
    float2 p = floor(in.at.xy) + v.origin;
    float2 a = in.line.xy - p, b = in.line.zw - p;
    float way = b.y > a.y ? 1 : -1;
    if (way < 0) { float2 t = a; a = b; b = t; }
    float y0 = clamp(a.y, 0.0, 1.0), y1 = clamp(b.y, 0.0, 1.0);
    if (y1 <= y0) return { 0 };
    float slope = (b.x - a.x) / (b.y - a.y);
    float x0 = a.x + (y0 - a.y) * slope, x1 = a.x + (y1 - a.y) * slope;
    // Of each line of the pixel the share right of the edge, on average.
    float left = abs(x1 - x0) < 1e-3 ? clamp(0.5 * (x0 + x1), 0.0, 1.0) : (ramp(x1) - ramp(x0)) / (x1 - x0);
    return { way * (y1 - y0) * (1 - left) };
}

static float box_cover(float2 p, float4 b) {
    float2 s = clamp(min(p + 1, b.zw) - max(p, b.xy), 0.0, 1.0);
    return s.x * s.y;
}

static float4 graded(float t, constant Draw &d, const device Stop *stops) {
    if (d.stops.z == 1) t = fract(t);
    if (d.stops.z == 2) t = 1 - abs(fract(t * 0.5) * 2 - 1);
    const device Stop *s = stops + d.stops.x;
    uint n = d.stops.y;
    bool plain = d.stops.w != 0;
    float4 c;
    if (t <= s[0].at.x) c = s[0].colour;
    else if (t >= s[n - 1].at.x) c = s[n - 1].colour;
    else {
        uint i = 1;
        while (i < n - 1 && t > s[i].at.x) i++;
        float w = s[i].at.x - s[i - 1].at.x;
        float k = w > 0 ? (t - s[i - 1].at.x) / w : 1;
        c = mix(s[i - 1].colour, s[i].colour, k);
    }
    return plain ? float4(c.rgb * c.a, c.a) : c;
}

// For a pixel of a shadow the one of its patch; negative: the middle, which is stretched.
static int along(float x, float from, float to, float corner, float side, float n) {
    if (x < from + corner) return int(x - from);
    if (x >= to - corner) return int(n - (to - x));
    return -int(side) - 1;
}

static float4 brush(float2 p, constant Draw &d, const device Stop *stops, texture2d<float> picture) {
    float2 q = p + 0.5;
    q = float2(d.back.x * q.x + d.back.z * q.y, d.back.y * q.x + d.back.w * q.y) + d.back_at.xy;
    switch (d.what.z) {
    case LINEAR: {
        float2 way = d.to.xy - d.from.xy;
        return graded(dot(q - d.from.xy, way) / max(dot(way, way), 1e-12), d, stops);
    }
    case RADIAL: {
        // The larger t whose circle goes through the point.
        float2 c = d.to.xy - d.from.xy, e = q - d.from.xy;
        float r = d.to.z - d.from.z, a = dot(c, c) - r * r, b = dot(e, c) + d.from.z * r, k = dot(e, e) - d.from.z * d.from.z;
        float t;
        if (abs(a) < 1e-9) { if (abs(b) < 1e-9) return 0; t = 0.5 * k / b; }
        else {
            float s = b * b - a * k;
            if (s < 0) return 0;
            s = sqrt(s);
            t = max((b + s) / a, (b - s) / a);
            if (d.from.z + t * r < 0) t = min((b + s) / a, (b - s) / a);
        }
        return d.from.z + t * r < 0 ? 0 : graded(t, d, stops);
    }
    case SWEEP: {
        float turn = 2 * M_PI_F;
        float2 e = q - d.from.xy;
        return graded(fract((atan2(e.y, e.x) - d.from.z) / turn) * turn / max(d.to.z - d.from.z, 1e-6), d, stops);
    }
    case IMAGE: {
        constexpr sampler s(filter::linear, mip_filter::linear, address::clamp_to_edge);
        float2 size = float2(picture.get_width(), picture.get_height());
        if (d.stops.z == 1) q = fract(q / size) * size;
        float wide = length(d.back.xy);
        return picture.sample(s, q / size, level(log2(max(wide, 1.0)))) * d.colour.a;
    }
    case SHADOW:
    case INSET: {
        bool out = p.x < d.box.x || p.y < d.box.y || p.x >= d.box.z || p.y >= d.box.w;
        float a;
        if (out) a = d.what.z == INSET ? 1 : 0;
        else {
            int x = along(p.x, d.box.x, d.box.z, d.from.x, d.from.z, d.from.w), y = along(p.y, d.box.y, d.box.w, d.from.y, d.from.z, d.from.w);
            // The middle is under the box, or empty.
            if (x < 0 && y < 0 && d.stops.x == 0) a = 0;
            else a = 1 - picture.read(uint2(x < 0 ? -x - 1 : x, y < 0 ? -y - 1 : y)).r;
        }
        float k = a * d.colour.a;
        return float4(d.colour.rgb * k, k);
    }
    default:
        return float4(d.colour.rgb * d.colour.a, d.colour.a);
    }
}

static float covered(float2 p, float area, constant Draw &d) {
    float a = abs(area);
    switch (d.what.y) {
    case BOX: return box_cover(p, d.box);
    case NONZERO: return min(a, 1.0);
    case EVENODD: return 1 - abs(1 - fmod(a, 2.0));
    case OUTSIDE: return 1 - min(a, 1.0);
    default: return 1;
    }
}

// On the page itself and without curved clips, as nearly everything is.
struct Plain { float4 page [[color(0)]]; float area [[color(3)]]; };
fragment Plain cover_plain(Corner in [[stage_in]], Plain o, constant Draw &d [[buffer(0)]], constant View &v [[buffer(1)]], const device Stop *stops [[buffer(2)]],
                           texture2d<float> picture [[texture(0)]]) {
    float2 p = floor(in.at.xy) + v.origin;
    float c = covered(p, o.area, d) * box_cover(p, d.within);
    o.area = 0;
    if (c > 0) {
        float4 b = brush(p, d, stops, picture) * c;
        o.page = b + o.page * (1 - b.a);
    }
    return o;
}

static void put(thread Out &o, uint level, float4 c) {
    if (level == 0) o.page = c + o.page * (1 - c.a);
    else if (level == 1) o.one = c + o.one * (1 - c.a);
    else o.two = c + o.two * (1 - c.a);
}

fragment Out cover(Corner in [[stage_in]], Out o, constant Draw &d [[buffer(0)]], constant View &v [[buffer(1)]], const device Stop *stops [[buffer(2)]],
                   texture2d<float> picture [[texture(0)]]) {
    float2 p = floor(in.at.xy) + v.origin;
    float c = covered(p, o.area, d);
    o.area = 0;
    switch (d.what.x) {
    case CLIP: o.clip *= c; return o;
    case UNCLIP: o.clip = 1; return o;
    // Level 0: the page itself, where only a part of it is drawn anew.
    case OPEN: if (d.what.w == 0) o.page = 0; else if (d.what.w == 1) o.one = 0; else o.two = 0; return o;
    // Empty again: the next group must not bring it once more.
    case CLOSE:
        put(o, d.what.w - 1, (d.what.w == 1 ? o.one : o.two) * d.more.x);
        if (d.what.w == 1) o.one = 0; else o.two = 0;
        return o;
    default: break;
    }
    c *= box_cover(p, d.within) * o.clip;
    if (c > 0) put(o, d.what.w, brush(p, d, stops, picture) * c);
    return o;
}

vertex LetterCorner letter(uint i [[vertex_id]], uint n [[instance_id]], const device Letter *letters [[buffer(0)]], constant View &v [[buffer(1)]]) {
    const device Letter &l = letters[n];
    return { placed(l.place, i, v), float2(i & 1 ? l.source.z : l.source.x, i & 2 ? l.source.w : l.source.y) };
}

fragment Out letter_cover(LetterCorner in [[stage_in]], Out o, constant Draw &d [[buffer(0)]], constant View &v [[buffer(1)]], texture2d<float> letters [[texture(0)]]) {
    float2 p = floor(in.at.xy) + v.origin;
    float c = letters.read(uint2(in.source)).r * box_cover(p, d.within) * o.clip * d.colour.a;
    put(o, d.what.w, float4(d.colour.rgb * c, c));
    return o;
}
