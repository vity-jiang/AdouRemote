#pragma once
#include <windows.h>
#include <wrl/client.h>
#include <d3d11_4.h>
#include <dxgi1_6.h>
#include <mfapi.h>
#include <mfidl.h>
#include <mferror.h>
#include <mftransform.h>
#include <codecapi.h>
#include <wmcodecdsp.h>
#include <algorithm>
#include <array>
#include <atomic>
#include <chrono>
#include <cstdint>
#include <cstdio>
#include <memory>
#include <string>
#include <vector>
#include <stdexcept>
#include <thread>
#include <utility>
#include <functional>
#include <deque>
#include <mutex>
#include <numeric>
#include <cmath>

namespace lab {
using Microsoft::WRL::ComPtr;
using Clock=std::chrono::steady_clock;
using Time=Clock::time_point;
inline double elapsed(Time start,Time end=Clock::now()){
    return std::chrono::duration<double,std::milli>(end-start).count();
}
inline void check(HRESULT hr,const char* stage){
    if(FAILED(hr)){
        char text[160]{};
        sprintf_s(text,"%s (0x%08X)",stage,static_cast<unsigned>(hr));
        throw std::runtime_error(text);
    }
}
struct Runtime {
    Runtime(){
        check(CoInitializeEx(nullptr,COINIT_MULTITHREADED),"COM");
        auto hr=MFStartup(MF_VERSION, MFSTARTUP_FULL);
        if(FAILED(hr))CoUninitialize();
        check(hr,"Media Foundation");
    }
    ~Runtime(){MFShutdown();CoUninitialize();}
    Runtime(const Runtime&)=delete;
};
struct Encoders {
    IMFActivate** items=nullptr;
    UINT32 size=0;
    Encoders(GUID input,GUID output){
        MFT_REGISTER_TYPE_INFO in{MFMediaType_Video,input};
        MFT_REGISTER_TYPE_INFO out{MFMediaType_Video,output};
        check(MFTEnumEx(MFT_CATEGORY_VIDEO_ENCODER,MFT_ENUM_FLAG_HARDWARE|MFT_ENUM_FLAG_SORTANDFILTER,
                        &in,&out,&items,&size),"Hardware encoder enumeration");
    }
    ~Encoders(){
        for(UINT32 n=0;n<size;++n) items[n]->Release();
        CoTaskMemFree(items);
    }
    Encoders(const Encoders&)=delete;
};
struct Monitor{
    ComPtr<IDXGIAdapter1> gpu;
    ComPtr<IDXGIOutput1> output;
    DXGI_OUTPUT_DESC display{};
    bool hdr() const{
        ComPtr<IDXGIOutput6> port;
        DXGI_OUTPUT_DESC1 desc{};
        return SUCCEEDED(output.As(&port))&&SUCCEEDED(port->GetDesc1(&desc))
            &&desc.ColorSpace==DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
    }
    int width() const {return display.DesktopCoordinates.right-display.DesktopCoordinates.left;}
    int height() const {return display.DesktopCoordinates.bottom-display.DesktopCoordinates.top;}
    explicit Monitor(HMONITOR selected=nullptr){
        ComPtr<IDXGIFactory1> factory;
        check(CreateDXGIFactory1(IID_PPV_ARGS(&factory)),"DXGI");
        const auto primary=selected ? selected : MonitorFromPoint({0,0},MONITOR_DEFAULTTOPRIMARY);
        for(UINT n=0;;++n){
            ComPtr<IDXGIAdapter1> adapter;
            auto hr=factory->EnumAdapters1(n,&adapter);
            if(hr==DXGI_ERROR_NOT_FOUND)break;
            check(hr,"DXGI adapter");
            for(UINT m=0;;++m){
                ComPtr<IDXGIOutput> port;
                hr=adapter->EnumOutputs(m,&port);
                if(hr==DXGI_ERROR_NOT_FOUND)break;
                check(hr,"DXGI output");
                check(port->GetDesc(&display),"Display info");
                if(display.AttachedToDesktop && display.Monitor==primary){
                    gpu=adapter;
                    check(port.As(&output),"DXGI 1.2");
                    return;
                }
            }
        }
        throw std::runtime_error("Selected display unavailable");
    }
};
struct Device {
    Monitor screen;
    ComPtr<ID3D11Device> gpu;
    ComPtr<ID3D11DeviceContext> context;
    ComPtr<IMFDXGIDeviceManager> manager;
    explicit Device(HMONITOR selected=nullptr):screen(selected){
        check(D3D11CreateDevice(screen.gpu.Get(),D3D_DRIVER_TYPE_UNKNOWN,nullptr,
              D3D11_CREATE_DEVICE_VIDEO_SUPPORT|D3D11_CREATE_DEVICE_BGRA_SUPPORT,nullptr,0,
              D3D11_SDK_VERSION,&gpu,nullptr,&context),"D3D11 video");
        ComPtr<ID3D11Multithread> mt;
        check(context.As(&mt),"D3D11 thread protection");
        mt->SetMultithreadProtected(TRUE);
        UINT token;
        check(MFCreateDXGIDeviceManager(&token,&manager),"DXGI manager");
        check(manager->ResetDevice(gpu.Get(),token),"Attach GPU");
    }
    ComPtr<ID3D11Texture2D> surface(UINT w,UINT h,DXGI_FORMAT fmt,UINT binds) const{
        D3D11_TEXTURE2D_DESC d{};
        d.Width=w;d.Height=h;d.MipLevels=d.ArraySize=1;d.Format=fmt;
        d.SampleDesc.Count=1;d.BindFlags=binds;
        ComPtr<ID3D11Texture2D> p;
        check(gpu->CreateTexture2D(&d,nullptr,&p),"Video texture");
        return p;
    }
};
}
