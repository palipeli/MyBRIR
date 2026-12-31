// The bars and the two levels of the menu bar's menu, all in one draw. Places and sizes are pixels, from below.
using namespace metal;

struct Shape {
    float4 at [[position]];
    float2 middle [[flat]];
    float2 half_size [[flat]];
    float radius [[flat]];
};

vertex Shape shape(uint n [[vertex_id]], uint i [[instance_id]], constant float4 *rects [[buffer(0)]], constant float4 &size [[buffer(1)]]) {
    float4 r = rects[i];
    // One pixel more on each side, for soft edges.
    float2 p = r.xy - 1.0 + float2(n & 1, n >> 1) * (r.zw + 2.0);
    Shape s;
    s.at = float4(2.0 * p / size.xy - 1.0, 0.0, 1.0);
    s.middle = float2(r.x + 0.5 * r.z, size.y - r.y - 0.5 * r.w);
    s.half_size = 0.5 * r.zw;
    // The last two are the levels: round ends.
    s.radius = i < uint(size.z) ? 0.0 : min(s.half_size.x, s.half_size.y);
    return s;
}

fragment float4 colour(Shape s [[stage_in]], constant float4 &c [[buffer(0)]]) {
    float2 d = abs(s.at.xy - s.middle) - s.half_size + s.radius;
    float far = length(max(d, 0.0)) + min(max(d.x, d.y), 0.0) - s.radius;
    return c * saturate(0.5 - far);
}
