Texture2D texA : register(t0);
Texture2D texB : register(t1);
SamplerState samp : register(s0);

cbuffer CB : register(b0)
{
    float mixv;      // 0 = pure A, 1 = pure B
    float3 _pad;
    float4 uvrect;   // xy = offset, zw = scale (cover crop)
};

struct VSOut
{
    float4 pos : SV_Position;
    float2 uv : TEXCOORD0;
};

VSOut vs(uint id : SV_VertexID)
{
    // Fullscreen triangle, no vertex buffer.
    VSOut o;
    float2 t = float2((id << 1) & 2, id & 2);
    o.pos = float4(t.x * 2.0 - 1.0, 1.0 - t.y * 2.0, 0.0, 1.0);
    o.uv = t;
    return o;
}

float4 ps(VSOut i) : SV_Target
{
    float2 uv = uvrect.xy + i.uv * uvrect.zw;
    float4 a = texA.Sample(samp, uv);
    float4 b = texB.Sample(samp, uv);
    return lerp(a, b, saturate(mixv));
}
