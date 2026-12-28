#pragma once
#include "platform.hpp"
#include <wrl/implements.h>
#include "ffnvcodec/nvEncodeAPI.h"
#include "ffnvcodec/dynlink_cuda.h"
#include "ffnvcodec/dynlink_nvcuvid.h"

namespace lab {
using Texture=ComPtr<ID3D11Texture2D>;
struct Profile {
    UINT w,h,rate,bitrate,mode;
    bool hdr()const{return (mode&4)!=0;}
    GUID compressed()const{return !mode?MFVideoFormat_H264:(mode&3)==1?MFVideoFormat_HEVC:MFVideoFormat_AV1;}
    GUID raw()const{return hdr()?MFVideoFormat_P010:MFVideoFormat_NV12;}
    DXGI_FORMAT pixels()const{return hdr()?DXGI_FORMAT_P010:DXGI_FORMAT_NV12;}
    DXGI_FORMAT rgb()const{return hdr()?DXGI_FORMAT_R10G10B10A2_UNORM:DXGI_FORMAT_B8G8R8A8_UNORM;}
    Profile(UINT width,UINT height,UINT fps,UINT bits,UINT codec=0)
        :w(width),h(height),rate(fps),bitrate(bits),mode(codec){
        if(mode!=0&&mode!=1&&mode!=2&&mode!=5&&mode!=6)throw std::runtime_error("Invalid codec");
        if(w<160||w>3840||h<90||h>2160||(w|h)&1||rate<10||rate>120||
           bitrate<200000||bitrate>50000000)throw std::runtime_error("Invalid video profile");
    }
};
struct Image {
    Texture surface;
    UINT plane=0;
    ComPtr<IMFSample> lease;
};
#include "vertex.h"
#include "p010y.h"
#include "p010uv.h"
class P010Pass {
    Device& d;
    UINT w,h;
    ComPtr<ID3D11VertexShader> vs;
    ComPtr<ID3D11PixelShader> ps[2];
    ComPtr<ID3D11Buffer> region;
    ComPtr<ID3D11SamplerState> filter;
public:
    P010Pass(Device& dev,UINT width,UINT height):d(dev),w(width),h(height){
        check(d.gpu->CreateVertexShader(adou_vertex,sizeof(adou_vertex),nullptr,&vs),"P010 vertex");
        check(d.gpu->CreatePixelShader(adou_p010y,sizeof(adou_p010y),nullptr,&ps[0]),"P010 Y");
        check(d.gpu->CreatePixelShader(adou_p010uv,sizeof(adou_p010uv),nullptr,&ps[1]),"P010 UV");
        D3D11_SAMPLER_DESC samp{};
        samp.Filter=D3D11_FILTER_MIN_MAG_MIP_LINEAR;
        samp.ComparisonFunc=D3D11_COMPARISON_NEVER;
        samp.AddressU=samp.AddressV=samp.AddressW=D3D11_TEXTURE_ADDRESS_CLAMP;
        check(d.gpu->CreateSamplerState(&samp,&filter),"P010 filtering");
        const float params[]={0,0,0,0,0,0,1.f/w,1.f/h};
        D3D11_BUFFER_DESC desc{};
        desc.ByteWidth=32;desc.BindFlags=D3D11_BIND_CONSTANT_BUFFER;
        D3D11_SUBRESOURCE_DATA initial{params,0,0};
        check(d.gpu->CreateBuffer(&desc,&initial,&region),"P010 dimensions");
    }
    void draw(ID3D11Texture2D* src,ID3D11Texture2D* dst){
        ComPtr<ID3D11ShaderResourceView> input;
        check(d.gpu->CreateShaderResourceView(src,nullptr,&input),"PQ source");
        auto c=d.context.Get();
        c->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        c->VSSetShader(vs.Get(),nullptr,0);
        c->PSSetConstantBuffers(0,1,region.GetAddressOf());
        c->PSSetSamplers(0,1,filter.GetAddressOf());
        c->PSSetShaderResources(0,1,input.GetAddressOf());
        for(int i=0;i<2;i++){
            D3D11_RENDER_TARGET_VIEW_DESC plane{};
            plane.ViewDimension=D3D11_RTV_DIMENSION_TEXTURE2D;
            plane.Format=i?DXGI_FORMAT_R16G16_UNORM:DXGI_FORMAT_R16_UNORM;
            ComPtr<ID3D11RenderTargetView> target;
            check(d.gpu->CreateRenderTargetView(dst,&plane,&target),"P010 plane");
            D3D11_VIEWPORT vp{0,0,float(w>>i),float(h>>i),0,1};
            c->RSSetViewports(1,&vp);
            c->OMSetRenderTargets(1,target.GetAddressOf(),nullptr);
            c->PSSetShader(ps[i].Get(),nullptr,0);
            c->Draw(3,0);
        }
        ID3D11ShaderResourceView* empty=nullptr;
        c->PSSetShaderResources(0,1,&empty);
        c->OMSetRenderTargets(0,nullptr,nullptr);
    }
};
class Blitter {
    std::unique_ptr<P010Pass> p010;
    ComPtr<ID3D11VideoDevice> vd;
    ComPtr<ID3D11VideoContext> vc;
    ComPtr<ID3D11VideoProcessorEnumerator> en;
    ComPtr<ID3D11VideoProcessor> processor;
public:
    Blitter(Device& d,UINT iw,UINT ih,UINT ow,UINT oh,UINT fps,bool toRgb,bool hdr=false){
        if(hdr&&!toRgb){p010=std::make_unique<P010Pass>(d,ow,oh);return;}
        check(d.gpu.As(&vd),"Video device");
        check(d.context.As(&vc),"Video context");
        D3D11_VIDEO_PROCESSOR_CONTENT_DESC info{};
        info.InputFrameFormat=D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE;
        info.InputFrameRate=info.OutputFrameRate={fps,1};
        info.InputWidth=iw;info.InputHeight=ih;info.OutputWidth=ow;info.OutputHeight=oh;
        info.Usage=D3D11_VIDEO_USAGE_PLAYBACK_NORMAL;
        check(vd->CreateVideoProcessorEnumerator(&info,&en),"Video format");
        check(vd->CreateVideoProcessor(en.Get(),0,&processor),"Video processor");
        auto p=processor.Get();
        vc->VideoProcessorSetStreamAutoProcessingMode(p,0,FALSE);
        vc->VideoProcessorSetStreamFrameFormat(p,0,D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
        RECT src{0,0,LONG(iw),LONG(ih)},dst{0,0,LONG(ow),LONG(oh)};
        vc->VideoProcessorSetStreamSourceRect(p,0,TRUE,&src);
        vc->VideoProcessorSetStreamDestRect(p,0,TRUE,&dst);
        if(hdr){
            ComPtr<ID3D11VideoContext1> ctx;
            ComPtr<ID3D11VideoProcessorEnumerator1> formats;
            check(vc.As(&ctx),"HDR processor");
            check(en.As(&formats),"HDR formats");
            const auto rgb=DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
            const auto yuv=DXGI_COLOR_SPACE_YCBCR_STUDIO_G2084_LEFT_P2020;
            const auto rgbFmt=DXGI_FORMAT_R10G10B10A2_UNORM;
            BOOL supported=FALSE;
            check(formats->CheckVideoProcessorFormatConversion(toRgb?DXGI_FORMAT_P010:rgbFmt,toRgb?yuv:rgb,
                    toRgb?rgbFmt:DXGI_FORMAT_P010,toRgb?rgb:yuv,&supported),"HDR conversion");
            if(!supported)throw std::runtime_error("HDR conversion unavailable");
            ctx->VideoProcessorSetStreamColorSpace1(p,0,toRgb?yuv:rgb);
            ctx->VideoProcessorSetOutputColorSpace1(p,toRgb?rgb:yuv);
            return;
        }
        D3D11_VIDEO_PROCESSOR_COLOR_SPACE rgb{},yuv{};
        rgb.RGB_Range=0;rgb.Nominal_Range=2;
        yuv.YCbCr_Matrix=1;yuv.Nominal_Range=1;
        vc->VideoProcessorSetStreamColorSpace(p,0,toRgb?&yuv:&rgb);
        vc->VideoProcessorSetOutputColorSpace(p,toRgb?&rgb:&yuv);
    }
    void crop(const RECT& r){
        vc->VideoProcessorSetStreamSourceRect(processor.Get(),0,TRUE,&r);
    }
    void rgbOutput(){
        D3D11_VIDEO_PROCESSOR_COLOR_SPACE rgb{};
        rgb.RGB_Range=0;rgb.Nominal_Range=2;
        vc->VideoProcessorSetOutputColorSpace(processor.Get(),&rgb);
    }
    void draw(ID3D11Texture2D* src,UINT layer,ID3D11Texture2D* dst){
        if(p010){p010->draw(src,dst);return;}
        D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC input{};
        input.ViewDimension=D3D11_VPIV_DIMENSION_TEXTURE2D;
        input.Texture2D.ArraySlice=layer;
        ComPtr<ID3D11VideoProcessorInputView> read;
        check(vd->CreateVideoProcessorInputView(src,en.Get(),&input,&read),"GPU input view");
        D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC output{};
        output.ViewDimension=D3D11_VPOV_DIMENSION_TEXTURE2D;
        ComPtr<ID3D11VideoProcessorOutputView> write;
        check(vd->CreateVideoProcessorOutputView(dst,en.Get(),&output,&write),"GPU output view");
        D3D11_VIDEO_PROCESSOR_STREAM stream{};
        stream.Enable=TRUE;stream.pInputSurface=read.Get();
        check(vc->VideoProcessorBlt(processor.Get(),write.Get(),0,1,&stream),"GPU color conversion");
    }
};
// Reuse the persistent desktop texture for small updates. Bound the number
// of driver calls and reject invalid or expensive damage lists before issuing
// any copy. DXGI supplies the final composited pixels, including move targets.
struct DesktopDamage {
    static constexpr UINT limit=12;
    std::array<RECT,limit> rects{};
    UINT count=0;
    bool usable(UINT w,UINT h) const{
        if(!count||count>limit)return false;
        uint64_t area=0;
        for(UINT i=0;i<count;++i){
            const auto& r=rects[i];
            if(r.left<0||r.top<0||r.right<=r.left||r.bottom<=r.top||
               UINT(r.right)>w||UINT(r.bottom)>h)return false;
            area+=uint64_t(r.right-r.left)*(r.bottom-r.top);
        }
        return area*4<=uint64_t(w)*h;
    }
    void copy(ID3D11DeviceContext* ctx,ID3D11Texture2D* dst,ID3D11Texture2D* src) const{
        for(UINT i=0;i<count;++i){
            const auto& r=rects[i];
            D3D11_BOX box{UINT(r.left),UINT(r.top),0,UINT(r.right),UINT(r.bottom),1};
            ctx->CopySubresourceRegion(dst,0,box.left,box.top,0,src,0,&box);
        }
    }
};
#include "pq.h"
#include "sdr.h"
class ColorPass {
    Device& d;
    ComPtr<ID3D11ShaderResourceView> source;
    ComPtr<ID3D11RenderTargetView> target;
    ComPtr<ID3D11VertexShader> vs;
    ComPtr<ID3D11PixelShader> ps;
    Texture output;
public:
    ColorPass(Device& device,Texture input,bool hdr):d(device){
        output=d.surface(d.screen.width(),d.screen.height(),hdr?DXGI_FORMAT_R10G10B10A2_UNORM:
                         DXGI_FORMAT_B8G8R8A8_UNORM,D3D11_BIND_RENDER_TARGET|D3D11_BIND_SHADER_RESOURCE);
        check(d.gpu->CreateShaderResourceView(input.Get(),nullptr,&source),"scRGB input");
        check(d.gpu->CreateRenderTargetView(output.Get(),nullptr,&target),"Color target");
        check(d.gpu->CreateVertexShader(adou_vertex,sizeof(adou_vertex),nullptr,&vs),"Color vertex");
        check(d.gpu->CreatePixelShader(hdr?adou_pq:adou_sdr,hdr?sizeof(adou_pq):sizeof(adou_sdr),nullptr,&ps),"Color transfer");
    }
    Texture render(){
        auto c=d.context.Get();
        D3D11_VIEWPORT vp{0,0,float(d.screen.width()),float(d.screen.height()),0,1};
        c->RSSetViewports(1,&vp);
        c->OMSetRenderTargets(1,target.GetAddressOf(),nullptr);
        c->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        c->VSSetShader(vs.Get(),nullptr,0);
        c->PSSetShader(ps.Get(),nullptr,0);
        c->PSSetShaderResources(0,1,source.GetAddressOf());
        c->Draw(3,0);
        ID3D11ShaderResourceView* empty=nullptr;
        c->PSSetShaderResources(0,1,&empty);
        c->OMSetRenderTargets(0,nullptr,nullptr);
        return output;
    }
};
class Desktop {
    std::unique_ptr<ColorPass> color;
    ComPtr<IDXGIOutputDuplication> stream;
    Texture copy;
    Device& device;
    bool haveBaseline=false;
    bool copyDamage(const DXGI_OUTDUPL_FRAME_INFO& detail,ID3D11Texture2D* src){
        DesktopDamage damage;
        UINT bytes=0;
        if(!haveBaseline||detail.ProtectedContentMaskedOut||!detail.TotalMetadataBufferSize||
           detail.TotalMetadataBufferSize>sizeof(damage.rects)||detail.AccumulatedFrames!=1)
            return false;
        // A move contributes to TotalMetadataBufferSize. Require a dirty-only
        // update, otherwise refresh the entire texture (also after masking).
        if(FAILED(stream->GetFrameDirtyRects(sizeof(damage.rects),damage.rects.data(),&bytes))||
           bytes!=detail.TotalMetadataBufferSize||bytes%sizeof(RECT))return false;
        damage.count=bytes/sizeof(RECT);
        if(!damage.usable(device.screen.width(),device.screen.height()))return false;
        damage.copy(device.context.Get(),copy.Get(),src);
        return true;
    }
public:
    explicit Desktop(Device& d,bool hdr=false):device(d){
        if(d.screen.display.Rotation!=DXGI_MODE_ROTATION_IDENTITY)
            throw std::runtime_error("Rotated display unsupported");
        if(d.screen.hdr()){
            try{
                ComPtr<IDXGIOutput5> out;
                check(d.screen.output.As(&out),"HDR duplication");
                DXGI_FORMAT fmt=DXGI_FORMAT_R16G16B16A16_FLOAT;
                check(out->DuplicateOutput1(d.gpu.Get(),0,1,&fmt,&stream),"scRGB duplication");
                DXGI_OUTDUPL_DESC desc{};
                stream->GetDesc(&desc);
                if(desc.ModeDesc.Format!=fmt)throw std::runtime_error("scRGB unavailable");
                copy=d.surface(d.screen.width(),d.screen.height(),fmt,D3D11_BIND_SHADER_RESOURCE);
                color=std::make_unique<ColorPass>(d,copy,hdr);
                return;
            }catch(...){
                if(hdr)throw;
                stream.Reset();
            }
        }else if(hdr)throw std::runtime_error("Source HDR disabled");
        check(d.screen.output->DuplicateOutput(d.gpu.Get(),&stream),"Desktop Duplication");
        copy=d.surface(d.screen.width(),d.screen.height(),DXGI_FORMAT_B8G8R8A8_UNORM,D3D11_BIND_RENDER_TARGET);
    }
    Texture read(UINT timeout){
        DXGI_OUTDUPL_FRAME_INFO detail{};
        ComPtr<IDXGIResource> frame;
        auto hr=stream->AcquireNextFrame(timeout,&detail,&frame);
        if(hr==DXGI_ERROR_WAIT_TIMEOUT)return {};
        check(hr,"Capture interrupted");
        struct ReturnFrame {IDXGIOutputDuplication* stream; ~ReturnFrame(){stream->ReleaseFrame();}} release{stream.Get()};
        // DXGI has already masked any protected pixels in this frame. Use only
        // its composited image, never try to read the excluded windows.
        if(!detail.LastPresentTime.QuadPart && !detail.AccumulatedFrames)return {};
        ComPtr<ID3D11Texture2D> pixels;
        check(frame.As(&pixels),"Desktop frame");
        if(!copyDamage(detail,pixels.Get()))
            device.context->CopyResource(copy.Get(),pixels.Get());
        haveBaseline=!detail.ProtectedContentMaskedOut;
        return color?color->render():copy;
    }
};
inline ComPtr<IMFMediaType> format(const Profile& f,const GUID& subtype){
    ComPtr<IMFMediaType> t;
    check(MFCreateMediaType(&t),"Media type");
    check(t->SetGUID(MF_MT_MAJOR_TYPE,MFMediaType_Video),"Video type");
    check(t->SetGUID(MF_MT_SUBTYPE,subtype),"Subtype");
    check(MFSetAttributeSize(t.Get(),MF_MT_FRAME_SIZE,f.w,f.h),"Size");
    check(MFSetAttributeRatio(t.Get(),MF_MT_FRAME_RATE,f.rate,1),"Frame rate");
    check(MFSetAttributeRatio(t.Get(),MF_MT_PIXEL_ASPECT_RATIO,1,1),"Aspect");
    t->SetUINT32(MF_MT_INTERLACE_MODE,MFVideoInterlace_Progressive);
    t->SetUINT32(MF_MT_YUV_MATRIX,MFVideoTransferMatrix_BT709);
    if(f.hdr()){
        t->SetUINT32(MF_MT_VIDEO_PRIMARIES,MFVideoPrimaries_BT2020);
        t->SetUINT32(MF_MT_TRANSFER_FUNCTION,MFVideoTransFunc_2084);
        t->SetUINT32(MF_MT_YUV_MATRIX,MFVideoTransferMatrix_BT2020_10);
        t->SetUINT32(MF_MT_VIDEO_NOMINAL_RANGE,MFNominalRange_16_235);
    }
    if(subtype==f.compressed()){
        t->SetUINT32(MF_MT_AVG_BITRATE,f.bitrate);
        if(!f.mode)t->SetUINT32(MF_MT_MPEG2_PROFILE,eAVEncH264VProfile_Main);
        else if((f.mode&3)==1)t->SetUINT32(MF_MT_MPEG2_PROFILE,f.hdr()?2:1);
        else t->SetUINT32(MF_MT_MPEG2_PROFILE,0);
    }
    return t;
}
inline ComPtr<IMFSample> wrap(IMFMediaBuffer* bytes,LONGLONG stamp,LONGLONG span){
    ComPtr<IMFSample> s;
    check(MFCreateSample(&s),"Create sample");
    check(s->AddBuffer(bytes),"Video buffer");
    check(s->SetSampleTime(stamp),"Stamp");
    check(s->SetSampleDuration(span),"Duration");
    return s;
}
inline ComPtr<IMFSample> pull(IMFTransform* codec,DWORD output,HRESULT& hr){
    MFT_OUTPUT_STREAM_INFO desc{};
    check(codec->GetOutputStreamInfo(output,&desc),"Output buffers");
    MFT_OUTPUT_DATA_BUFFER slot{};
    slot.dwStreamID=output;
    ComPtr<IMFSample> sample;
    if(!(desc.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES|MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES))){
        ComPtr<IMFMediaBuffer> storage;
        check(MFCreateAlignedMemoryBuffer(desc.cbSize,desc.cbAlignment?desc.cbAlignment-1:0,&storage),"Allocate output");
        check(MFCreateSample(&sample),"Output sample");
        check(sample->AddBuffer(storage.Get()),"Output storage");
        slot.pSample=sample.Get();
    }
    DWORD status=0;
    hr=codec->ProcessOutput(0,1,&slot,&status);
    if(slot.pEvents)slot.pEvents->Release();
    if(!sample)sample.Attach(slot.pSample);
    if(FAILED(hr))return {};
    return sample;
}
inline bool configure(IMFTransform* codec,const GUID& key,ULONG value,bool boolean=false){
    ComPtr<ICodecAPI> api;
    if(SUCCEEDED(codec->QueryInterface(IID_PPV_ARGS(&api)))){
        VARIANT v{};
        if(boolean){v.vt=VT_BOOL;v.boolVal=value?VARIANT_TRUE:VARIANT_FALSE;}
        else{v.vt=VT_UI4;v.ulVal=value;}
        return SUCCEEDED(api->SetValue(&key,&v));
    }
    return false;
}
class Transform {
protected:
    ComPtr<IMFTransform> codec;
    ComPtr<IMFActivate> activation;
    DWORD in=0,out=0;
    void attach(Device& d,bool async){
        ComPtr<IMFAttributes> attrs;
        check(codec->GetAttributes(&attrs),"Codec attributes");
        if(async)check(attrs->SetUINT32(MF_TRANSFORM_ASYNC_UNLOCK,TRUE),"Unlock encoder");
        attrs->SetUINT32(MF_LOW_LATENCY,TRUE);
        configure(codec.Get(),CODECAPI_AVLowLatencyMode,1,false);
        check(codec->ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER,reinterpret_cast<ULONG_PTR>(d.manager.Get())),"Codec GPU binding");
        auto hr=codec->GetStreamIDs(1,&in,1,&out);
        if(hr!=E_NOTIMPL)check(hr,"Stream ids");
    }
    void start(){
        check(codec->ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,0),"Begin streaming");
        check(codec->ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM,0),"Start streaming");
    }
