// Windows scRGB: linear Rec.709, 1.0 = 80 nits. No CPU readback.
Texture2D<float4> desktop : register(t0);
float4 vertex(uint i:SV_VertexID) : SV_Position {
    return float4(i==1?3:-1, i==2?-3:1, 0, 1);
}
float4 pq(float4 pos:SV_Position) : SV_Target {
    float3 c=desktop.Load(int3(pos.xy,0)).rgb;
    float3 wide=mul(float3x3(.627404,.329283,.043313,
                             .069097,.919540,.011363,
                             .016391,.088013,.895596),c);
    float3 x=pow(saturate(wide*.008),2610./16384.);
    return float4(pow((3424./4096.+2413./128.*x)/(1.+2392./128.*x),2523./32.),1);
}
float4 sdr(float4 pos:SV_Position) : SV_Target {
    float3 c=max(0,desktop.Load(int3(pos.xy,0)).rgb);
    float peak=max(c.r,max(c.g,c.b));
    // Smooth shoulder for highlights, preserving hue.
    if(peak>.75)c*=(1.-.25/(1.+4.*(peak-.75)))/peak;
    return float4(lerp(12.92*c,1.055*pow(c,1./2.4)-.055,step(.0031308,c)),1);
}

Texture2D<float> luma:register(t1);
Texture2D<float2> chroma:register(t2);
SamplerState bilinear:register(s0);
cbuffer Region : register(b0) { float4 source; float4 params; };
float4 yuv(float4 pos:SV_Position):SV_Target {
    float2 uv=source.xy+pos.xy*source.zw;
    float3 ycc=float3(luma.Sample(bilinear,uv),chroma.Sample(bilinear,uv));
    // NV12 and left-aligned P016 use studio levels. Keep PQ in PQ space.
    ycc=(ycc*params.y-float3(16,128,128))/float3(219,224,224);
    float3 rgb=params.x>0 ? mul(float3x3(1,0,1.4746,1,-.164553,-.571353,1,1.8814,0),ycc)
                         : mul(float3x3(1,0,1.5748,1,-.187324,-.468124,1,1.8556,0),ycc);
    return float4(saturate(rgb),1);
}

// Convert PQ-encoded BT.2020 RGB to left-aligned P010. Use plane views
// when the GPU cannot perform PQ-to-PQ matrix conversion in its video unit.
float luma2020(float3 v) { return dot(v,float3(.2627,.6780,.0593)); }
float p010y(float4 pos:SV_Position):SV_Target {
    float3 rgb=desktop.Sample(bilinear,pos.xy*params.zw).rgb;
    return (64.+round(876.*luma2020(rgb)))*(64./65535.);
}
float2 p010uv(float4 pos:SV_Position):SV_Target {
    float3 rgb=desktop.Sample(bilinear,pos.xy*params.zw*2.).rgb;
    float2 cbcr=(rgb.br-luma2020(rgb))/float2(1.8814,1.4746);
    return (512.+round(896.*cbcr))*(64./65535.);
}
