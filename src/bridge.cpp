#include "session.hpp"
using namespace lab;
#include <objidl.h>
#include <gdiplus.h>
#include <shlobj.h>
using CaptureSource=DisplayCapture;
namespace {
// Reserve the append handle before any worker runs. A native failure should
// preserve Windows error reporting without allocating or taking a Rust lock.
HANDLE crashLog=INVALID_HANDLE_VALUE;
LPTOP_LEVEL_EXCEPTION_FILTER previousFilter=nullptr;
LONG WINAPI reportFailure(EXCEPTION_POINTERS* info) {
    if(crashLog!=INVALID_HANDLE_VALUE && info && info->ExceptionRecord) {
        SYSTEMTIME now{};
        GetSystemTime(&now);
        char line[160]{};
        int length=snprintf(line,sizeof(line),
            "%04u-%02u-%02uT%02u:%02u:%02uZ native.exception pid=%lu tid=%lu code=0x%08lX\r\n",
            now.wYear,now.wMonth,now.wDay,now.wHour,now.wMinute,now.wSecond,
            GetCurrentProcessId(),GetCurrentThreadId(),info->ExceptionRecord->ExceptionCode);
        DWORD written=0;
        if(length>0 && length<int(sizeof(line)))
            WriteFile(crashLog,line,DWORD(length),&written,nullptr);
    }
    return previousFilter ? previousFilter(info) : EXCEPTION_CONTINUE_SEARCH;
}
struct Pipeline {
    Runtime runtime;
    std::unique_ptr<Feed<CaptureSource>> sender;
    std::unique_ptr<Output> receiver;
    Packet latest;
};
thread_local char failure[192]{};
template<typename Task> int attempt(Task task) noexcept{
    try{ return task(); }
    catch(const std::exception& e){strncpy_s(failure,e.what(),_TRUNCATE);return -1;}
    catch(...){strcpy_s(failure,"Unexpected GPU error");return -1;}
}
}
#define EXPOSE extern "C" __declspec(dllexport)
EXPOSE void InstallCrashLog(const wchar_t* path){
    if(crashLog!=INVALID_HANDLE_VALUE)return;
    crashLog=CreateFileW(path,FILE_APPEND_DATA,FILE_SHARE_READ|FILE_SHARE_WRITE|FILE_SHARE_DELETE,
                         nullptr,OPEN_ALWAYS,FILE_ATTRIBUTE_NORMAL,nullptr);
    if(crashLog!=INVALID_HANDLE_VALUE)
        previousFilter=SetUnhandledExceptionFilter(reportFailure);
}
EXPOSE const char* LastFailure(){return failure;}
EXPOSE int ListDisplays(DisplaySpec* out,int limit){
    DisplayList list{out,limit,0};
    if(!EnumDisplayMonitors(nullptr,nullptr,addDisplay,LPARAM(&list)))return 0;
    return list.count;
}
EXPOSE int DisplaysValid(const DisplaySpec* screens,int n){
    return displaysValid(screens,n)?1:0;
}
// Probe only synthetic black frames. No desktop pixels leave the capture
// pipeline before the negotiated mode and sharing permissions are committed.
EXPOSE int VideoProbe(uint64_t monitor,int w,int h,int hz,int bits,int mode,uint8_t* data,int length,int encode){
    return attempt([&]{
        Runtime runtime;
        Device device(reinterpret_cast<HMONITOR>(monitor));
        Profile p(w,h,hz,bits,mode);
        if(p.hdr()&&!device.screen.hdr())throw std::runtime_error("HDR not enabled");
        Blitter blit(device,w,h,w,h,hz,!encode,p.hdr());
        auto rgb=device.surface(w,h,p.rgb(),D3D11_BIND_RENDER_TARGET|D3D11_BIND_SHADER_RESOURCE);
        if(encode){
            ComPtr<ID3D11RenderTargetView> target;
            check(device.gpu->CreateRenderTargetView(rgb.Get(),nullptr,&target),"Probe target");
            const FLOAT black[4]={0,0,0,1};
            device.context->ClearRenderTargetView(target.Get(),black);
            auto yuv=device.surface(w,h,p.pixels(),D3D11_BIND_RENDER_TARGET);
            blit.draw(rgb.Get(),0,yuv.Get());
            Encoder encoder(device,p);
            Packet bytes;
            encoder.compress(yuv.Get(),bytes);
            if(bytes.empty()||bytes.size()>size_t(length))throw std::runtime_error("Probe output size");
            memcpy(data,bytes.data(),bytes.size());
            return int(bytes.size());
        }
        Decoder decoder(device,p);
        auto image=decoder.expand(data,length);
        if(!image.surface)throw std::runtime_error("No low-latency decode");
        if(decoder.native)decoder.native->draw(rgb.Get(),{},w,h);
        else blit.draw(image.surface.Get(),image.plane,rgb.Get());
        return 1;
    });
}
EXPOSE int DisplayRate(uint64_t monitor){
    MONITORINFOEXW info{};
    info.cbSize=sizeof(info);
    DEVMODEW mode{};
    mode.dmSize=sizeof(mode);
    if(!GetMonitorInfoW(reinterpret_cast<HMONITOR>(monitor),&info)
        ||!EnumDisplaySettingsW(info.szDevice,ENUM_CURRENT_SETTINGS,&mode)
        ||mode.dmDisplayFrequency<24)return 60;
    return int(mode.dmDisplayFrequency);
}
EXPOSE int StartDisplays(Pipeline** slot,const DisplaySpec* screens,int n,int w,int h,int hz,int bps,int mode){
    return attempt([&]{
        if(!displaysValid(screens,n))throw std::runtime_error("Display selection changed");
        auto graph=std::make_unique<Pipeline>();
        graph->sender=std::make_unique<Feed<CaptureSource>>(Profile(w,h,hz,bps,mode),screens,n);
        *slot=graph.release();
        return 0;
    });
}
EXPOSE void ViewCrop(Pipeline* p,int x,int y,int w,int h){if(p&&p->receiver)p->receiver->crop(x,y,w,h);}
EXPOSE int StartCapture(Pipeline** slot,int* w,int* h,int hz,int bps){
    return attempt([&]{
        auto graph=std::make_unique<Pipeline>();
        graph->sender=std::make_unique<Feed<CaptureSource>>(Profile(*w,*h,hz,bps));
        *w=graph->sender->settings().w;
        *h=graph->sender->settings().h;
        *slot=graph.release();
        return 0;
    });
}
EXPOSE int Capture(Pipeline* p,const uint8_t** data){
    return attempt([&]{
        p->sender->frame(p->latest);
        *data=p->latest.data();
        return int(p->latest.size());
    });
}
EXPOSE int CaptureStamp(Pipeline* p){
    return p&&p->sender?p->sender->stamp():0;
}
EXPOSE int StartView(Pipeline** slot,HWND target,int width,int height,int fps,int rate,int mode){
    return attempt([&]{
        auto graph=std::make_unique<Pipeline>();
        graph->receiver=std::make_unique<Output>(Profile(width,height,fps,rate,mode),target);
        *slot=graph.release();
        return 0;
    });
}
EXPOSE int Display(Pipeline* p,const uint8_t* data,int length){
    return attempt([&]{return p->receiver->show(data,UINT(length))?1:0;});
 }
