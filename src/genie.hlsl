
cbuffer C : register(b0) {
    float2 size; float alpha; float radius;
    float2 win; float sigma; float shadow;
    float drop; float3 pad;
    float2 iconCenter; float inverseReach; float strength;
};
struct V { float2 pos : POSITION; float2 uv : TEXCOORD; };
struct P { float4 pos : SV_POSITION; float2 uv : TEXCOORD; };
P vs(V v) {
    P o;
    o.pos = float4(v.pos.x / size.x * 2.0 - 1.0, 1.0 - v.pos.y / size.y * 2.0, 0.0, 1.0);
    o.uv = v.uv;
    return o;
}
Texture2D tex : register(t0);
SamplerState smp : register(s0);
float box(float2 p, float2 half_, float r) {
    float2 q = abs(p) - half_ + r;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}
float4 ps(P p) : SV_TARGET {
    float2 px = p.uv * win;
    float2 half_ = win * 0.5;
    float d = box(px - half_, half_, radius);
    // Screen-space distance is invariant under the mesh warp and follows
    // the live Dock target. Reuse the snapshot's existing mip chain.
    float2 offset = (p.pos.xy - iconCenter) * inverseReach;
    float q = saturate(1.0 - dot(offset, offset));
    float soft = strength * q * q * (3.0 - 2.0 * q);
    float edge = max(fwidth(d) * (1.0 + 2.0 * soft), 1e-4);
    float inside = saturate(0.5 - d / edge);
    float3 c = tex.SampleBias(smp, saturate(p.uv), 1.70 * soft).rgb;
    float sh = 0.0;
    [branch] if (shadow > 0.0 && inside < 1.0) {
        float ds = box(px - half_ - float2(0.0, drop), half_, radius);
        sh = shadow * (0.5 - 0.5 * tanh(0.8 * ds / sigma)); // a blurred edge, about erfc
    }
    float opacity = alpha * (1.0 - 0.4 * soft * soft);
    return float4(c * inside, inside + (1.0 - inside) * sh) * opacity;
}
