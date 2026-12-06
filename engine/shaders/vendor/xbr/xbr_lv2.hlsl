/*
   Hyllian's xBR-lv2 Shader

   Copyright (C) 2011-2022 Hyllian - sergiogdb@gmail.com

   Permission is hereby granted, free of charge, to any person obtaining a
   copy of this software and associated documentation files (the
   "Software"), to deal in the Software without restriction, including
   without limitation the rights to use, copy, modify, merge, publish,
   distribute, sublicense, and/or sell copies of the Software, and to permit
   persons to whom the Software is furnished to do so, subject to the
   following conditions:

   The above copyright notice and this permission notice shall be included in
   all copies or substantial portions of the Software.

   THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
   IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
   FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL
   THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
   LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING
   FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
   DEALINGS IN THE SOFTWARE.

   Incorporates some of the ideas from SABR shader. Thanks to Joshua Street.
*/

// HLSL port of xbr-lv2-standalone.slang for EZGG Scaler (single pass, any output size).
// Appended after common.hlsl. Reads `src` at srcSize, writes the dstSize viewport.

#define XBR_EQ_THRESHOLD 0.32
#define XBR_LV2_COEFFICIENT 0.30
#define lv2_cf (XBR_LV2_COEFFICIENT + 2.0)

static const float4 xAo = float4( 1.0, -1.0, -1.0, 1.0 );
static const float4 xBo = float4( 1.0,  1.0, -1.0,-1.0 );
static const float4 xCo = float4( 1.5,  0.5, -0.5, 0.5 );
static const float4 xAx = float4( 1.0, -1.0, -1.0, 1.0 );
static const float4 xBx = float4( 0.5,  2.0, -0.5,-2.0 );
static const float4 xCx = float4( 1.0,  1.0, -0.5, 0.0 );
static const float4 xAy = float4( 1.0, -1.0, -1.0, 1.0 );
static const float4 xBy = float4( 2.0,  0.5, -2.0,-0.5 );
static const float4 xCy = float4( 2.0,  0.0, -1.0, 0.5 );
static const float4 xCi = float4(0.25, 0.25, 0.25, 0.25);
static const float3 xv2f = float3(65536, 256, 1);
static const float3 xY = float3(0.2627, 0.6780, 0.0593);

float4 xLTE(float4 A, float4 B) { return step(A, B); }
float4 xLT(float4 A, float4 B) { return float4(A < B); }
float4 xNOT(float4 A) { return 1.0 - A; }
float4 xdiff(float4 A, float4 B) { return float4(A != B); }
float xdist(float3 A, float3 B) { return dot(abs(A - B), xY); }
float4 xdist4(float4x3 A, float4x3 B)
{
    return float4(xdist(A[0], B[0]), xdist(A[1], B[1]), xdist(A[2], B[2]), xdist(A[3], B[3]));
}
float4 xeq(float4x3 A, float4x3 B) { return step(xdist4(A, B), XBR_EQ_THRESHOLD); }
float4 xneq(float4x3 A, float4x3 B) { return 1.0 - xeq(A, B); }
float4 xwd(float4x3 a, float4x3 b, float4x3 c, float4x3 d, float4x3 e, float4x3 f, float4x3 g, float4x3 h)
{
    return xdist4(a, b) + xdist4(a, c) + xdist4(d, e) + xdist4(d, f) + 4.0 * xdist4(g, h);
}
float3 xT(float2 uv) { return src.SampleLevel(pointSampler, uv, 0).rgb; }

