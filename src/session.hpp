#pragma once
#include "video.hpp"
#include "displays.hpp"
namespace lab {
template<class Source>
class Feed {
    Device device;
    Source desktop;
    Profile profile;
    Blitter converter;
    Encoder encoder;
    std::array<Texture,3> buffers;
    size_t next_buffer=0,last_buffer=0;
    static Profile match(const Monitor& monitor,Profile cap){
        const auto scale=std::min({1.,double(cap.w)/monitor.width(),double(cap.h)/monitor.height()});
        DEVMODEW mode{};
        mode.dmSize=sizeof(mode);
        if(EnumDisplaySettingsW(monitor.display.DeviceName,ENUM_CURRENT_SETTINGS,&mode)&&mode.dmDisplayFrequency>=24){
            cap.rate=std::min(cap.rate,UINT(mode.dmDisplayFrequency));
        }else cap.rate=std::min(cap.rate,60u);
        return Profile(UINT(monitor.width()*scale)&~1u,UINT(monitor.height()*scale)&~1u,
                       cap.rate,cap.bitrate);
    }
    // Keep the original 60 Hz path untouched. Limit new rates against
    // absolute deadlines so a 144 Hz desktop cannot overrun a 90 Hz stream.
    Time due{};
    std::unique_ptr<EventPause> timer;
    int captured=0;
    bool key_requested=false;
    static int nowMs(){
        static const auto frequency=[](){LARGE_INTEGER f{};QueryPerformanceFrequency(&f);return f.QuadPart;}();
        LARGE_INTEGER counter{};
        QueryPerformanceCounter(&counter);
        // Same modulo-2^32 millisecond clock as win::now_ms for ping replies.
        const auto seconds=uint32_t(counter.QuadPart/frequency);
        const auto fraction=uint32_t((counter.QuadPart%frequency)*1000/frequency);
        return int32_t(seconds*1000u+fraction);
    }
public:
    explicit Feed(Profile cap):desktop(device),
        profile(match(device.screen,cap)),
        converter(device,device.screen.width(),device.screen.height(),profile.w,profile.h,profile.rate,false),
        encoder(device,profile){
        for(auto& s:buffers)s=device.surface(profile.w,profile.h,profile.pixels(),D3D11_BIND_RENDER_TARGET);
    }
    Feed(Profile p,const DisplaySpec* screens,int n):
        device(reinterpret_cast<HMONITOR>(screens[0].id)), desktop(device,p,screens,n),
        profile(p),converter(device,desktop.width(),desktop.height(),p.w,p.h,p.rate,false,p.hdr()),
        encoder(device,profile){
        for(auto& s:buffers)s=device.surface(profile.w,profile.h,profile.pixels(),D3D11_BIND_RENDER_TARGET);
    }
    const Profile& settings() const{return profile;}
    int stamp() const{return captured;}
    bool set_bitrate(UINT bits){
        if(!encoder.set_bitrate(bits))return false;
        profile.bitrate=bits;
        return true;
    }
    void force_keyframe(){ key_requested=true; }
    void frame(Packet& bytes){
        bytes.clear();
        // Pure pixel capture: cursor shape/position travels out-of-band.
        if(profile.rate!=60 && !key_requested){
            const auto now=Clock::now();
            if(due>now){
                if(!timer)timer=std::make_unique<EventPause>();
                timer->wait(std::chrono::duration_cast<std::chrono::microseconds>(due-now).count());
            }
            const auto span=std::chrono::nanoseconds(1000000000/profile.rate);
            due=(due+span<now?now:due)+span;
        }
        auto pixels=desktop.read(50);
        // A completely static desktop emits no frames. Only an explicit refresh
        // request re-encodes the last converted texture as an IDR.
        if(!pixels && !key_requested)return;
        captured=nowMs();
        if(pixels){
            last_buffer=next_buffer++%buffers.size();
            converter.draw(pixels.Get(),0,buffers[last_buffer].Get());
        }
        if(key_requested){ key_requested=false; encoder.force_keyframe(); }
        encoder.compress(buffers[last_buffer].Get(),bytes);
    }
};
class Output {
    Device device;
    Decoder decoder;
    ComPtr<IDXGISwapChain1> chain;
    std::unique_ptr<Blitter> painter;
    Profile format;
    HWND target;
    UINT width=0,height=0;
    bool fit(){
        RECT area{};
        if(!GetClientRect(target,&area))throw std::runtime_error("Preview closed");
        UINT w=area.right&~1u,h=area.bottom&~1u;
        if(w<4||h<4)return false;
        if(width==w&&height==h)return true;
        if(!chain){
            ComPtr<IDXGIFactory2> factory;
            check(device.screen.gpu->GetParent(IID_PPV_ARGS(&factory)),"Presentation factory");
            DXGI_SWAP_CHAIN_DESC1 desc{};
            desc.Width=w;desc.Height=h;desc.Format=format.rgb();
            desc.SampleDesc.Count=1;desc.BufferUsage=DXGI_USAGE_RENDER_TARGET_OUTPUT;
            desc.BufferCount=2;desc.SwapEffect=DXGI_SWAP_EFFECT_FLIP_DISCARD;
            check(factory->CreateSwapChainForHwnd(device.gpu.Get(),target,&desc,nullptr,nullptr,&chain),"Swap chain");
            if(format.hdr()){
                ComPtr<IDXGISwapChain3> hdr;
                check(chain.As(&hdr),"HDR swap chain");
                UINT flags=0;
                const auto space=DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
                check(hdr->CheckColorSpaceSupport(space,&flags),"HDR display");
                if(!(flags&DXGI_SWAP_CHAIN_COLOR_SPACE_SUPPORT_FLAG_PRESENT))throw std::runtime_error("HDR disabled");
                check(hdr->SetColorSpace1(space),"HDR color space");
            }
            factory->MakeWindowAssociation(target,DXGI_MWA_NO_ALT_ENTER);
            ComPtr<IDXGIDevice1> dx;
            if(SUCCEEDED(device.gpu.As(&dx)))dx->SetMaximumFrameLatency(1);
        }else check(chain->ResizeBuffers(2,w,h,DXGI_FORMAT_UNKNOWN,0),"Resize display");
        if(!decoder.native)painter=std::make_unique<Blitter>(device,format.w,format.h,w,h,format.rate,true,format.hdr());
        width=w;height=h;
        return true;
    }
public:
    Output(Profile p,HWND window):decoder(device,p),format(p),target(window){}
    RECT region{};
    void crop(int x,int y,int w,int h){
        if(x>=0&&y>=0&&w>0&&h>0&&w<=int(format.w)-x&&h<=int(format.h)-y)
            region={x,y,x+w,y+h};
    }
    bool show(const uint8_t* bytes,UINT length){
        auto frame=decoder.expand(bytes,length);
        if(!frame.surface||!fit())return false;
        Texture back;
        check(chain->GetBuffer(0,IID_PPV_ARGS(&back)),"Back buffer");
        if(decoder.native)decoder.native->draw(back.Get(),region,width,height);
        else{
            if(region.right)painter->crop(region);
            painter->draw(frame.surface.Get(),frame.plane,back.Get());
        }
        check(chain->Present(0,0),"Render");
        return true;
    }
};
}