public:
    ~Transform(){
        if(codec){
            codec->ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH,0);
            codec->ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING,0);
        }
        if(activation)activation->ShutdownObject();
    }
    Transform()=default;
    Transform(const Transform&)=delete;
};
using Packet=std::vector<uint8_t>;
// Per-thread wait. Do not alter global timer resolution for other applications.
struct EventPause {
    HANDLE signal=CreateWaitableTimerExW(nullptr,nullptr,CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,TIMER_ALL_ACCESS);
    void wait(long long micros){
        if(micros<1)micros=1;
        if(!signal){Sleep(1);return;}
        LARGE_INTEGER due{};
        due.QuadPart=-micros*10;
        if(!SetWaitableTimer(signal,&due,0,nullptr,nullptr,FALSE)){Sleep(1);return;}
        WaitForSingleObject(signal,static_cast<DWORD>(micros/1000+20));
    }
    ~EventPause(){if(signal)CloseHandle(signal);}
};
#include "nvdecode.hpp"
#include "nvencode.hpp"
// An encoder event has a single outstanding waiter. The callback owns
// only the completion slot, never a reference to Feed or its desktop.
class VideoCompletion final:public Microsoft::WRL::RuntimeClass<
    Microsoft::WRL::RuntimeClassFlags<Microsoft::WRL::ClassicCom>,IMFAsyncCallback>{
    HANDLE ready=CreateEventW(nullptr,FALSE,FALSE,nullptr);
    ComPtr<IMFAsyncResult> result;
    bool polling=false;
    EventPause pause;
public:
    ~VideoCompletion(){if(ready)CloseHandle(ready);}
    STDMETHODIMP GetParameters(DWORD*,DWORD*) override{return E_NOTIMPL;}
    STDMETHODIMP Invoke(IMFAsyncResult* event) override{
        result=event;
        SetEvent(ready);
        return S_OK;
    }
    HRESULT next(IMFMediaEventGenerator* events,Time deadline,IMFMediaEvent** event){
        if(!polling&&ready){
            const auto hr=events->BeginGetEvent(this,nullptr);
            if(SUCCEEDED(hr)){
                auto left=std::chrono::duration_cast<std::chrono::milliseconds>(deadline-Clock::now()).count();
                if(WaitForSingleObject(ready,DWORD(std::max(1LL,left)))!=WAIT_OBJECT_0)
                    throw std::runtime_error("Encoder timeout");
                auto completed=std::move(result);
                return events->EndGetEvent(completed.Get(),event);
            }
            // Drivers that do not implement async event delivery retain the
            // original high-resolution timer path.
            polling=true;
        }
        auto hr=events->GetEvent(MF_EVENT_FLAG_NO_WAIT,event);
        if(hr==MF_E_NO_EVENTS_AVAILABLE)pause.wait(200);
        return hr;
    }
};
class Encoder:public Transform {
    std::unique_ptr<NvEncode> native;
    ComPtr<VideoCompletion> completion;
    ComPtr<IMFMediaEventGenerator> events;
    Profile cfg;
    int available=0;
    UINT64 seq=0;
    void negotiate(){
        ComPtr<IMFMediaType> pick;
        for(DWORD index=0;index<64;index++){
            ComPtr<IMFMediaType> t;
            HRESULT hr=codec->GetOutputAvailableType(out,index,&t);
            if(FAILED(hr))break;
            GUID fmt{};
            if(FAILED(t->GetGUID(MF_MT_SUBTYPE,&fmt)) || fmt!=cfg.compressed())continue;
            UINT32 w=0,h=0;
            MFGetAttributeSize(t.Get(),MF_MT_FRAME_SIZE,&w,&h);
            if(w==cfg.w&&h==cfg.h){pick=t;break;}
            if(!pick)pick=t;
        }
        if(cfg.mode){
            auto exact=format(cfg,cfg.compressed());
            if(SUCCEEDED(codec->SetOutputType(out,exact.Get(),0)))return;
            if(pick)check(exact->CopyAllItems(pick.Get()),"Video metadata");
        }
        if(!pick)throw std::runtime_error("Video output missing");
        check(pick->SetUINT32(MF_MT_AVG_BITRATE,cfg.bitrate),"AVC bitrate");
        check(codec->SetOutputType(out,pick.Get(),0),"AVC output type");
    }
    bool readEvent(Time deadline,Packet& bytes){
        while(Clock::now()<deadline){
            ComPtr<IMFMediaEvent> event;
            HRESULT hr=completion->next(events.Get(),deadline,&event);
            if(hr==MF_E_NO_EVENTS_AVAILABLE)continue;
            check(hr,"Encoder event");
            MediaEventType kind{};
            check(event->GetType(&kind),"Event type");
            check(event->GetStatus(&hr),"Event status");
            check(hr,"Encoding failed");
            if(kind==METransformNeedInput){
                ++available;
                return false;
            }
            if(kind==METransformHaveOutput){
                auto s=pull(codec.Get(),out,hr);
                if(hr==MF_E_TRANSFORM_STREAM_CHANGE){
                    negotiate();
                    return true;
                }
                if(hr==MF_E_TRANSFORM_NEED_MORE_INPUT)return false;
                check(hr,"Encoder output");
                if(!s)continue;
                ComPtr<IMFMediaBuffer> data;
                check(s->ConvertToContiguousBuffer(&data),"AVC output");
                DWORD length;
                check(data->GetCurrentLength(&length),"Packet length");
                if(length>8*1024*1024)throw std::runtime_error("Encoder packet too large");
                bytes.resize(length);
                BYTE* view=nullptr;
                check(data->Lock(&view,nullptr,nullptr),"Read AVC");
                memcpy(bytes.data(),view,length);
                data->Unlock();
            }
            return false;
        }
        throw std::runtime_error("Encoder timeout");
    }
public:
    Encoder(Device& d,Profile p):cfg(p){
        Encoders list(p.raw(),p.compressed());
        if(!list.size&&p.mode){
            native=std::make_unique<NvEncode>();
            native->start(d,p);
            return;
        }
        if(!list.size)throw std::runtime_error("No matching hardware encoder");
        activation=list.items[0];
        check(activation->ActivateObject(IID_PPV_ARGS(&codec)),"Start hardware encoder");
        attach(d,true);
        check(codec.As(&events),"Async encoder");
        completion=Microsoft::WRL::Make<VideoCompletion>();
        if(!completion)throw std::bad_alloc();
        configure(codec.Get(),CODECAPI_AVEncCommonRateControlMode,eAVEncCommonRateControlMode_CBR);
        configure(codec.Get(),CODECAPI_AVEncMPVDefaultBPictureCount,0);
        configure(codec.Get(),CODECAPI_AVEncMPVGOPSize,p.rate*2);
        configure(codec.Get(),CODECAPI_AVEncCommonRealTime,1,true);
        HRESULT input_hr=codec->SetInputType(in,format(p,p.raw()).Get(),0);
        if(input_hr==MF_E_TRANSFORM_TYPE_NOT_SET){
            check(codec->SetOutputType(out,format(p,p.compressed()).Get(),0),"AVC profile");
            check(codec->SetInputType(in,format(p,p.raw()).Get(),0),"Encoder input");
        }else{
            check(input_hr,"Encoder input");
        }
        negotiate();
        start();
    }
    bool set_bitrate(UINT bits){
        if(bits<200000 || bits>50000000)return false;
        if(native)return native->bitrate(bits);
        if(!configure(codec.Get(),CODECAPI_AVEncCommonMeanBitRate,bits))return false;
        cfg.bitrate=bits;
        return true;
    }
    void force_keyframe(){ if(native){native->refresh();return;} configure(codec.Get(),CODECAPI_AVEncVideoForceKeyFrame,1,false); }
    void compress(ID3D11Texture2D* image,Packet& bytes){
        if(native){native->compress(image,bytes);return;}
        const Time deadline=Clock::now()+std::chrono::seconds(2);
        bytes.clear();
        bool pending=true;
        int changes=0;
        while(bytes.empty()){
            if(pending&&available>0){
                --available;
                pending=false;
                ComPtr<IMFMediaBuffer> buffer;
                check(MFCreateDXGISurfaceBuffer(__uuidof(ID3D11Texture2D),image,0,FALSE,&buffer),"DXGI input");
                auto sample=wrap(buffer.Get(),seq++*10000000/cfg.rate,10000000/cfg.rate);
                check(codec->ProcessInput(in,sample.Get(),0),"Encode");
            }
            if(readEvent(deadline,bytes)){
                if(++changes>4)throw std::runtime_error("Encoder format change");
                pending=true;
            }
        }
    }
};
class Decoder:public Transform {
    Profile cfg;
    UINT64 seq=0;
    void negotiate(){
        for(DWORD index=0;index<64;index++){
            ComPtr<IMFMediaType> t;
            check(codec->GetOutputAvailableType(out,index,&t),"Decoder formats");
            GUID fmt{};
            if(SUCCEEDED(t->GetGUID(MF_MT_SUBTYPE,&fmt)) && fmt==cfg.raw()){
                UINT32 w,h;
                check(MFGetAttributeSize(t.Get(),MF_MT_FRAME_SIZE,&w,&h),"Decoded size");
                if(w<cfg.w||h<cfg.h||w>cfg.w+31||h>cfg.h+31)throw std::runtime_error("Unexpected resolution");
                check(codec->SetOutputType(out,t.Get(),0),"Decoder output type");
                return;
            }
        }
        throw std::runtime_error("Decoder pixel format missing");
    }
public:
    std::unique_ptr<NvDecode> native;
    Decoder(Device& d,Profile p):cfg(p){
        if(p.mode){
            // A synchronous Windows decoder MFT uses DXVA via the device manager.
            // Reject CPUs without a matching hardware decode profile.
            ComPtr<ID3D11VideoDevice> video;
            check(d.gpu.As(&video),"DXVA device");
            const GUID av1={0xb8be4ccb,0xcf53,0x46ba,{0x8d,0x59,0xd6,0xb8,0xa6,0xda,0x5d,0x2a}};
            const GUID hevc={0x5b11d51b,0x2f4c,0x4452,{0xbc,0xc3,0x09,0xf2,0xa1,0x16,0x0c,0xc0}};
            const GUID main10={0x107af0e0,0xef1a,0x4d19,{0xab,0xa8,0x67,0xa1,0x63,0x07,0x3d,0x13}};
            const GUID profile=(p.mode&3)==2?av1:p.hdr()?main10:hevc;
            BOOL supported=FALSE;
            check(video->CheckVideoDecoderFormat(&profile,p.pixels(),&supported),"DXVA profile");
            if(!supported)throw std::runtime_error("Hardware decode unavailable");
            IMFActivate** items=nullptr;
            UINT32 count=0;
            MFT_REGISTER_TYPE_INFO input{MFMediaType_Video,p.compressed()};
            check(MFTEnumEx(MFT_CATEGORY_VIDEO_DECODER,MFT_ENUM_FLAG_SYNCMFT|MFT_ENUM_FLAG_LOCALMFT|MFT_ENUM_FLAG_SORTANDFILTER,
                            &input,nullptr,&items,&count),"Decoder enumeration");
            for(UINT i=0;i<count;++i){
                if(!codec&&SUCCEEDED(items[i]->ActivateObject(IID_PPV_ARGS(&codec))))activation=items[i];
                items[i]->Release();
            }
            CoTaskMemFree(items);
            if(!codec){
                native=std::make_unique<NvDecode>(d,p);
                native->start();
                return;
            }
        }else check(CoCreateInstance(CLSID_CMSH264DecoderMFT,nullptr,CLSCTX_INPROC_SERVER,IID_PPV_ARGS(&codec)),"Windows AVC decoder");
        attach(d,false);
        check(codec->SetInputType(in,format(p,p.compressed()).Get(),0),"Decoder input type");
        negotiate();
        start();
    }
    Image expand(const uint8_t* bytes,DWORD size){
        if(!bytes||!size||size>8*1024*1024)throw std::runtime_error("Bad AVC length");
        if(native)return native->expand(bytes,size)?Image{native->planes[0]}:Image{};
        ComPtr<IMFMediaBuffer> b;
        check(MFCreateMemoryBuffer(size,&b),"Decoder buffer");
        BYTE* dest;
        check(b->Lock(&dest,nullptr,nullptr),"Write bitstream");
        memcpy(dest,bytes,size);b->Unlock();
        check(b->SetCurrentLength(size),"AVC length");
        auto sample=wrap(b.Get(),seq++*10000000/cfg.rate,10000000/cfg.rate);
        check(codec->ProcessInput(in,sample.Get(),0),"Decode");
        for(int i=0;i<4;i++){
            HRESULT hr;
            auto s=pull(codec.Get(),out,hr);
            if(hr==MF_E_TRANSFORM_STREAM_CHANGE){negotiate();continue;}
            if(hr==MF_E_TRANSFORM_NEED_MORE_INPUT)return {};
            check(hr,"Decoded frame");
            if(!s)continue;
            ComPtr<IMFMediaBuffer> packet;
            check(s->GetBufferByIndex(0,&packet),"Decoded buffer");
            ComPtr<IMFDXGIBuffer> dx;
            check(packet.As(&dx),"GPU decoder required");
            Image image;
            check(dx->GetResource(IID_PPV_ARGS(&image.surface)),"Get decoded texture");
            check(dx->GetSubresourceIndex(&image.plane),"Get array index");
            image.lease=s;
            return image;
        }
        throw std::runtime_error("Repeated format change");
    }
};
}
