// EZGG Scaler - frame generation. Appended after common.hlsl at runtime.
//
// Per real game frame:
//   1. CS_Luma / CS_Down build a luminance pyramid (half res, then halving each level).
//   2. CS_Flow estimates motion coarse-to-fine: for each texel of the CURRENT frame it finds
//      the displacement F such that curr(x) ~= prev(x - F), searching around the upsampled
//      result of the coarser level, with sub-pixel refinement.
//   3. CS_Smooth takes a robust (median) 3x3 filter of the flow to remove outliers.
// Per generated frame:
//   4. PS_Interp warps the previous and current frames to time t along the flow and blends
//      them, falling back to the nearer frame where they disagree (occlusions, HUD edges).

cbuffer FgParams : register(b1)
{
    float2 levelSize;   // size of the level being written
    float2 coarseSize;  // size of the coarser flow level (if hasCoarse)
    int    searchRadius;
    int    hasCoarse;
    float2 fgPad;
};

// ---------------------------------------------------------------------------------------
// Pyramid
// ---------------------------------------------------------------------------------------

Texture2D<float>   lumaIn  : register(t0);
RWTexture2D<float> lumaOut : register(u0);

float Luma(float3 c)
{
    return dot(c, float3(0.299, 0.587, 0.114));
}

// Game frame (t0 = src) -> half-resolution luma. One bilinear tap = 2x2 average.
[numthreads(8, 8, 1)]
void CS_Luma(uint3 id : SV_DispatchThreadID)
{
    if (id.x >= (uint)levelSize.x || id.y >= (uint)levelSize.y) return;
    float2 uv = (float2(id.xy) + 0.5) / levelSize;
    float3 c = src.SampleLevel(linearSampler, uv, 0).rgb;
    // Tone-map HDR highlights so bright areas don't dominate matching.
    c = c / (1.0 + max(c - 1.0, 0.0));
    lumaOut[id.xy] = Luma(c);
}

// Luma level -> next (half) level.
[numthreads(8, 8, 1)]
void CS_Down(uint3 id : SV_DispatchThreadID)
{
    if (id.x >= (uint)levelSize.x || id.y >= (uint)levelSize.y) return;
    int2 p = int2(id.xy) * 2;
    float s = lumaIn.Load(int3(p, 0)) + lumaIn.Load(int3(p + int2(1, 0), 0))
            + lumaIn.Load(int3(p + int2(0, 1), 0)) + lumaIn.Load(int3(p + int2(1, 1), 0));
    lumaOut[id.xy] = s * 0.25;
}

// ---------------------------------------------------------------------------------------
// Motion estimation
// ---------------------------------------------------------------------------------------

Texture2D<float>    flowCurr   : register(t0);
Texture2D<float>    flowPrev   : register(t1);
Texture2D<float2>   flowCoarse : register(t2);
RWTexture2D<float2> flowOut    : register(u0);

float LumaAt(Texture2D<float> t, int2 p)
{
    return t.Load(int3(clamp(p, int2(0, 0), int2(levelSize) - 1), 0));
}

// Bilinear sample of a luma level at a fractional texel position.
float LumaAtF(Texture2D<float> t, float2 p)
{
    float2 uv = (p + 0.5) / levelSize;
    return t.SampleLevel(linearSampler, uv, 0);
}

#define MAX_R 4
#define PATCH 2   // 5x5 patch

