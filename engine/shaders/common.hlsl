// EZGG Scaler - shared shader code.
// Every pass draws one full-screen triangle into the current viewport.

cbuffer Params : register(b0)
{
    float2 srcSize;    // size of the input texture in pixels
    float2 dstSize;    // size of the output viewport in pixels
    float2 dstOffset;  // top-left of the viewport inside the render target
    float  rcasStops;  // FSR RCAS sharpness in stops (0 = max)
    float  hdrOn;      // 1 = scRGB linear (values above 1.0 are real highlights)
    float  uiScale;    // brightness multiplier for our own UI (cursor, FPS) in HDR
    float  interpT;    // frame generation: position between previous (0) and current (1)
    float2 flowScale;  // frame generation: flow texture -> source pixel scale
};

Texture2D<float4> src : register(t0);
SamplerState pointSampler  : register(s0);
SamplerState linearSampler : register(s1);

struct VSOut
{
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};

VSOut VSMain(uint id : SV_VertexID)
{
    VSOut o;
    float2 uv = float2((id << 1) & 2, id & 2);
    o.uv  = uv;
    o.pos = float4(uv * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
    return o;
}

// Clamp a colour for output: 0..1 in SDR, only negatives removed in HDR.
float3 OutClamp(float3 c)
{
    return hdrOn > 0.5 ? max(c, 0.0) : saturate(c);
}

// Integer pixel position inside the current viewport.
uint2 OutPixel(float4 svPos)
{
    return uint2(svPos.xy - dstOffset);
}
