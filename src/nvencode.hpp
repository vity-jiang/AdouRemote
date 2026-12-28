#pragma once
// Driver fallback for D3D11 GPUs whose codec is not exposed as an MFT.
// One outstanding picture, no B frames or lookahead, cached input registrations.
class NvEncode {
    DriverLibrary driver{L"nvEncodeAPI64.dll"};
    NV_ENCODE_API_FUNCTION_LIST api{};
    void* session=nullptr;
    NV_ENC_INITIALIZE_PARAMS init{};
    NV_ENC_CONFIG cfg{};
    NV_ENC_OUTPUT_PTR output=nullptr;
    NV_ENC_BUFFER_FORMAT pixels{};
    struct Slot {Texture texture; NV_ENC_REGISTERED_PTR registered=nullptr;};
    std::array<Slot,3> slots;
    bool key=true;
    UINT64 index=0;
    static void require(NVENCSTATUS status,const char* stage){
        if(status!=NV_ENC_SUCCESS)throw std::runtime_error(std::string(stage)+" NVENC "+std::to_string(int(status)));
    }
    NV_ENC_REGISTERED_PTR slot(ID3D11Texture2D* frame){
        for(auto& item:slots){
            if(item.texture.Get()==frame)return item.registered;
            if(!item.texture){
                NV_ENC_REGISTER_RESOURCE r{};
                r.version=NV_ENC_REGISTER_RESOURCE_VER;
                r.resourceType=NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX;
                r.width=init.encodeWidth;r.height=init.encodeHeight;
                r.resourceToRegister=frame;r.bufferFormat=pixels;
                require(api.nvEncRegisterResource(session,&r),"Register video texture");
                item.texture=frame;
                return item.registered=r.registeredResource;
            }
        }
        throw std::runtime_error("Video texture pool exhausted");
    }
public:
    ~NvEncode(){
        if(session){
            for(auto& i:slots)if(i.registered)api.nvEncUnregisterResource(session,i.registered);
            if(output)api.nvEncDestroyBitstreamBuffer(session,output);
            api.nvEncDestroyEncoder(session);
        }
    }
    void start(Device& d,Profile p){
        api.version=NV_ENCODE_API_FUNCTION_LIST_VER;
        require(driver.get<decltype(NvEncodeAPICreateInstance)>("NvEncodeAPICreateInstance")(&api),"NVENC API");
        NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS open{};
        open.version=NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER;
        open.deviceType=NV_ENC_DEVICE_TYPE_DIRECTX;
        open.device=d.gpu.Get();
        open.apiVersion=NVENCAPI_VERSION;
        require(api.nvEncOpenEncodeSessionEx(&open,&session),"Open encoder");
        bool av1=(p.mode&3)==2;
        pixels=p.hdr()?NV_ENC_BUFFER_FORMAT_YUV420_10BIT:NV_ENC_BUFFER_FORMAT_NV12;
        init.version=NV_ENC_INITIALIZE_PARAMS_VER;
        init.encodeGUID=av1?NV_ENC_CODEC_AV1_GUID:NV_ENC_CODEC_HEVC_GUID;
        init.presetGUID=NV_ENC_PRESET_P3_GUID;
        init.tuningInfo=NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY;
        init.encodeWidth=init.darWidth=p.w;
        init.encodeHeight=init.darHeight=p.h;
        init.frameRateNum=p.rate;init.frameRateDen=1;
        init.enablePTD=1;
        NV_ENC_PRESET_CONFIG preset{};
        preset.version=NV_ENC_PRESET_CONFIG_VER;
        preset.presetCfg.version=NV_ENC_CONFIG_VER;
        require(api.nvEncGetEncodePresetConfigEx(session,init.encodeGUID,init.presetGUID,init.tuningInfo,&preset),"Codec preset");
        cfg=preset.presetCfg;
        cfg.version=NV_ENC_CONFIG_VER;
        cfg.frameIntervalP=1;
        cfg.gopLength=p.rate*2;
        auto& rc=cfg.rcParams;
        rc.rateControlMode=NV_ENC_PARAMS_RC_CBR;
        rc.averageBitRate=rc.maxBitRate=p.bitrate;
        rc.enableLookahead=0;rc.lookaheadDepth=0;rc.zeroReorderDelay=1;
        const auto prim=p.hdr()?NV_ENC_VUI_COLOR_PRIMARIES_BT2020:NV_ENC_VUI_COLOR_PRIMARIES_BT709;
        const auto tf=p.hdr()?NV_ENC_VUI_TRANSFER_CHARACTERISTIC_SMPTE2084:NV_ENC_VUI_TRANSFER_CHARACTERISTIC_BT709;
        const auto mat=p.hdr()?NV_ENC_VUI_MATRIX_COEFFS_BT2020_NCL:NV_ENC_VUI_MATRIX_COEFFS_BT709;
        if(av1){
            cfg.profileGUID=NV_ENC_AV1_PROFILE_MAIN_GUID;
            auto& c=cfg.encodeCodecConfig.av1Config;
            c.repeatSeqHdr=1;c.idrPeriod=cfg.gopLength;
            c.chromaFormatIDC=1;
            c.inputPixelBitDepthMinus8=c.pixelBitDepthMinus8=p.hdr()?2:0;
            c.colorPrimaries=prim;c.transferCharacteristics=tf;c.matrixCoefficients=mat;c.colorRange=0;
        }else{
            cfg.profileGUID=p.hdr()?NV_ENC_HEVC_PROFILE_MAIN10_GUID:NV_ENC_HEVC_PROFILE_MAIN_GUID;
            auto& c=cfg.encodeCodecConfig.hevcConfig;
            c.repeatSPSPPS=1;c.idrPeriod=cfg.gopLength;
            c.chromaFormatIDC=1;c.pixelBitDepthMinus8=p.hdr()?2:0;
            auto& v=c.hevcVUIParameters;
            v.videoSignalTypePresentFlag=1;v.colourDescriptionPresentFlag=1;
            v.colourPrimaries=prim;v.transferCharacteristics=tf;v.colourMatrix=mat;
        }
        init.encodeConfig=&cfg;
        require(api.nvEncInitializeEncoder(session,&init),"Initialize encoder");
        NV_ENC_CREATE_BITSTREAM_BUFFER buffer{};
        buffer.version=NV_ENC_CREATE_BITSTREAM_BUFFER_VER;
        require(api.nvEncCreateBitstreamBuffer(session,&buffer),"Create encoder output");
        output=buffer.bitstreamBuffer;
    }
    bool bitrate(UINT bits){
        auto next=cfg;
        next.rcParams.averageBitRate=next.rcParams.maxBitRate=bits;
        NV_ENC_RECONFIGURE_PARAMS update{};
        update.version=NV_ENC_RECONFIGURE_PARAMS_VER;
        update.reInitEncodeParams=init;
        update.reInitEncodeParams.encodeConfig=&next;
        if(api.nvEncReconfigureEncoder(session,&update)!=NV_ENC_SUCCESS)return false;
        cfg=next;
        return true;
    }
    void refresh(){key=true;}
    void compress(ID3D11Texture2D* frame,Packet& bytes){
        NV_ENC_MAP_INPUT_RESOURCE map{};
        map.version=NV_ENC_MAP_INPUT_RESOURCE_VER;
        map.registeredResource=slot(frame);
        require(api.nvEncMapInputResource(session,&map),"Map encoder texture");
        struct Release{
            NvEncode& enc;
            NV_ENC_INPUT_PTR input;
            bool locked=false;
            ~Release(){
                if(locked)enc.api.nvEncUnlockBitstream(enc.session,enc.output);
                enc.api.nvEncUnmapInputResource(enc.session,input);
            }
        } release{*this,map.mappedResource};
        NV_ENC_PIC_PARAMS pic{};
        pic.version=NV_ENC_PIC_PARAMS_VER;
        pic.inputBuffer=map.mappedResource;pic.bufferFmt=map.mappedBufferFmt;
        pic.inputWidth=init.encodeWidth;pic.inputHeight=init.encodeHeight;
        pic.inputTimeStamp=index++;
        pic.pictureStruct=NV_ENC_PIC_STRUCT_FRAME;pic.outputBitstream=output;
        if(key)pic.encodePicFlags=NV_ENC_PIC_FLAG_FORCEIDR|NV_ENC_PIC_FLAG_OUTPUT_SPSPPS;
        require(api.nvEncEncodePicture(session,&pic),"Encode frame");
        key=false;
        NV_ENC_LOCK_BITSTREAM lock{};
        lock.version=NV_ENC_LOCK_BITSTREAM_VER;lock.outputBitstream=output;
        require(api.nvEncLockBitstream(session,&lock),"Encoder output");
        release.locked=true;
        if(!lock.bitstreamSizeInBytes||lock.bitstreamSizeInBytes>8*1024*1024)throw std::runtime_error("Invalid encoded length");
        auto data=static_cast<const uint8_t*>(lock.bitstreamBufferPtr);
        bytes.assign(data,data+lock.bitstreamSizeInBytes);
    }
};