// Use only the primary display's configured background. Do not open a desktop DC.
EXPOSE int AdWallpaper(uint8_t* pixels){
    using namespace Gdiplus;
    wchar_t file[32768]{};
    if(!SystemParametersInfoW(SPI_GETDESKWALLPAPER,32768,file,0)||!file[0])return 0;
    auto local=[](const wchar_t* path){
        if(!path[0]||path[1]!=L':'||path[2]!=L'\\')return false;
        wchar_t drive[]={path[0],L':',L'\\',0};
        return GetDriveTypeW(drive)==DRIVE_FIXED;
    };
    if(!local(file))return 0;
    GdiplusStartupInput startup;ULONG_PTR token;
    if(GdiplusStartup(&token,&startup,nullptr)!=Ok)return 0;
    auto decode=[&](const wchar_t* path){
        Bitmap src(path);
        if(src.GetLastStatus()!=Ok)return false;
        auto w=src.GetWidth(),h=src.GetHeight();
        if(w&&h&&uint64_t(w)*h<=120000000){
            Bitmap out(640,360,640*4,PixelFormat32bppRGB,pixels);
            Graphics g(&out);
            g.SetInterpolationMode(InterpolationModeHighQualityBicubic);
            double k=std::max(640.0/w,360.0/h);
            int dw=int(w*k+.5),dh=int(h*k+.5);
            return g.DrawImage(&src,(640-dw)/2,(360-dh)/2,dw,dh)==Ok;
        }
        return false;
    };
    bool result=decode(file);
    // Windows can keep displaying the transcoded copy after the original
    // image is moved or deleted. Never use stale cache for an empty setting.
    if(!result){
        constexpr wchar_t suffix[]=L"\\Microsoft\\Windows\\Themes\\TranscodedWallpaper";
        wchar_t cache[MAX_PATH+_countof(suffix)]{};
        if(SUCCEEDED(SHGetFolderPathW(nullptr,CSIDL_APPDATA|CSIDL_FLAG_DONT_VERIFY,
                                      nullptr,SHGFP_TYPE_CURRENT,cache))&&local(cache)
           &&wcscat_s(cache,suffix)==0){
            result=decode(cache);
        }
    }
    GdiplusShutdown(token);return result;
}
EXPOSE void AdCover(HDC dc,const BYTE* pixels,int x,int y,int w,int h,int radius,int shade,int alpha){
    using namespace Gdiplus;
    if(w<=0||h<=0||!pixels)return;
    Graphics g(dc);
    int d=std::min({2*radius,w,h});
    GraphicsPath path;
    if(d>0){
        path.AddArc(x,y,d,d,180,90);path.AddArc(x+w-d,y,d,d,270,90);
        path.AddArc(x+w-d,y+h-d,d,d,0,90);path.AddArc(x,y+h-d,d,d,90,90);
        path.CloseFigure();g.SetClip(&path);
    }
    Bitmap src(640,360,640*4,PixelFormat32bppRGB,const_cast<BYTE*>(pixels));
    double k=std::max(w/640.,h/360.);
    float sw=float(w/k),sh=float(h/k);
    g.SetInterpolationMode(InterpolationModeHighQualityBilinear);
    g.DrawImage(&src,RectF(float(x),float(y),float(w),float(h)),(640-sw)/2,(360-sh)/2,sw,sh,UnitPixel);
    if(shade){
        LinearGradientBrush gradient(Point(x,y+h/3),Point(x,y+h+1),Color(0,6,20,57),Color(204,6,20,57));
        gradient.SetWrapMode(WrapModeTileFlipY);
        g.FillRectangle(&gradient,x,y+h/3,w,h-h/3);
    }
    if(alpha>0){SolidBrush fade(Color(BYTE(alpha),246,248,251));g.FillRectangle(&fade,x,y,w,h);}
}
EXPOSE int ForceKeyFrame(Pipeline* p){
    return attempt([&]{if(!p||!p->sender)throw std::runtime_error("No capture");p->sender->force_keyframe();return 0;});
}
EXPOSE int SetCaptureBitrate(Pipeline* p,int bps){
    return attempt([&]{return p&&p->sender&&p->sender->set_bitrate(UINT(bps))?1:0;});
}
// Keep pacing local to the capture thread. No system timer changes.
EXPOSE void PaceDatagrams(int micros){
    thread_local EventPause pause;
    pause.wait(micros);
}
EXPOSE void Finish(Pipeline* p){delete p;}
#include "seal.hpp"
