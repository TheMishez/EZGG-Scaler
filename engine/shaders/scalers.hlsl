// EZGG Scaler - classic scaling filters. Appended to common.hlsl at runtime.

float4 PS_Nearest(VSOut i) : SV_Target
{
    return float4(src.SampleLevel(pointSampler, i.uv, 0).rgb, 1.0);
}

float4 PS_Bilinear(VSOut i) : SV_Target
{
    return float4(src.SampleLevel(linearSampler, i.uv, 0).rgb, 1.0);
}

// Sharp bilinear: nearest-neighbour inside each source pixel, a thin bilinear seam
// at the edges. Keeps pixel art crisp without uneven pixel widths at odd scales.
float4 PS_SharpBilinear(VSOut i) : SV_Target
{
    float2 texel = i.uv * srcSize;
    float2 texelFloor = floor(texel);
    float2 s = frac(texel);
    float2 scale = max(floor(dstSize / srcSize), 1.0);
    float2 regionRange = 0.5 - 0.5 / scale;
    float2 centerDist = s - 0.5;
    float2 f = (centerDist - clamp(centerDist, -regionRange, regionRange)) * scale + 0.5;
    float2 uv = (texelFloor + f) / srcSize;
    return float4(src.SampleLevel(linearSampler, uv, 0).rgb, 1.0);
}

// Catmull-Rom bicubic in 9 bilinear taps.
float4 PS_Bicubic(VSOut i) : SV_Target
{
    float2 samplePos = i.uv * srcSize;
    float2 texPos1 = floor(samplePos - 0.5) + 0.5;
    float2 f = samplePos - texPos1;

    float2 w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    float2 w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    float2 w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    float2 w3 = f * f * (-0.5 + 0.5 * f);

    float2 w12 = w1 + w2;
    float2 offset12 = w2 / w12;

    float2 t0  = (texPos1 - 1.0) / srcSize;
    float2 t3  = (texPos1 + 2.0) / srcSize;
    float2 t12 = (texPos1 + offset12) / srcSize;

    float3 r = 0;
    r += src.SampleLevel(linearSampler, float2(t0.x,  t0.y),  0).rgb * w0.x  * w0.y;
    r += src.SampleLevel(linearSampler, float2(t12.x, t0.y),  0).rgb * w12.x * w0.y;
    r += src.SampleLevel(linearSampler, float2(t3.x,  t0.y),  0).rgb * w3.x  * w0.y;
    r += src.SampleLevel(linearSampler, float2(t0.x,  t12.y), 0).rgb * w0.x  * w12.y;
    r += src.SampleLevel(linearSampler, float2(t12.x, t12.y), 0).rgb * w12.x * w12.y;
    r += src.SampleLevel(linearSampler, float2(t3.x,  t12.y), 0).rgb * w3.x  * w12.y;
    r += src.SampleLevel(linearSampler, float2(t0.x,  t3.y),  0).rgb * w0.x  * w3.y;
    r += src.SampleLevel(linearSampler, float2(t12.x, t3.y),  0).rgb * w12.x * w3.y;
    r += src.SampleLevel(linearSampler, float2(t3.x,  t3.y),  0).rgb * w3.x  * w3.y;
    return float4(OutClamp(r), 1.0);
}

// Lanczos-3 with anti-ringing (clamped to the 2x2 nearest source pixels).
float LanczosWeight(float x)
{
    x = abs(x);
    if (x < 1e-5) return 1.0;
    if (x >= 3.0) return 0.0;
    float px = 3.14159265 * x;
    return 3.0 * sin(px) * sin(px / 3.0) / (px * px);
}

float4 PS_Lanczos(VSOut i) : SV_Target
{
    float2 pos = i.uv * srcSize - 0.5;
    float2 base = floor(pos);
    float2 f = pos - base;
    int2 ibase = int2(base);
    int2 maxPos = int2(srcSize) - 1;

    float3 sum = 0;
    float wsum = 0;
    float3 lo = 1e9;
    float3 hi = -1e9;

    [unroll] for (int y = -2; y <= 3; y++)
    {
        float wy = LanczosWeight((float)y - f.y);
        [unroll] for (int x = -2; x <= 3; x++)
        {
            float w = LanczosWeight((float)x - f.x) * wy;
            int2 p = clamp(ibase + int2(x, y), int2(0, 0), maxPos);
            float3 c = src.Load(int3(p, 0)).rgb;
            sum += c * w;
            wsum += w;
            if (x >= 0 && x <= 1 && y >= 0 && y <= 1)
            {
                lo = min(lo, c);
                hi = max(hi, c);
            }
        }
    }
    float3 c = sum / max(wsum, 1e-5);
    return float4(clamp(c, lo, hi), 1.0);
}

