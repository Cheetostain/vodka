// First stages for quad_mask_hardware.rs: one triangle over the whole target, at the draw's depth.
//   dxc -T vs_6_0 -E vs -Fo vs.dxil first.hlsl
//   dxc -T ms_6_5 -E ms -Fo ms.dxil first.hlsl
cbuffer Draw : register(b1) { float depth; };

float4 corner(uint i) { return float4(i == 1 ? 3.0 : -1.0, i == 2 ? -3.0 : 1.0, depth, 1.0); }

float4 vs(uint i : SV_VertexID) : SV_Position { return corner(i); }

struct Vertex { float4 position : SV_Position; };

[outputtopology("triangle")]
[numthreads(1, 1, 1)]
void ms(out vertices Vertex v[3], out indices uint3 t[1])
{
    SetMeshOutputCounts(3, 1);
    for (uint i = 0; i < 3; i++) v[i].position = corner(i);
    t[0] = uint3(0, 1, 2);
}
