#pragma once
#include "video.hpp"
#include <cstring>
namespace lab {
struct DisplaySpec {
    uint64_t id;
    int x,y,w,h,pw,ph,number,left,top,width,height;
};
static_assert(sizeof(DisplaySpec)==56);
struct DisplayList { DisplaySpec* items;int limit,count; };
inline BOOL CALLBACK addDisplay(HMONITOR monitor,HDC,LPRECT,LPARAM data){
    auto& l=*reinterpret_cast<DisplayList*>(data);
    MONITORINFO m{sizeof(m)};
    if(!GetMonitorInfoW(monitor,&m))return FALSE;
    if(l.count>=l.limit)return TRUE;
    auto r=m.rcMonitor;
    int w=r.right-r.left,h=r.bottom-r.top;
    DisplaySpec s{uint64_t(monitor),r.left,r.top,w,h,w,h,(m.dwFlags&MONITORINFOF_PRIMARY)?1:0};
    l.items[l.count++]=s;
    return TRUE;
}
inline bool displaysValid(const DisplaySpec* screens,int n){
    if(!screens||n<1||n>8)return false;
    for(int i=0;i<n;++i){
        auto& s=screens[i];
        MONITORINFO m{sizeof(m)};
        if(!GetMonitorInfoW(reinterpret_cast<HMONITOR>(s.id),&m))return false;
        auto r=m.rcMonitor;
        if(r.left!=s.x||r.top!=s.y||r.right-r.left!=s.w||r.bottom-r.top!=s.h)return false;
    }
    return true;
}

// One output per approved monitor. Never copy the virtual-desktop bounding
// box: the gap between two shared monitors can itself be an unshared monitor.
class DisplayCapture {
    Device& device;
    Profile profile;
    std::vector<DisplaySpec> displays;
    ComPtr<IDXGIFactory1> factory;
    std::unique_ptr<Desktop> single;
    // Pure pixel stream: pointer position/shape is delivered out-of-band, never
    // painted into captured textures via GDI.
    struct Tile {
        ComPtr<IDXGIOutputDuplication> stream;
        Texture copy,scaled;
        std::unique_ptr<Blitter> scale;
    };
    std::vector<Tile> tiles;
    Texture canvas;
    Time next{};
    // A rotated panel or output attached to a different adapter cannot be
    // duplicated directly into this D3D context. Use per-rectangle GDI blits.
    struct Bitmap {
        HDC dc=nullptr; HBITMAP bitmap=nullptr; HGDIOBJ saved=nullptr; void* pixels=nullptr;
        ~Bitmap(){if(saved)SelectObject(dc,saved);if(bitmap)DeleteObject(bitmap);if(dc)DeleteDC(dc);}
        void init(int w,int h){
            BITMAPINFO info{};
            auto& header=info.bmiHeader;header.biSize=sizeof(header);header.biWidth=w;header.biHeight=-h;
            header.biPlanes=1;header.biBitCount=32;header.biCompression=BI_RGB;
            dc=CreateCompatibleDC(nullptr);
            bitmap=CreateDIBSection(dc,&info,DIB_RGB_COLORS,&pixels,nullptr,0);
            if(!dc||!bitmap||!(saved=SelectObject(dc,bitmap)))throw std::runtime_error("Display bitmap");
            std::memset(pixels,0,size_t(w)*h*4);
            SetStretchBltMode(dc,HALFTONE);SetBrushOrgEx(dc,0,0,nullptr);
        }
    } bitmap;
    bool gpuTiles(){
        for(const auto& s:displays){
            ComPtr<IDXGIOutput> out;
            for(UINT j=0;;++j){
                out.Reset();
                if(FAILED(device.screen.gpu->EnumOutputs(j,&out)))return false;
                DXGI_OUTPUT_DESC desc{};
                if(FAILED(out->GetDesc(&desc)))return false;
                if(uint64_t(desc.Monitor)!=s.id)continue;
                if(desc.Rotation!=DXGI_MODE_ROTATION_IDENTITY)return false;
                break;
            }
            Tile t;ComPtr<IDXGIOutput1> output;
            check(out.As(&output),"Display output");
            check(output->DuplicateOutput(device.gpu.Get(),&t.stream),"Display duplication");
            if(s.w!=s.width||s.h!=s.height){
                t.copy=device.surface(s.w,s.h,DXGI_FORMAT_B8G8R8A8_UNORM,D3D11_BIND_RENDER_TARGET);
                t.scaled=device.surface(s.width,s.height,DXGI_FORMAT_B8G8R8A8_UNORM,D3D11_BIND_RENDER_TARGET);
                t.scale=std::make_unique<Blitter>(device,s.w,s.h,s.width,s.height,profile.rate,false);
                t.scale->rgbOutput();
            }
            tiles.emplace_back(std::move(t));
        }
        return true;
    }
    bool update(size_t index){
        auto& t=tiles[index];
        auto& s=displays[index];
        DXGI_OUTDUPL_FRAME_INFO detail{};
        ComPtr<IDXGIResource> frame;
        auto hr=t.stream->AcquireNextFrame(0,&detail,&frame);
        if(hr==DXGI_ERROR_WAIT_TIMEOUT)return false;
        check(hr,"Display interrupted");
        struct Release { IDXGIOutputDuplication* src; ~Release(){src->ReleaseFrame();} } release{t.stream.Get()};
        if(!detail.LastPresentTime.QuadPart&&!detail.AccumulatedFrames)return false;
        Texture src;check(frame.As(&src),"Display frame");
        D3D11_TEXTURE2D_DESC desc{};src->GetDesc(&desc);
        if(desc.Width!=UINT(s.w)||desc.Height!=UINT(s.h))throw std::runtime_error("Display size changed");
        if(t.scale){
            device.context->CopyResource(t.copy.Get(),src.Get());
            t.scale->draw(t.copy.Get(),0,t.scaled.Get());
        }
        device.context->CopySubresourceRegion(canvas.Get(),0,s.left,s.top,0,t.scale?t.scaled.Get():src.Get(),0,nullptr);
        return true;
    }
    void validate(){
        if(!factory->IsCurrent()||!displaysValid(displays.data(),int(displays.size())))
            throw std::runtime_error("Shared display changed");
    }
public:
    explicit DisplayCapture(Device& d):device(d),profile(1920,1080,60,6000000),single(std::make_unique<Desktop>(d)){}
    DisplayCapture(Device& d,Profile p,const DisplaySpec* list,int n):device(d),profile(p),displays(list,list+n){
        check(device.screen.gpu->GetParent(IID_PPV_ARGS(&factory)),"Display topology");
        validate();
        for(const auto& s:displays)
            if(s.width<2||s.height<2||s.left<0||s.top<0||s.width>int(p.w)-s.left||s.height>int(p.h)-s.top)
                throw std::runtime_error("Invalid display layout");
        if(n==1&&d.screen.display.Rotation==DXGI_MODE_ROTATION_IDENTITY){
            single=std::make_unique<Desktop>(d,p.hdr());return;
        }
        if(p.hdr())throw std::runtime_error("HDR requires one unrotated display");
        canvas=d.surface(p.w,p.h,DXGI_FORMAT_B8G8R8A8_UNORM,D3D11_BIND_RENDER_TARGET);
        ComPtr<ID3D11RenderTargetView> target;
        check(d.gpu->CreateRenderTargetView(canvas.Get(),nullptr,&target),"Display canvas");
        const FLOAT black[4]={0,0,0,1};d.context->ClearRenderTargetView(target.Get(),black);
        if(!gpuTiles()){tiles.clear();bitmap.init(p.w,p.h);}
    }
    int width()const{return single?device.screen.width():profile.w;}
    int height()const{return single?device.screen.height():profile.h;}
    Texture read(UINT timeout){
        return readClean(timeout);
    }
    Texture readClean(UINT timeout){
        if(single)return single->read(timeout);
        if(timeout)std::this_thread::sleep_until(next);
        next=Clock::now()+std::chrono::microseconds(1000000/profile.rate);
        validate();
        if(bitmap.dc){
            HDC dc=GetDC(nullptr);
            if(!dc)throw std::runtime_error("Desktop unavailable");
            bool ok=true;
            for(const auto& s:displays){
                if(!StretchBlt(bitmap.dc,s.left,s.top,s.width,s.height,dc,s.x,s.y,s.w,s.h,SRCCOPY|CAPTUREBLT)){ok=false;break;}
            }
            GdiFlush();ReleaseDC(nullptr,dc);
            validate();
            if(!ok)throw std::runtime_error("Display copy failed");
            device.context->UpdateSubresource(canvas.Get(),0,nullptr,bitmap.pixels,profile.w*4,0);
        }else{
            bool changed=false;
            for(size_t j=0;j<tiles.size();++j)changed|=update(j);
            if(!changed)return {};
        }
        return canvas;
    }
};
}