// Final pass when sharpening is off: 1:1 copy into the letterboxed viewport.
float4 PS_Copy(VSOut i) : SV_Target
{
    return float4(src.Load(int3(OutPixel(i.pos), 0)).rgb, 1.0);
}

// Cursor sprite, drawn with alpha blending into a viewport the size of the cursor.
float4 PS_Cursor(VSOut i) : SV_Target
{
    float4 c = src.SampleLevel(pointSampler, i.uv, 0);
    return float4(c.rgb * uiScale, c.a);
}

// FPS counter. srcSize.x = first value, srcSize.y = its digit count; dstOffset is unused
// here so rcasStops = second value (0 = none) and interpT = its digit count. A '/' glyph
// separates the two ("base/output" when frame generation is on).
// Box is (4*n+1) x 7 cells where n = total glyphs.
static const uint DIGITS[11] = {
    0x7b6f, 0x2c97, 0x73e7, 0x73cf, 0x5bc9, 0x79cf, 0x79ef, 0x7292, 0x7bef, 0x7bcf, 0x12a4
};

float4 PS_Fps(VSOut i) : SV_Target
{
    uint a = (uint)srcSize.x;
    uint na = max((uint)srcSize.y, 1u);
    uint b = (uint)rcasStops;
    uint nb = (uint)interpT;
    uint n = nb > 0 ? na + 1 + nb : na;
    float2 grid = float2(4.0 * n + 1.0, 7.0);
    int2 cell = int2(floor(i.uv * grid));
    int x = cell.x - 1;
    int y = cell.y - 1;
    float4 bg = float4(0.0, 0.0, 0.0, 0.55);
    if (x < 0 || y < 0 || y > 4 || x >= (int)(4 * n)) return bg;
    uint idx = (uint)x / 4;
    uint col = (uint)x % 4;
    if (col == 3) return bg;
    uint glyph;
    if (idx < na)
    {
        uint div = 1;
        [loop] for (uint k = idx + 1; k < na; k++) div *= 10;
        glyph = (a / div) % 10;
    }
    else if (idx == na)
    {
        glyph = 10; // '/'
    }
    else
    {
        uint j = idx - na - 1;
        uint div = 1;
        [loop] for (uint k = j + 1; k < nb; k++) div *= 10;
        glyph = (b / div) % 10;
    }
    uint bit = 14 - ((uint)y * 3 + col);
    bool on = (DIGITS[glyph] >> bit) & 1;
    // dstOffset.x selects the colour: 0 = EZGG yellow, 1 = EZGG grey.
    float3 tint = dstOffset.x > 0.5 ? float3(0.686, 0.686, 0.686) : float3(0.996, 0.808, 0.071);
    return on ? float4(tint * uiScale, 1.0) : bg;
}

// Frame-time graph. t0 = Count x 1 R32 texture of frame times (ms), oldest first.
// srcSize.x = graph ceiling (ms), srcSize.y = count, rcasStops = target frame time line.
Texture2D<float> graphData : register(t0);

float4 PS_Graph(VSOut i) : SV_Target
{
    float4 bg = float4(0.0, 0.0, 0.0, 0.55);
    uint count = max((uint)srcSize.y, 1u);
    uint idx = min((uint)(i.uv.x * count), count - 1);
    float ms = graphData.Load(int3(idx, 0, 0));
    float level = (1.0 - i.uv.y) * srcSize.x;   // ms at this pixel row
    float px = srcSize.x / dstSize.y;           // ms per pixel
    if (rcasStops > 0 && abs(level - rcasStops) < px * 0.5)
        return float4(float3(0.686, 0.686, 0.686) * uiScale, 0.9);  // target line
    if (level <= ms)
    {
        // Spikes over twice the target turn red.
        float3 col = (rcasStops > 0 && ms > 2.0 * rcasStops) ? float3(1.0, 0.3, 0.37)
                                                              : float3(0.996, 0.808, 0.071);
        return float4(col * uiScale, 1.0);
    }
    return bg;
}