[numthreads(8, 8, 1)]
void CS_Flow(uint3 id : SV_DispatchThreadID)
{
    if (id.x >= (uint)levelSize.x || id.y >= (uint)levelSize.y) return;
    int2 x = int2(id.xy);

    float2 base = 0;
    if (hasCoarse)
    {
        float2 uv = (float2(x) + 0.5) / levelSize;
        base = flowCoarse.SampleLevel(linearSampler, uv, 0) * (levelSize / coarseSize);
    }
    int2 ibase = int2(round(base));

    // Current-frame patch (cached).
    float cur[2 * PATCH + 1][2 * PATCH + 1];
    float curMean = 0;
    [unroll] for (int py = -PATCH; py <= PATCH; py++)
        [unroll] for (int px = -PATCH; px <= PATCH; px++)
        {
            float v = LumaAt(flowCurr, x + int2(px, py));
            cur[py + PATCH][px + PATCH] = v;
            curMean += v;
        }
    curMean /= (2 * PATCH + 1) * (2 * PATCH + 1);

    // Flat areas carry no motion information: keep the coarse estimate.
    float contrast = 0;
    [unroll] for (int cy = 0; cy <= 2 * PATCH; cy++)
        [unroll] for (int cx = 0; cx <= 2 * PATCH; cx++)
            contrast += abs(cur[cy][cx] - curMean);

    int r = min(searchRadius, MAX_R);
    float costs[2 * MAX_R + 1][2 * MAX_R + 1];
    float best = 1e9;
    int2 bestD = int2(0, 0);

    for (int dy = -r; dy <= r; dy++)
    {
        for (int dx = -r; dx <= r; dx++)
        {
            int2 d = ibase + int2(dx, dy);
            float sad = 0;
            [unroll] for (int qy = -PATCH; qy <= PATCH; qy++)
                [unroll] for (int qx = -PATCH; qx <= PATCH; qx++)
                    sad += abs(cur[qy + PATCH][qx + PATCH] - LumaAt(flowPrev, x + int2(qx, qy) - d));
            // Gentle bias toward the prediction (and toward zero at the coarsest level),
            // so noise doesn't produce random vectors.
            sad += 0.004 * length(float2(dx, dy));
            costs[dy + MAX_R][dx + MAX_R] = sad;
            if (sad < best)
            {
                best = sad;
                bestD = int2(dx, dy);
            }
        }
    }

    // Also always test "no motion" - keeps HUDs and static scenery perfectly still.
    {
        float sad0 = 0;
        [unroll] for (int qy = -PATCH; qy <= PATCH; qy++)
            [unroll] for (int qx = -PATCH; qx <= PATCH; qx++)
                sad0 += abs(cur[qy + PATCH][qx + PATCH] - LumaAt(flowPrev, x + int2(qx, qy)));
        if (sad0 <= best * 1.02 + 1e-4)
        {
            flowOut[id.xy] = float2(0, 0);
            return;
        }
    }

    // Sub-pixel refinement: fit a parabola through the neighbouring costs on each axis.
    float2 sub = 0;
    if (abs(bestD.x) < r)
    {
        float cl = costs[bestD.y + MAX_R][bestD.x - 1 + MAX_R];
        float cr = costs[bestD.y + MAX_R][bestD.x + 1 + MAX_R];
        float den = cl - 2.0 * best + cr;
        if (den > 1e-5) sub.x = clamp(0.5 * (cl - cr) / den, -0.5, 0.5);
    }
    if (abs(bestD.y) < r)
    {
        float cu = costs[bestD.y - 1 + MAX_R][bestD.x + MAX_R];
        float cd = costs[bestD.y + 1 + MAX_R][bestD.x + MAX_R];
        float den = cu - 2.0 * best + cd;
        if (den > 1e-5) sub.y = clamp(0.5 * (cu - cd) / den, -0.5, 0.5);
    }

    float2 flow = float2(ibase + bestD) + sub;
    if (contrast < 0.02 && hasCoarse) flow = base;
    flowOut[id.xy] = flow;
}

// Component-wise median of a 3x3 neighbourhood.
Texture2D<float2> smoothIn : register(t0);

void Sort2(inout float a, inout float b)
{
    float t = min(a, b);
    b = max(a, b);
    a = t;
}

float Median9(float v[9])
{
    // Partial sorting network (Paeth) - result ends up in v[4].
    Sort2(v[1], v[2]); Sort2(v[4], v[5]); Sort2(v[7], v[8]);
    Sort2(v[0], v[1]); Sort2(v[3], v[4]); Sort2(v[6], v[7]);
    Sort2(v[1], v[2]); Sort2(v[4], v[5]); Sort2(v[7], v[8]);
    Sort2(v[0], v[3]); Sort2(v[5], v[8]); Sort2(v[4], v[7]);
    Sort2(v[3], v[6]); Sort2(v[1], v[4]); Sort2(v[2], v[5]);
    Sort2(v[4], v[7]); Sort2(v[4], v[2]); Sort2(v[6], v[4]);
    Sort2(v[4], v[2]);
    return v[4];
}

