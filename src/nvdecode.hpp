#pragma once
// Included in namespace lab, after Profile. Driver imports stay optional.
#include "yuv.h"
struct DriverLibrary {
    HMODULE module;
    explicit DriverLibrary(const wchar_t* file):module(LoadLibraryExW(file,nullptr,LOAD_LIBRARY_SEARCH_SYSTEM32)){
        if(!module)throw std::runtime_error("GPU driver component unavailable");
    }
    ~DriverLibrary(){FreeLibrary(module);}
    DriverLibrary(const DriverLibrary&)=delete;
    template<class F> F* get(const char* name){
        auto fn=GetProcAddress(module,name);
        if(!fn)throw std::runtime_error("Unsupported video driver");
        return reinterpret_cast<F*>(fn);
    }
};
class NvDecode {
    friend class Decoder;
    DriverLibrary cuda{L"nvcuda.dll"},video{L"nvcuvid.dll"};
#define DRIVER(lib,fn) t##fn* fn=lib.get<t##fn>(#fn)
    DRIVER(cuda,cuInit);
    DRIVER(cuda,cuD3D11GetDevice);
    DRIVER(cuda,cuCtxCreate_v2);
    DRIVER(cuda,cuCtxDestroy_v2);
    DRIVER(cuda,cuGraphicsD3D11RegisterResource);
    DRIVER(cuda,cuGraphicsUnregisterResource);
    DRIVER(cuda,cuGraphicsMapResources);
    DRIVER(cuda,cuGraphicsUnmapResources);
    DRIVER(cuda,cuGraphicsSubResourceGetMappedArray);
    DRIVER(cuda,cuMemcpy2D_v2);
    DRIVER(video,cuvidCreateDecoder);
    DRIVER(video,cuvidDestroyDecoder);
    DRIVER(video,cuvidCreateVideoParser);
    DRIVER(video,cuvidDestroyVideoParser);
    DRIVER(video,cuvidParseVideoData);
    DRIVER(video,cuvidDecodePicture);
    DRIVER(video,cuvidMapVideoFrame64);
    DRIVER(video,cuvidUnmapVideoFrame64);
#undef DRIVER
    Device& d;
    Profile p;
    CUcontext context=nullptr;
    CUvideodecoder decoder=nullptr;
    CUvideoparser parser=nullptr;
    CUgraphicsResource resources[2]{};
    Texture planes[2];
    ComPtr<ID3D11ShaderResourceView> views[2];
    ComPtr<ID3D11VertexShader> vs;
    ComPtr<ID3D11PixelShader> ps;
    ComPtr<ID3D11Buffer> constants;
    ComPtr<ID3D11SamplerState> sampler;
    int picture=-1;
    UINT codedW=0,codedH=0;
    cudaVideoCodec type()const{return (p.mode&3)==1?cudaVideoCodec_HEVC:cudaVideoCodec_AV1;}
    static int CUDAAPI sequence(void* ptr,CUVIDEOFORMAT* f){
        auto& self=*static_cast<NvDecode*>(ptr);
        const auto& p=self.p;
        if(f->codec!=self.type()||f->chroma_format!=cudaVideoChromaFormat_420||
           f->bit_depth_luma_minus8!=(p.hdr()?2:0)||f->bit_depth_chroma_minus8!=f->bit_depth_luma_minus8||
           f->coded_width<p.w||f->coded_height<p.h||f->coded_width>p.w+127||f->coded_height>p.h+127||
           f->min_num_decode_surfaces>24||!f->progressive_sequence)return 0;
        if(self.decoder)return self.codedW==f->coded_width&&self.codedH==f->coded_height;
        CUVIDDECODECREATEINFO info{};
        info.CodecType=f->codec;
        info.ChromaFormat=f->chroma_format;
        info.OutputFormat=p.hdr()?cudaVideoSurfaceFormat_P016:cudaVideoSurfaceFormat_NV12;
        info.bitDepthMinus8=f->bit_depth_luma_minus8;
        info.DeinterlaceMode=cudaVideoDeinterlaceMode_Weave;
        info.ulWidth=self.codedW=f->coded_width;
        info.ulHeight=self.codedH=f->coded_height;
        info.display_area.right=short(p.w);
        info.display_area.bottom=short(p.h);
        info.ulTargetWidth=p.w;
        info.ulTargetHeight=p.h;
        info.ulNumOutputSurfaces=1;
        info.ulNumDecodeSurfaces=std::max(2u,UINT(f->min_num_decode_surfaces));
        info.ulCreationFlags=cudaVideoCreate_PreferCUVID;
        return self.cuvidCreateDecoder(&self.decoder,&info)==CUDA_SUCCESS?int(info.ulNumDecodeSurfaces):0;
    }
    static int CUDAAPI decode(void* ptr,CUVIDPICPARAMS* pic){
        auto& self=*static_cast<NvDecode*>(ptr);
        return self.decoder&&self.cuvidDecodePicture(self.decoder,pic)==CUDA_SUCCESS;
    }
    static int CUDAAPI display(void* ptr,CUVIDPARSERDISPINFO* frame){
        if(!frame)return 0;
        static_cast<NvDecode*>(ptr)->picture=frame->picture_index;
        return 1;
    }
    static void require(CUresult r,const char* stage){
        if(r!=CUDA_SUCCESS)throw std::runtime_error(std::string(stage)+" CUDA "+std::to_string(int(r)));
    }
public:
    NvDecode(Device& dev,Profile cfg):d(dev),p(cfg){}
    void start(){
        require(cuInit(0),"CUDA init");
        CUdevice id;
        require(cuD3D11GetDevice(&id,d.screen.gpu.Get()),"CUDA adapter");
        require(cuCtxCreate_v2(&context,CU_CTX_SCHED_BLOCKING_SYNC,id),"CUDA context");
        CUVIDPARSERPARAMS spec{};
        spec.CodecType=type();
        spec.ulMaxNumDecodeSurfaces=1;
        spec.ulMaxDisplayDelay=0;
        spec.pUserData=this;
        spec.pfnSequenceCallback=sequence;
        spec.pfnDecodePicture=decode;
        spec.pfnDisplayPicture=display;
        require(cuvidCreateVideoParser(&parser,&spec),"NVDEC parser");
        for(int i=0;i<2;i++){
            const auto fmt=p.hdr()?(i?DXGI_FORMAT_R16G16_UNORM:DXGI_FORMAT_R16_UNORM):
                                    (i?DXGI_FORMAT_R8G8_UNORM:DXGI_FORMAT_R8_UNORM);
            planes[i]=d.surface(p.w>>i,p.h>>i,fmt,D3D11_BIND_SHADER_RESOURCE);
            check(d.gpu->CreateShaderResourceView(planes[i].Get(),nullptr,&views[i]),"NVDEC texture");
            require(cuGraphicsD3D11RegisterResource(&resources[i],planes[i].Get(),0),"CUDA/D3D11 interop");
        }
        check(d.gpu->CreateVertexShader(adou_vertex,sizeof(adou_vertex),nullptr,&vs),"NVDEC vertex");
        check(d.gpu->CreatePixelShader(adou_yuv,sizeof(adou_yuv),nullptr,&ps),"NVDEC shader");
        D3D11_BUFFER_DESC desc{};
        desc.ByteWidth=32;desc.BindFlags=D3D11_BIND_CONSTANT_BUFFER;
        check(d.gpu->CreateBuffer(&desc,nullptr,&constants),"NVDEC region");
        D3D11_SAMPLER_DESC filter{};
        filter.Filter=D3D11_FILTER_MIN_MAG_MIP_LINEAR;
        filter.AddressU=filter.AddressV=filter.AddressW=D3D11_TEXTURE_ADDRESS_CLAMP;
        filter.ComparisonFunc=D3D11_COMPARISON_NEVER;
        check(d.gpu->CreateSamplerState(&filter,&sampler),"NVDEC sampler");
    }
    ~NvDecode(){
        if(parser)cuvidDestroyVideoParser(parser);
        if(decoder)cuvidDestroyDecoder(decoder);
        for(auto r:resources)if(r)cuGraphicsUnregisterResource(r);
        if(context)cuCtxDestroy_v2(context);
    }
    bool expand(const uint8_t* bytes,UINT size){
        CUVIDSOURCEDATAPACKET pkt{};
        pkt.payload=bytes;pkt.payload_size=size;pkt.flags=CUVID_PKT_ENDOFPICTURE;
        picture=-1;
        require(cuvidParseVideoData(parser,&pkt),"NVDEC bitstream");
        if(picture<0||!decoder)return false;
        CUVIDPROCPARAMS params{};
        params.progressive_frame=1;
        unsigned long long address=0;
        unsigned pitch=0;
        require(cuvidMapVideoFrame64(decoder,picture,&address,&pitch,&params),"NVDEC output");
        auto status=cuGraphicsMapResources(2,resources,nullptr);
        if(status==CUDA_SUCCESS){
            for(int i=0;i<2;i++){
                CUDA_MEMCPY2D op{};
                op.srcMemoryType=CU_MEMORYTYPE_DEVICE;
                op.srcDevice=address+size_t(i)*pitch*p.h;
                op.srcPitch=pitch;
                op.dstMemoryType=CU_MEMORYTYPE_ARRAY;
                op.WidthInBytes=p.w*(p.hdr()?2:1);
                op.Height=p.h>>i;
                status=cuGraphicsSubResourceGetMappedArray(&op.dstArray,resources[i],0,0);
                if(status!=CUDA_SUCCESS)break;
                status=cuMemcpy2D_v2(&op);
                if(status!=CUDA_SUCCESS)break;
            }
            auto released=cuGraphicsUnmapResources(2,resources,nullptr);
            if(status==CUDA_SUCCESS)status=released;
        }
        cuvidUnmapVideoFrame64(decoder,address);
        require(status,"NVDEC GPU copy");
        return true;
    }
    void draw(ID3D11Texture2D* back,RECT r,UINT w,UINT h){
        if(!r.right)r={0,0,LONG(p.w),LONG(p.h)};
        const float values[]={float(r.left)/p.w,float(r.top)/p.h,float(r.right-r.left)/p.w/w,
            float(r.bottom-r.top)/p.h/h,float(p.hdr()),p.hdr()?65535.f/256:255.f,0,0};
        ComPtr<ID3D11RenderTargetView> target;
        check(d.gpu->CreateRenderTargetView(back,nullptr,&target),"NVDEC output target");
        auto c=d.context.Get();
        c->UpdateSubresource(constants.Get(),0,nullptr,values,0,0);
        D3D11_VIEWPORT vp{0,0,float(w),float(h),0,1};
        c->RSSetViewports(1,&vp);
        c->OMSetRenderTargets(1,target.GetAddressOf(),nullptr);
        c->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        c->VSSetShader(vs.Get(),nullptr,0);
        c->PSSetShader(ps.Get(),nullptr,0);
        c->PSSetConstantBuffers(0,1,constants.GetAddressOf());
        c->PSSetSamplers(0,1,sampler.GetAddressOf());
        ID3D11ShaderResourceView* inputs[]={views[0].Get(),views[1].Get()};
        c->PSSetShaderResources(1,2,inputs);
        c->Draw(3,0);
        ID3D11ShaderResourceView* empty[2]{};
        c->PSSetShaderResources(1,2,empty);
        c->OMSetRenderTargets(0,nullptr,nullptr);
    }
};
