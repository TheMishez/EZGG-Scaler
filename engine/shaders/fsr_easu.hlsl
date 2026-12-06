// EZGG Scaler - AMD FSR 1 EASU (upscale). Appended after common.hlsl at runtime.
// ffx_a.h and ffx_fsr1.h are inserted where marked by the engine (MIT, see vendor/fsr/LICENSE.txt).

#define A_GPU 1
#define A_HLSL 1
#define FSR_EASU_F 1

//@@FFX_A@@

AF4 FsrEasuRF(AF2 p) { return src.GatherRed(linearSampler, p, int2(0, 0)); }
AF4 FsrEasuGF(AF2 p) { return src.GatherGreen(linearSampler, p, int2(0, 0)); }
AF4 FsrEasuBF(AF2 p) { return src.GatherBlue(linearSampler, p, int2(0, 0)); }

//@@FFX_FSR1@@

float4 PS_Easu(VSOut i) : SV_Target
{
    AU4 con0, con1, con2, con3;
    FsrEasuCon(con0, con1, con2, con3,
               srcSize.x, srcSize.y,
               srcSize.x, srcSize.y,
               dstSize.x, dstSize.y);
    AF3 c;
    FsrEasuF(c, OutPixel(i.pos), con0, con1, con2, con3);
    return float4(saturate(c), 1.0);
}
