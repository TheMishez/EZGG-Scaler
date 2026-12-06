"""Convert an Anime4K mpv GLSL CNN upscaler into EZGG Scaler HLSL pixel shaders.

Each mpv "hook" pass becomes PS_A4K_<n>. Pass inputs are bound in BIND order to
t0..t7 (t0 = `src`, the game frame). All conv passes run at source resolution; the
final Depth-to-Space pass runs at 2x and adds the predicted detail to MAIN.

Usage: python3 convert_anime4k.py <Anime4K_Upscale_CNN_x2_*.glsl> <out.hlsl>
"""
import re
import sys

src_path, out_path = sys.argv[1], sys.argv[2]
text = open(src_path).read()
license_text = text.split("//!DESC")[0].strip()
chunks = ["//!DESC" + c for c in text.split("//!DESC")[1:]]

out = [license_text, "",
       "// Converted for EZGG Scaler by tools/convert_anime4k.py. Do not edit by hand.", "",
       "Texture2D<float4> a4k_t1 : register(t1);",
       "Texture2D<float4> a4k_t2 : register(t2);",
       "Texture2D<float4> a4k_t3 : register(t3);",
       "Texture2D<float4> a4k_t4 : register(t4);",
       "Texture2D<float4> a4k_t5 : register(t5);",
       "Texture2D<float4> a4k_t6 : register(t6);",
       "Texture2D<float4> a4k_t7 : register(t7);",
       "",
       "float4 A4kLoad(Texture2D<float4> t, int2 p)",
       "{",
       "    return t.Load(int3(clamp(p, int2(0, 0), int2(srcSize) - 1), 0));",
       "}",
       ""]
tex_names = ["src", "a4k_t1", "a4k_t2", "a4k_t3", "a4k_t4", "a4k_t5", "a4k_t6", "a4k_t7"]
passes = []

for n, chunk in enumerate(chunks):
    lines = chunk.splitlines()
    desc = lines[0][len("//!DESC "):].strip()
    binds = [l.split()[1] for l in lines if l.startswith("//!BIND")]
    save = [l.split()[1] for l in lines if l.startswith("//!SAVE")][0]
    body = "\n".join(l for l in lines if not l.startswith("//!"))
    passes.append({"desc": desc, "binds": binds, "save": save})
    slot = {name: tex_names[i] for i, name in enumerate(binds)}

    if "Depth-to-Space" in desc:
        # MAIN (t0) + conv2d_last (t1). Output is 2x the source size.
        assert binds == ["MAIN", binds[1]], binds
        out += [f"// {desc}",
                f"float4 PS_A4K_{n}(VSOut i) : SV_Target",
                "{",
                "    int2 op = int2(i.pos.xy);",
                "    int2 lo = op / 2;",
                "    int2 sub = op - lo * 2;",
                f"    float4 last = A4kLoad({slot[binds[1]]}, lo);",
                "    float c = last[sub.y * 2 + sub.x];",
                "    float3 base = src.SampleLevel(linearSampler, i.uv, 0).rgb;",
                "    return float4(OutClamp(base + c), 1.0);",
                "}", ""]
        continue

    # Macros: go_k(x, y) -> texOff, g_k -> tex at pos.
    defs = {}
    for m in re.finditer(r"#define (go_\d+)\(x_off, y_off\) \((.*)\)\s*$", body, re.M):
        defs[m.group(1)] = ("off", m.group(2))
    for m in re.finditer(r"#define (g_\d+) \((.*)\)\s*$", body, re.M):
        defs[m.group(1)] = ("pos", m.group(2))

    def tex_expr(expr):
        def off(m):
            return f"A4kLoad({slot[m.group(1)]}, ip + int2(x_off, y_off))"
        def pos(m):
            return f"A4kLoad({slot[m.group(1)]}, ip)"
        expr = re.sub(r"(\w+?)_texOff\(vec2\(x_off, y_off\)\)", off, expr)
        expr = re.sub(r"(\w+?)_tex\(\w+?_pos\)", pos, expr)
        return expr.replace("0.0)", "0.0)")

    hlsl_defs = []
    for name, (kind, expr) in defs.items():
        e = tex_expr(expr)
        e = e.replace("max(", "max(").replace(", 0.0)", ", 0.0)")
        if kind == "off":
            hlsl_defs.append(f"#define {name}(x_off, y_off) ({e})")
        else:
            hlsl_defs.append(f"#define {name} ({e})")

    hook = body[body.index("vec4 hook()"):]
    hook = hook[hook.index("{") + 1: hook.rindex("}")]
    # mat4(...) * X  ->  mul(X, float4x4(...))   (GLSL column-major == HLSL row-vector mul)
    hook = re.sub(r"mat4\(([^)]*)\) \* (.+?);", r"mul(\2, float4x4(\1));", hook)
    hook = hook.replace("vec4 result", "float4 result").replace("vec4(", "float4(")
    hook = hook.replace("vec2(", "float2(")

    out += [f"// {desc}  (inputs: {', '.join(binds)})"]
    out += hlsl_defs
    out += [f"float4 PS_A4K_{n}(VSOut i) : SV_Target",
            "{",
            "    int2 ip = int2(i.pos.xy);"]
    out += ["    " + l.strip() for l in hook.strip().splitlines() if l.strip()]
    out += ["}"]
    out += [f"#undef {name}" for name in defs]
    out += [""]

# Pass table for the engine (which texture each pass reads/writes).
out.append("// PASS TABLE (read by engine/src/anime4k.rs tests):")
for n, p in enumerate(passes):
    out.append(f"//   {n}: {p['save']} <- {', '.join(p['binds'])}")
open(out_path, "w").write("\n".join(out) + "\n")
print(len(passes), "passes")
for n, p in enumerate(passes):
    print(n, p["save"], "<-", p["binds"])
