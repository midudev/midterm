// Coordinates in physical pixels. Premultiplied UNORM blending matching CPU and Metal.
cbuffer View : register(b0) { float2 viewport; };
Texture2D<float> maskAtlas : register(t0);
Texture2D<float4> colorAtlas : register(t1);
Texture2D<float4> picture : register(t2);
SamplerState nearest : register(s0);
SamplerState smoothFilter : register(s1);

float2 corner(uint id) { return float2(id & 1, id >> 1); }
float4 clipPosition(float2 p) { return float4(p / viewport * float2(2, -2) + float2(-1, 1), 0, 1); }

struct Rect {
    float4 position : SV_Position;
    float4 rgba : COLOR0;
    float2 local : TEXCOORD0;
    nointerpolation float3 bounds : TEXCOORD1;
};

Rect rectVS(uint id : SV_VertexID, float4 xywh : TEXCOORD0, float4 rgba : TEXCOORD1, float radius : TEXCOORD2) {
    float2 c = corner(id);
    Rect r;
    r.position = clipPosition(xywh.xy + c * xywh.zw);
    r.rgba = float4(rgba.rgb * rgba.a, rgba.a);
    r.local = (c - .5) * xywh.zw;
    r.bounds = float3(xywh.zw * .5, radius);
    return r;
}

float4 rectPS(Rect r) : SV_Target {
    if (r.bounds.z <= 0) return r.rgba;
    float2 q = abs(r.local) - r.bounds.xy + r.bounds.z;
    float d = length(max(q, 0)) + min(max(q.x, q.y), 0) - r.bounds.z;
    return r.rgba * saturate(.5 - d);
}

struct Glyph {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
    float4 rgba : COLOR0;
    nointerpolation float kind : TEXCOORD1;
};

Glyph glyphVS(uint id : SV_VertexID, float4 xywh : TEXCOORD0, float4 uv : TEXCOORD1,
              float4 rgba : TEXCOORD2, float2 kindAlpha : TEXCOORD3) {
    float2 c = corner(id);
    bool rotated = kindAlpha.x > 3.5;
    Glyph g;
    g.position = clipPosition(xywh.xy + c * xywh.zw);
    g.uv = lerp(uv.xy, uv.zw, rotated ? float2(c.y, 1 - c.x) : c);
    g.rgba = float4(rgba.rgb, lerp(rgba.a, kindAlpha.y, c.x));
    g.kind = rotated ? kindAlpha.x - 4 : kindAlpha.x;
    return g;
}

float4 glyphPS(Glyph g) : SV_Target {
    if (g.kind > 1.5) return picture.SampleLevel(smoothFilter, g.uv, 0) * g.rgba.a;
    if (g.kind > .5) return colorAtlas.SampleLevel(nearest, g.uv, 0) * g.rgba.a;
    float a = maskAtlas.SampleLevel(nearest, g.uv, 0) * g.rgba.a;
    return float4(g.rgba.rgb * a, a);
}