float4 PS_Xbr(VSOut i) : SV_Target
{
    float2 texCoord = i.uv * 1.0001;
    float aa_factor = 2.0 * srcSize.x / dstSize.x;
    float dx = 1.0 / srcSize.x;
    float dy = 1.0 / srcSize.y;

    float4 t1 = texCoord.xxxy + float4(-dx, 0, dx, -2.0 * dy);
    float4 t2 = texCoord.xxxy + float4(-dx, 0, dx, -dy);
    float4 t3 = texCoord.xxxy + float4(-dx, 0, dx, 0);
    float4 t4 = texCoord.xxxy + float4(-dx, 0, dx, dy);
    float4 t5 = texCoord.xxxy + float4(-dx, 0, dx, 2.0 * dy);
    float4 t6 = texCoord.xyyy + float4(-2.0 * dx, -dy, 0, dy);
    float4 t7 = texCoord.xyyy + float4( 2.0 * dx, -dy, 0, dy);

    float2 fp = frac(texCoord * srcSize);

    float3 A1 = xT(t1.xw), B1 = xT(t1.yw), C1 = xT(t1.zw);
    float3 A  = xT(t2.xw), B  = xT(t2.yw), C  = xT(t2.zw);
    float3 D  = xT(t3.xw), E  = xT(t3.yw), F  = xT(t3.zw);
    float3 G  = xT(t4.xw), H  = xT(t4.yw), I  = xT(t4.zw);
    float3 G5 = xT(t5.xw), H5 = xT(t5.yw), I5 = xT(t5.zw);
    float3 A0 = xT(t6.xy), D0 = xT(t6.xz), G0 = xT(t6.xw);
    float3 C4 = xT(t7.xy), F4 = xT(t7.xz), I4 = xT(t7.xw);

    float4x3 b = float4x3(B, D, H, F);
    float4x3 c = float4x3(C, A, G, I);
    float4x3 d = float4x3(D, H, F, B);
    float4x3 e = float4x3(E, E, E, E);
    float4x3 f = float4x3(F, B, D, H);
    float4x3 g = float4x3(G, I, C, A);
    float4x3 h = float4x3(H, F, B, D);
    float4x3 ii = float4x3(I, C, A, G);
    float4x3 i4 = float4x3(I4, C1, A0, G5);
    float4x3 i5 = float4x3(I5, C4, A1, G0);
    float4x3 h5 = float4x3(H5, F4, B1, D0);
    float4x3 f4 = float4x3(F4, B1, D0, H5);

    float4 b_ = mul(b, xv2f);
    float4 c_ = mul(c, xv2f);
    float4 d_ = b_.yzwx;
    float4 e_ = mul(e, xv2f);
    float4 f_ = b_.wxyz;
    float4 g_ = c_.zwxy;
    float4 h_ = b_.zwxy;

    float4 fx   = xAo * fp.y + xBo * fp.x;
    float4 fx_l = xAx * fp.y + xBx * fp.x;
    float4 fx_u = xAy * fp.y + xBy * fp.x;

    float4 irlv0 = xdiff(e_, f_) * xdiff(e_, h_);
    float4 irlv1 = saturate(irlv0 * (xneq(f, b) * xneq(f, c) + xneq(h, d) * xneq(h, g)
        + xeq(e, ii) * (xneq(f, f4) * xneq(f, i4) + xneq(h, h5) * xneq(h, i5)) + xeq(e, g) + xeq(e, c)));
    float4 irlv2l = xdiff(e_, g_) * xdiff(d_, g_);
    float4 irlv2u = xdiff(e_, c_) * xdiff(b_, c_);

    float4 delta  = aa_factor;
    float4 deltaL = float4(0.5, 1.0, 0.5, 1.0) * aa_factor;
    float4 deltaU = deltaL.yxwz;
    float4 fx45i = saturate(0.5 + (fx   - xCo - xCi) / delta);
    float4 fx45  = saturate(0.5 + (fx   - xCo      ) / delta);
    float4 fx30  = saturate(0.5 + (fx_l - xCx      ) / deltaL);
    float4 fx60  = saturate(0.5 + (fx_u - xCy      ) / deltaU);

    float4 wd1 = xwd(e, c, g, ii, h5, f4, h, f);
    float4 wd2 = xwd(h, d, i5, f, i4, b, e, ii);
    float4 d_fg = xdist4(f, g);
    float4 d_hc = xdist4(h, c);

    float4 edri  = xLTE(wd1, wd2) * irlv0;
    float4 edr   = xLT(wd1, wd2) * irlv1 * xNOT(edri.yzwx * edri.wxyz);
    float4 edr_l = xLTE(lv2_cf * d_fg, d_hc) * irlv2l * edr * (xNOT(edri.yzwx) * xeq(e, c));
    float4 edr_u = xLTE(lv2_cf * d_hc, d_fg) * irlv2u * edr * (xNOT(edri.wxyz) * xeq(e, g));

    fx45i = edri  * fx45i;
    fx45  = edr   * fx45;
    fx30  = edr_l * fx30;
    fx60  = edr_u * fx60;

    float4 px = xLTE(xdist4(e, f), xdist4(e, h));
    float4 maximos = max(max(fx30, fx60), max(fx45, fx45i));

    float3 res1 = lerp(E, lerp(H, F, px.x), maximos.x);
    float3 res2 = lerp(E, lerp(B, D, px.z), maximos.z);
    float3 res1a = lerp(res1, res2, step(xdist(E, res1), xdist(E, res2)));
    res1 = lerp(E, lerp(F, B, px.y), maximos.y);
    res2 = lerp(E, lerp(D, H, px.w), maximos.w);
    float3 res1b = lerp(res1, res2, step(xdist(E, res1), xdist(E, res2)));
    float3 res = lerp(res1a, res1b, step(xdist(E, res1a), xdist(E, res1b)));
    return float4(res, 1.0);
}
