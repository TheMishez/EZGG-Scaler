// EZGG Scaler - AMD FSR 1 RCAS (sharpen). Runs as the final pass after any scaler.
// ffx_a.h and ffx_fsr1.h are inserted where marked by the engine (MIT, see vendor/fsr/LICENSE.txt).

#define A_GPU 1
#define A_HLSL 1
#define FSR_RCAS_F 1
#define FSR_RCAS_DENOISE 1

//@@FFX_A@@

AF4 FsrRcasLoadF(ASU2 p)
{
    int2 maxPos = int2(srcSize) - 1;
    return src.Load(int3(clamp(p, int2(0, 0), maxPos), 0));
}
void FsrRcasInputF(inout AF1 r, inout AF1 g, inout AF1 b) {}

//@@FFX_FSR1@@

float4 PS_Rcas(VSOut i) : SV_Target
{
    AU4 con;
    FsrRcasCon(con, rcasStops);
    AF1 r, g, b;
    FsrRcasF(r, g, b, OutPixel(i.pos), con);
    return float4(OutClamp(AF3(r, g, b)), 1.0);
}