[numthreads(8, 8, 1)]
void CS_Smooth(uint3 id : SV_DispatchThreadID)
{
    if (id.x >= (uint)levelSize.x || id.y >= (uint)levelSize.y) return;
    float vx[9];
    float vy[9];
    int k = 0;
    [unroll] for (int y = -1; y <= 1; y++)
        [unroll] for (int x = -1; x <= 1; x++)
        {
            int2 p = clamp(int2(id.xy) + int2(x, y), int2(0, 0), int2(levelSize) - 1);
            float2 f = smoothIn.Load(int3(p, 0));
            vx[k] = f.x;
            vy[k] = f.y;
            k++;
        }
    flowOut[id.xy] = float2(Median9(vx), Median9(vy));
}

// ---------------------------------------------------------------------------------------
// Interpolation (pixel shader, source resolution). t0 = previous frame (src),
// t1 = current frame, t2 = finest flow level.
// ---------------------------------------------------------------------------------------

Texture2D<float4> fgCurr : register(t1);
Texture2D<float2> fgFlow : register(t2);

float3 WarpPrev(float2 uv, float2 duv, float t) { return src.SampleLevel(linearSampler, uv - t * duv, 0).rgb; }
float3 WarpCurr(float2 uv, float2 duv, float t) { return fgCurr.SampleLevel(linearSampler, uv + (1.0 - t) * duv, 0).rgb; }

float4 PS_Interp(VSOut i) : SV_Target
{
    float t = interpT;
    float2 uv = i.uv;

    // 1) Static pixels (HUD, crosshair, scoreboards, UI): identical in both frames ->
    //    show them untouched so they never wobble or smear.
    //    A pixel counts as static when it and its 8 neighbours are unchanged, which keeps
    //    UI exact even right next to a moving scene (where motion vectors blend).
    float3 p0 = src.SampleLevel(pointSampler, uv, 0).rgb;
    float3 c0 = fgCurr.SampleLevel(pointSampler, uv, 0).rgb;
    float staticDiff = 0;
    int2 ip = int2(uv * srcSize);
    [unroll] for (int sy = -1; sy <= 1; sy++)
        [unroll] for (int sx = -1; sx <= 1; sx++)
        {
            int2 q = clamp(ip + int2(sx, sy), int2(0, 0), int2(srcSize) - 1);
            staticDiff = max(staticDiff, abs(Luma(src.Load(int3(q, 0)).rgb) - Luma(fgCurr.Load(int3(q, 0)).rgb)));
        }

    // 2) Motion: the flow field is defined on the current frame, so at object edges the
    //    vector under this pixel can belong to the wrong object. Try the vector here and
    //    the vectors found where it points in each frame, and keep whichever makes the
    //    two warped frames agree best.
    float2 F0 = fgFlow.SampleLevel(linearSampler, uv, 0) * flowScale;
    float2 d0 = F0 / srcSize;
    float2 F1 = fgFlow.SampleLevel(linearSampler, uv - t * d0, 0) * flowScale;
    float2 F2 = fgFlow.SampleLevel(linearSampler, uv + (1.0 - t) * d0, 0) * flowScale;

    float2 cands[3] = { F0, F1, F2 };
    float bestErr = 1e9;
    float3 A = p0;
    float3 B = c0;
    [unroll] for (int k = 0; k < 3; k++)
    {
        float2 d = cands[k] / srcSize;
        float3 a = WarpPrev(uv, d, t);
        float3 b = WarpCurr(uv, d, t);
        float err = abs(Luma(a) - Luma(b)) + 0.002 * length(cands[k] - F0);
        if (err < bestErr)
        {
            bestErr = err;
            A = a;
            B = b;
        }
    }

    // 3) Where the warped frames agree, blend by time. Where they don't (something was
    //    revealed or covered), use the frame that's closer in time.
    float agree = 1.0 - smoothstep(0.04, 0.15, bestErr);
    float3 blended = lerp(A, B, t);
    float3 nearest = t < 0.5 ? A : B;
    float3 c = lerp(nearest, blended, agree);

    // Static pixels win.
    float still = 1.0 - smoothstep(0.002, 0.01, staticDiff);
    c = lerp(c, lerp(p0, c0, t), still);
    return float4(OutClamp(c), 1.0);
}
