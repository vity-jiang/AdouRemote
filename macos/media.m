#import "input.h"
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <VideoToolbox/VideoToolbox.h>
#import <AVFoundation/AVFoundation.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>
#include <mach/mach_time.h>

extern void ad_audio(const int16_t *, int);
extern void ad_request_idr(void);
extern bool AdSharingAllowed(void);
extern void AdStopFromSystem(void);
extern void AdCaptureAudio(BOOL available);
static _Thread_local char failure[512];
static int fail(NSString *s){
    snprintf(failure,sizeof(failure),"%s",s.UTF8String ?: "Media failure");
    return -1;
}
const char *LastFailure(void){ return failure; }
void PaceDatagrams(int micros){ if(micros>0) usleep((useconds_t)micros); }
static int32_t nowMs(void){
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC,&t);
    return (int32_t)((uint64_t)t.tv_sec*1000 + t.tv_nsec/1000000);
}
// The window server reports mach_absolute_time. Convert only the age, since
// the transport uses the CLOCK_MONOTONIC epoch on both Mac media and input.
static int32_t displayStamp(NSNumber *displayTime){
    uint64_t at=displayTime.unsignedLongLongValue,now=mach_absolute_time();
    int32_t seen=nowMs();
    if(!at||at>now)return seen;
    static mach_timebase_info_data_t units;
    static dispatch_once_t once;
    dispatch_once(&once,^{mach_timebase_info(&units);});
    if(!units.denom)return seen;
    double age=(double)(now-at)*units.numer/units.denom/1000000.0;
    return age<=5000?(int32_t)((uint32_t)seen-(uint32_t)age):seen;
}

static void audioSample(CMSampleBufferRef sample) {
    CMAudioFormatDescriptionRef desc=CMSampleBufferGetFormatDescription(sample);
    const AudioStreamBasicDescription *fmt=desc?CMAudioFormatDescriptionGetStreamBasicDescription(desc):NULL;
    if(!fmt||fmt->mFormatID!=kAudioFormatLinearPCM||fmt->mSampleRate!=48000||
       !(fmt->mFormatFlags&kAudioFormatFlagIsFloat)||fmt->mBitsPerChannel!=32||
       fmt->mChannelsPerFrame<1||fmt->mChannelsPerFrame>2) return;
    CMItemCount count=CMSampleBufferGetNumSamples(sample);
    if(count<=0||count>8192)return;
    struct {AudioBufferList list;AudioBuffer extra;} b={0};
    CMBlockBufferRef block=NULL;
    if(CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(sample,NULL,&b.list,sizeof(b),
       kCFAllocatorDefault,kCFAllocatorDefault,kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment,&block))return;
    int16_t pcm[16384];
    int channels=fmt->mChannelsPerFrame;
    bool planar=(fmt->mFormatFlags&kAudioFormatFlagIsNonInterleaved)!=0;
    bool ok=true;
    for(int c=0;c<2;++c){
        int idx=MIN(c,channels-1);
        int plane=planar?idx:0;
        if((UInt32)plane>=b.list.mNumberBuffers){ok=false;break;}
        AudioBuffer ab=b.list.mBuffers[plane];
        int step=planar?1:channels;
        if(!ab.mData||ab.mDataByteSize<count*step*sizeof(float)){ok=false;break;}
        const float *src=(float *)ab.mData+(planar?0:idx);
        for(int i=0;i<count;++i)pcm[2*i+c]=(int16_t)(fminf(1.f,fmaxf(-1.f,src[step*i]))*32767.f);
    }
    if(ok)ad_audio(pcm,(int)count*2);
    if(block)CFRelease(block);
}

void MacPlay(const int16_t *pcm,int frames){
    @autoreleasepool{
        if(!pcm||frames<=0||frames>5760)return;
        static AVAudioEngine *engine;
        static AVAudioPlayerNode *node;
        static AVAudioFormat *format;
        static dispatch_semaphore_t capacity;
        static dispatch_once_t once;
        dispatch_once(&once,^{
            format=[[AVAudioFormat alloc] initStandardFormatWithSampleRate:48000 channels:2];
            capacity=dispatch_semaphore_create(6);
            engine=[AVAudioEngine new];node=[AVAudioPlayerNode new];
            [engine attachNode:node];
            [engine connect:node to:engine.mainMixerNode format:format];
        });
        @try{
            NSError *error=nil;
            if(!engine.running&&![engine startAndReturnError:&error])return;
            if(!node.playing)[node play];
            AVAudioPCMBuffer *buf=[[AVAudioPCMBuffer alloc]initWithPCMFormat:format frameCapacity:frames];
            if(!buf||!buf.floatChannelData)return;
            buf.frameLength=frames;
            for(int i=0;i<frames;i++)for(int c=0;c<2;c++)buf.floatChannelData[c][i]=pcm[2*i+c]/32768.f;
            if(dispatch_semaphore_wait(capacity,DISPATCH_TIME_NOW))return;
            [node scheduleBuffer:buf completionHandler:^{dispatch_semaphore_signal(capacity);}];
        }@catch(NSException *exception){[node stop];}
    }
}

static const uint8_t startCode[]={0,0,0,1};
static NSData *annexB(CMSampleBufferRef sample,BOOL requireIDR){
    if(!sample||!CMSampleBufferDataIsReady(sample))return nil;
    CMFormatDescriptionRef fmt=CMSampleBufferGetFormatDescription(sample);
    CMBlockBufferRef block=CMSampleBufferGetDataBuffer(sample);
    if(!fmt||!block)return nil;
    size_t len=CMBlockBufferGetDataLength(block);
    if(!len||len>8*1024*1024)return nil;
    NSMutableData *out=[NSMutableData dataWithCapacity:len+128];
    CFArrayRef a=CMSampleBufferGetSampleAttachmentsArray(sample,false);
    BOOL key=!(a&&CFArrayGetCount(a)&&CFDictionaryContainsKey(CFArrayGetValueAtIndex(a,0),kCMSampleAttachmentKey_NotSync));
    size_t params=0;int n=0;
    if(CMVideoFormatDescriptionGetH264ParameterSetAtIndex(fmt,0,NULL,NULL,&params,&n)||n!=4)return nil;
    if(requireIDR&&(!key||params<2))return nil;
    if(key)for(size_t i=0;i<params;i++){
        const uint8_t *p=NULL;size_t s=0;
        if(CMVideoFormatDescriptionGetH264ParameterSetAtIndex(fmt,i,&p,&s,NULL,NULL))return nil;
        [out appendBytes:startCode length:4];[out appendBytes:p length:s];
    }
    size_t off=out.length;
    [out increaseLengthBy:len];
    uint8_t *b=(uint8_t *)out.mutableBytes+off;
    if(CMBlockBufferCopyDataBytes(block,0,len,b))return nil;
    BOOL idr=NO;
    for(size_t pos=0;pos<len;){
        if(len-pos<4)return nil;
        uint32_t size;memcpy(&size,b+pos,4);size=CFSwapInt32BigToHost(size);
        if(!size||size>len-pos-4)return nil;
        if((b[pos+4]&31)==5)idr=YES;
        memcpy(b+pos,startCode,4);pos+=4+size;
    }
    return requireIDR&&!idr?nil:out;
}

// ScreenCaptureKit uses pixel sizes for its output while pointer events use
// global CoreGraphics coordinates. Mirrored outputs are one logical display.
static bool describeDisplay(CGDirectDisplayID id,ADDisplay *out){
    if(!CGDisplayIsActive(id)||CGDisplayMirrorsDisplay(id)!=kCGNullDirectDisplay)return false;
    CGRect r=CGDisplayBounds(id);
    CGDisplayModeRef mode=CGDisplayCopyDisplayMode(id);
    if(!mode)return false;
    int pw=(int)CGDisplayModeGetPixelWidth(mode),ph=(int)CGDisplayModeGetPixelHeight(mode);
    CGDisplayModeRelease(mode);
    if((pw>ph)!=(r.size.width>r.size.height)){int t=pw;pw=ph;ph=t;}
    if(CGRectIsEmpty(r)||pw<=0||ph<=0)return false;
    *out=(ADDisplay){id,(int)r.origin.x,(int)r.origin.y,(int)r.size.width,(int)r.size.height,
        pw,ph,id==CGMainDisplayID()?1:0};
    return true;
}
int ListDisplays(ADDisplay *out,int limit){
    CGDirectDisplayID ids[32];
    uint32_t n=0;
    if(CGGetActiveDisplayList(32,ids,&n)!=kCGErrorSuccess)return 0;
    int count=0;
    for(uint32_t i=0;i<n&&count<limit;i++)if(describeDisplay(ids[i],out+count))count++;
    return count;
}
int DisplaysValid(const ADDisplay *list,int count){
    if(count<1||count>8||!list)return 0;
    for(int i=0;i<count;i++){
        ADDisplay d,s=list[i];
        if(!describeDisplay((CGDirectDisplayID)s.id,&d)||d.x!=s.x||d.y!=s.y||d.w!=s.w||
           d.h!=s.h||d.pw!=s.pw||d.ph!=s.ph)return 0;
    }
    return 1;
}

// Keep audio and video registrations distinct, including on Ventura.
@interface ADAudioOutput : NSObject<SCStreamOutput>
@property(weak) SCStream *stream;
@end
@implementation ADAudioOutput
-(void)stream:(SCStream *)stream didOutputSampleBuffer:(CMSampleBufferRef)sample ofType:(SCStreamOutputType)type{
    @autoreleasepool{
        if(type==SCStreamOutputTypeAudio&&stream==self.stream&&AdSharingAllowed()&&
           sample&&CMSampleBufferIsValid(sample)&&CMSampleBufferDataIsReady(sample))audioSample(sample);
    }
}
@end

static BOOL audioStartError(NSError *error){
    return error.code==SCStreamErrorFailedToStartAudioCapture&&[error.domain isEqualToString:SCStreamErrorDomain];
}

// The transport consumes jobs in submission order. Callbacks own only their
// own result and the condition, never a raw pointer to a retiring session.
@interface ADEncodedFrame : NSObject {
@public
    NSData *data;
    int32_t stamp;
    uint32_t submitted;
    OSStatus result;
    BOOL done,force,obsolete,drained;
}
@end
@implementation ADEncodedFrame
@end

@interface ADSource : NSObject<SCStreamOutput,SCStreamDelegate>{
@public
    VTCompressionSessionRef encoder;
    CVPixelBufferRef images[8],previous;
    CVPixelBufferPoolRef pool;
    ADDisplay specs[8];
    int count,width,height;
    CMTime frameTime;
    int fps,stamp,latestStamp,emptyFrames;
    int32_t startedAt;
    int64_t lastPTS;
    NSMutableArray<ADEncodedFrame *> *jobs;
    BOOL refresh,changed,audioStartFailed;
    uint32_t lastCompose;
    NSUInteger videoOutputs,starts;
}
@property(strong) NSArray<SCStream *> *streams;
@property(strong) ADAudioOutput *audioOutput;
@property(strong) NSCondition *ready;
@property(strong) NSString *error;
@property(strong) NSData *packet;
@end
@implementation ADSource
-(instancetype)init{
    if((self=[super init])){_ready=[NSCondition new];jobs=[NSMutableArray arrayWithCapacity:2];refresh=YES;}
    return self;
}
-(void)stream:(SCStream *)stream didStopWithError:(NSError *)e{
    [_ready lock];
    BOOL active=[_streams containsObject:stream];
    // An audio startup error can reach the delegate before the start completion.
    // Let configureSource retry it without disconnecting the approved session.
    BOOL soundFailure=active&&stream==_streams.firstObject&&audioStartError(e);
    if(active){
        if(soundFailure)audioStartFailed=YES;
        _error=e.localizedDescription?:@"采集已停止";
        [_ready signal];
    }
    [_ready unlock];
    if(active&&!soundFailure)AdStopFromSystem();
}
-(void)stream:(SCStream *)stream didOutputSampleBuffer:(CMSampleBufferRef)sample ofType:(SCStreamOutputType)type{
    @autoreleasepool{
        if(type!=SCStreamOutputTypeScreen||!AdSharingAllowed()||!sample||!CMSampleBufferIsValid(sample))return;
        NSNumber *time=nil;
        CFArrayRef att=CMSampleBufferGetSampleAttachmentsArray(sample,false);
        if(att&&CFArrayGetCount(att)){
            NSDictionary *info=(__bridge NSDictionary *)CFArrayGetValueAtIndex(att,0);
            NSNumber *s=info[SCStreamFrameInfoStatus];
            if(s&&s.integerValue!=SCFrameStatusComplete)return;
            time=info[SCStreamFrameInfoDisplayTime];
        }
        CVPixelBufferRef pixel=CMSampleBufferGetImageBuffer(sample);
        if(!pixel)return;
        [_ready lock];
        NSUInteger i=_streams?[_streams indexOfObjectIdenticalTo:stream]:NSNotFound;
        if(i<(NSUInteger)count){
            ADDisplay s=specs[i];
            if(CVPixelBufferGetWidth(pixel)!=s.width||CVPixelBufferGetHeight(pixel)!=s.height||
                CVPixelBufferGetPixelFormatType(pixel)!=kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange||
                CVPixelBufferGetPlaneCount(pixel)!=2){
                _error=@"屏幕画面格式已改变，请重新授权";
            }else{
                if(images[i])CVPixelBufferRelease(images[i]);
                images[i]=CVPixelBufferRetain(pixel);
                changed=YES;
                for(int j=0;j<count;j++)if(!images[j])changed=NO;
                latestStamp=displayStamp(time);
            }
            [_ready signal];
        }
        [_ready unlock];
    }
}
-(void)close{
    [_ready lock];NSArray *active=self.streams;self.streams=nil;[_ready unlock];
    _audioOutput.stream=nil;
    for(NSUInteger i=0;i<active.count;i++){
        SCStream *s=active[i];
        NSError *error=nil;
        if(i<starts)[s stopCaptureWithCompletionHandler:nil];
        if(i<videoOutputs)[s removeStreamOutput:self type:SCStreamOutputTypeScreen error:&error];
        if(i==0&&_audioOutput)[s removeStreamOutput:_audioOutput type:SCStreamOutputTypeAudio error:&error];
    }
    _audioOutput=nil;
    if(encoder){VTCompressionSessionInvalidate(encoder);CFRelease(encoder);encoder=NULL;}
}
-(void)dealloc{
    if(encoder){VTCompressionSessionInvalidate(encoder);CFRelease(encoder);}
    for(int i=0;i<count;i++)if(images[i])CVPixelBufferRelease(images[i]);
    if(previous)CVPixelBufferRelease(previous);
    if(pool)CVPixelBufferPoolRelease(pool);
}
@end

// Each stream is independently scaled by ScreenCaptureKit. Copy only the
// visible rows into a pooled NV12 surface. No conversion on the one-screen path.
static CVPixelBufferRef compose(ADSource *s,CVPixelBufferRef *images){
    if(s->count==1)return CVPixelBufferRetain(images[0]);
    CVPixelBufferRef out=NULL;
    if(CVPixelBufferPoolCreatePixelBuffer(NULL,s->pool,&out)!=kCVReturnSuccess)return NULL;
    if(CVPixelBufferLockBaseAddress(out,0)){CVPixelBufferRelease(out);return NULL;}
    for(int p=0;p<2;p++)
        memset(CVPixelBufferGetBaseAddressOfPlane(out,p),p?128:16,
            CVPixelBufferGetHeightOfPlane(out,p)*CVPixelBufferGetBytesPerRowOfPlane(out,p));
    BOOL ok=YES;
    for(int i=0;i<s->count;i++){
        ADDisplay d=s->specs[i];
        CVPixelBufferRef image=images[i];
        if(CVPixelBufferLockBaseAddress(image,kCVPixelBufferLock_ReadOnly)){ok=NO;break;}
        for(int plane=0;plane<2;plane++){
            size_t stride=CVPixelBufferGetBytesPerRowOfPlane(out,plane);
            size_t step=CVPixelBufferGetBytesPerRowOfPlane(image,plane);
            const uint8_t *src=CVPixelBufferGetBaseAddressOfPlane(image,plane);
            uint8_t *dst=(uint8_t *)CVPixelBufferGetBaseAddressOfPlane(out,plane)+(d.top>>plane)*stride+d.left;
            for(int row=0;row<(d.height>>plane);row++)memcpy(dst+row*stride,src+row*step,d.width);
        }
        CVPixelBufferUnlockBaseAddress(image,kCVPixelBufferLock_ReadOnly);
    }
    CVPixelBufferUnlockBaseAddress(out,0);
    if(!ok){CVPixelBufferRelease(out);return NULL;}
    return out;
}
static BOOL setInt(VTCompressionSessionRef enc,CFStringRef key,int value){
    return VTSessionSetProperty(enc,key,(__bridge CFNumberRef)@(value))==noErr;
}
static OSStatus openEncoder(ADSource *s,int bps,BOOL lowLatency){
    NSMutableDictionary *settings=[@{
        (__bridge NSString*)kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder:@YES
    } mutableCopy];
    if(lowLatency)settings[(__bridge NSString*)kVTVideoEncoderSpecification_EnableLowLatencyRateControl]=@YES;
    VTCompressionSessionRef enc=NULL;
    OSStatus err=VTCompressionSessionCreate(NULL,s->width,s->height,kCMVideoCodecType_H264,
        (__bridge CFDictionaryRef)settings,NULL,NULL,NULL,NULL,&enc);
    if(err||!enc){
        if(enc){VTCompressionSessionInvalidate(enc);CFRelease(enc);}
        return err?:kVTVideoEncoderNotAvailableNowErr;
    }
    VTSessionSetProperty(enc,kVTCompressionPropertyKey_RealTime,kCFBooleanTrue);
    // Low-latency rate control chooses High automatically, with no B frames
    // or lookahead. Only the compatibility encoder needs explicit constraints.
    if(!lowLatency){
        VTSessionSetProperty(enc,kVTCompressionPropertyKey_ProfileLevel,kVTProfileLevel_H264_Main_AutoLevel);
        err=VTSessionSetProperty(enc,kVTCompressionPropertyKey_AllowFrameReordering,kCFBooleanFalse);
        setInt(enc,kVTCompressionPropertyKey_MaxFrameDelayCount,1);
        setInt(enc,kVTCompressionPropertyKey_MaxKeyFrameInterval,2*s->fps);
    }
    setInt(enc,kVTCompressionPropertyKey_ExpectedFrameRate,s->fps);
    if(!err)err=VTSessionSetProperty(enc,kVTCompressionPropertyKey_AverageBitRate,(__bridge CFNumberRef)@(bps));
    if(!err)err=VTCompressionSessionPrepareToEncodeFrames(enc);
    if(err){VTCompressionSessionInvalidate(enc);CFRelease(enc);return err;}
    s->encoder=enc;
    return noErr;
}
void AdReadScreens(void (^reply)(SCShareableContent *,NSError *)){
    // Use the same privileged query for the local check and the actual session.
    // Never use the current-process-only query, which can return redacted results.
    [SCShareableContent getShareableContentExcludingDesktopWindows:NO onScreenWindowsOnly:NO
        completionHandler:reply];
}
NSString *AdScreenProblem(SCShareableContent *content,NSError *error){
    if(error){
        if([error.domain isEqualToString:SCStreamErrorDomain]){
            switch(error.code){
            case SCStreamErrorUserDeclined:
                return @"录屏未授权（-3801）。如更新后开关已开，请移除旧授权并重新添加当前应用，再退出重开。";
            case SCStreamErrorMissingEntitlements:
                return @"系统报告应用缺少采集权限声明（-3803）。请查看“录屏权限”详情。";
            case SCStreamErrorFailedNoMatchingApplicationContext:
                return @"系统无法匹配当前应用（-3806）。请从“应用程序”打开新版阿斗远程。";
            case SCStreamErrorNoDisplayList:
            case SCStreamErrorNoCaptureSource:
                return [NSString stringWithFormat:@"系统找不到可共享的屏幕（%ld）。请唤醒显示器后重试。",(long)error.code];
            }
        }
        return [NSString stringWithFormat:@"读取屏幕列表失败（%@ %ld），请查看“录屏权限”详情。",error.domain,(long)error.code];
    }
    if(!content.displays.count)return @"未找到可共享的屏幕，请确认显示器已唤醒后重试。";
    return nil;
}
enum { ADRetryWithoutAudio = -2 };
static int configureSource(ADSource *s,int *width,int *height,int hz,int bps,BOOL audio){
    if(!AdSharingAllowed())return fail(@"本次授权已结束");
    dispatch_semaphore_t done=dispatch_semaphore_create(0);
    __block SCShareableContent *content;
    __block NSError *failureError;
    AdReadScreens(^(SCShareableContent *result,NSError *error){
        content=result;failureError=error;dispatch_semaphore_signal(done);
    });
    if(dispatch_semaphore_wait(done,dispatch_time(DISPATCH_TIME_NOW,6*NSEC_PER_SEC)))return fail(@"读取屏幕列表超时");
    if(!AdSharingAllowed())return fail(@"本次授权已结束");
    NSString *problem=AdScreenProblem(content,failureError);
    if(problem)return fail(problem);
    if(!DisplaysValid(s->specs,s->count))return fail(@"共享屏幕已改变，请重新授权");
    NSMutableArray *excluded=[NSMutableArray array];
    for(SCRunningApplication *app in content.applications)if(app.processID==getpid())[excluded addObject:app];
    if(!excluded.count)return fail(@"无法排除本机协助窗口，已取消共享");
    if(s->count>1){
        NSDictionary *attrs=@{
            (__bridge NSString *)kCVPixelBufferWidthKey:@(*width),
            (__bridge NSString *)kCVPixelBufferHeightKey:@(*height),
            (__bridge NSString *)kCVPixelBufferPixelFormatTypeKey:@(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange),
            (__bridge NSString *)kCVPixelBufferIOSurfacePropertiesKey:@{}
        };
        if(CVPixelBufferPoolCreate(NULL,NULL,(__bridge CFDictionaryRef)attrs,&s->pool))
            return fail(@"无法初始化多屏画面");
    }
    s->fps=hz;s->frameTime=CMTimeMake(1,hz);
    OSStatus err=openEncoder(s,bps,YES);
    if(err)err=openEncoder(s,bps,NO);
    if(err)return fail([NSString stringWithFormat:@"无法建立 H.264 编码器 (%d)",err]);
    NSMutableArray<SCStream *> *streams=[NSMutableArray array];
    for(int i=0;i<s->count;i++){
        ADDisplay item=s->specs[i];
        SCDisplay *display=nil;
        for(SCDisplay *d in content.displays)if(d.displayID==item.id){display=d;break;}
        if(!display)return fail(@"已选屏幕不可用，请重新授权");
        SCContentFilter *filter=[[SCContentFilter alloc]initWithDisplay:display excludingApplications:excluded exceptingWindows:@[]];
        SCStreamConfiguration *cfg=[SCStreamConfiguration new];
        cfg.width=item.width;cfg.height=item.height;cfg.minimumFrameInterval=CMTimeMake(1,hz);
        cfg.queueDepth=4;cfg.showsCursor=AdIncludeCursor();cfg.pixelFormat=kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange;
        cfg.capturesAudio=audio&&i==0;
        if(cfg.capturesAudio){cfg.excludesCurrentProcessAudio=YES;cfg.sampleRate=48000;cfg.channelCount=2;}
        SCStream *stream=[[SCStream alloc]initWithFilter:filter configuration:cfg delegate:s];
        if(!stream)return fail(@"无法创建共享画面");
        [streams addObject:stream];
    }
    s.streams=[streams copy];
    dispatch_time_t deadline=dispatch_time(DISPATCH_TIME_NOW,6*NSEC_PER_SEC);
    for(SCStream *stream in streams){
        NSError *error=nil;
        dispatch_queue_attr_t attr=dispatch_queue_attr_make_with_qos_class(DISPATCH_QUEUE_SERIAL,QOS_CLASS_USER_INTERACTIVE,0);
        if(![stream addStreamOutput:s type:SCStreamOutputTypeScreen sampleHandlerQueue:dispatch_queue_create("cn.adou.video",attr) error:&error])
            return fail(error.localizedDescription?:@"屏幕输出不可用");
        s->videoOutputs++;
        if(audio&&stream==streams.firstObject){
            ADAudioOutput *output=[ADAudioOutput new];
            // macOS 13 can write through the NSError ** on failure. Never pass nil.
            if(![stream addStreamOutput:output type:SCStreamOutputTypeAudio
                    sampleHandlerQueue:dispatch_queue_create("cn.adou.sound",DISPATCH_QUEUE_SERIAL) error:&error])
                return ADRetryWithoutAudio;
            output.stream=stream;
            s.audioOutput=output;
        }
        if(!AdSharingAllowed())return fail(@"本次授权已结束");
        dispatch_semaphore_t start=dispatch_semaphore_create(0);
        s->starts++;
        [stream startCaptureWithCompletionHandler:^(NSError *err){failureError=err;dispatch_semaphore_signal(start);}];
        if(dispatch_semaphore_wait(start,deadline))return fail(@"启动共享超时");
        if(audio&&stream==streams.firstObject){
            [s.ready lock];BOOL failed=s->audioStartFailed;[s.ready unlock];
            if(audioStartError(failureError)||(failed&&!failureError))return ADRetryWithoutAudio;
        }
        if(failureError)return fail(failureError.localizedDescription);
    }
    s->startedAt=nowMs();
    return 0;
}
int StartDisplays(void **out,const ADDisplay *list,int n,int w,int h,int hz,int bps){
    @autoreleasepool{
        if(!out||!DisplaysValid(list,n)||w<160||h<90||w>3840||h>2160||hz<1||hz>120||bps<=0)return fail(@"共享屏幕配置无效");
        for(int i=0;i<n;i++){
            ADDisplay d=list[i];
            if(d.left<0||d.top<0||d.width<2||d.height<2||d.width>w-d.left||d.height>h-d.top||
                ((d.left|d.top|d.width|d.height)&1))return fail(@"共享屏幕布局无效");
        }
        BOOL audio=YES;
        for(;;){
            ADSource *s=[ADSource new];
            s->count=n;s->width=w;s->height=h;
            memcpy(s->specs,list,sizeof(ADDisplay)*n);
            int ret=configureSource(s,&w,&h,hz,bps,audio);
            if(ret<0){
                [s close];
                if(audio&&ret==ADRetryWithoutAudio){audio=NO;continue;}
                return ret;
            }
            AdCaptureAudio(audio);
            *out=(__bridge_retained void *)s;return 0;
        }
    }
}
int SetCaptureBitrate(void *p,int bps){
    @autoreleasepool{return setInt(((__bridge ADSource *)p)->encoder,kVTCompressionPropertyKey_AverageBitRate,bps)?1:0;}
}
// Only the Rust capture thread touches the list, refresh and obsolete flags.
// Never release a dependent frame across a new transport generation.
static void requestIndependentFrame(ADSource *s){
    for(ADEncodedFrame *job in s->jobs){
        if(job->force&&!job->obsolete)return;
        job->obsolete=YES;
    }
    s->refresh=YES;
}
int ForceKeyFrame(void *p){
    @autoreleasepool{requestIndependentFrame((__bridge ADSource *)p);return 0;}
}
int CaptureStamp(void *p){return ((__bridge ADSource *)p)->stamp;}

static int encodePicture(ADSource *s,int32_t stamp){
    ADEncodedFrame *job=[ADEncodedFrame new];
    job->stamp=stamp;
    job->submitted=(uint32_t)nowMs();
    job->force=s->refresh;
    s->refresh=NO;
    [s->jobs addObject:job];
    NSCondition *ready=s.ready;
    NSDictionary *opts=job->force?@{(__bridge NSString*)kVTEncodeFrameOptionKey_ForceKeyFrame:@YES}:nil;
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC,&t);
    int64_t us=(int64_t)t.tv_sec*1000000+t.tv_nsec/1000;
    s->lastPTS=MAX(s->lastPTS+1,us);
    OSStatus err=VTCompressionSessionEncodeFrameWithOutputHandler(s->encoder,s->previous,
        CMTimeMake(s->lastPTS,1000000),s->frameTime,(__bridge CFDictionaryRef)opts,NULL,
        ^(OSStatus result,VTEncodeInfoFlags flags,CMSampleBufferRef sample){
            @autoreleasepool{
                NSData *bytes=(!result&&!(flags&kVTEncodeInfo_FrameDropped))?annexB(sample,job->force):nil;
                [ready lock];
                job->data=bytes;job->result=result;job->done=YES;
                [ready signal];[ready unlock];
            }
        });
    if(err)return fail([NSString stringWithFormat:@"视频编码提交失败 (%d)",err]);
    return 0;
}
int Capture(void *p,const uint8_t **out){
    @autoreleasepool{
        ADSource *s=(__bridge ADSource *)p;*out=NULL;
        uint32_t begin=(uint32_t)nowMs();
        for(;;){
            if(!AdSharingAllowed())return fail(@"共享已停止");
            uint32_t now=(uint32_t)nowMs();
            ADEncodedFrame *first=s->jobs.firstObject;
            [s.ready lock];
            if(s.error){[s.ready unlock];return fail(s.error);}
            if(first&&first->done){
                [s.ready unlock];
                [s->jobs removeObjectAtIndex:0];
                if(first->obsolete)continue;
                if(first->result)return fail([NSString stringWithFormat:@"视频编码失败 (%d)",first->result]);
                if(!first->data.length){
                    // A missing reference invalidates all its successors. Do not
                    // discard a P-frame and then forward a broken prediction chain.
                    requestIndependentFrame(s);
                    if(++s->emptyFrames>8)return fail(@"未收到可用的 H.264 视频帧");
                    return 0;
                }
                if(!AdSharingAllowed())return fail(@"共享已停止");
                s->emptyFrames=0;s->stamp=first->stamp;
                s.packet=first->data;*out=first->data.bytes;
                return (int)first->data.length;
            }
            // Some older encoders buffer their last sample on an idle desktop.
            // Drain only on a stalled job and never while holding the callback lock.
            if(first&&now-first->submitted>=80&&!first->drained){
                first->drained=YES;
                [s.ready unlock];
                OSStatus err=VTCompressionSessionCompleteFrames(s->encoder,kCMTimeInvalid);
                if(err)return fail([NSString stringWithFormat:@"视频编码刷新失败 (%d)",err]);
                continue;
            }
            if(first&&now-first->submitted>1500){
                [s.ready unlock];return fail(@"视频编码响应超时");
            }
            if(!s->previous&&!s->changed&&now-(uint32_t)s->startedAt>6000){
                [s.ready unlock];return fail(@"屏幕采集首帧超时");
            }
            // At most two queued VT results, consumed strictly in submission
            // order. When full, ScreenCaptureKit keeps replacing raw surfaces.
            BOOL due=s->count==1||s->refresh||!s->lastCompose||now-s->lastCompose>=1000/s->fps;
            BOOL source=s->changed||(s->refresh&&s->previous);
            if(s->jobs.count>=2||!due||!source){
                uint32_t elapsed=now-begin;
                if(elapsed>=12){[s.ready unlock];return 0;}
                uint32_t wait=12-elapsed;
                if(source&&!due)wait=MIN(wait,1000/s->fps-(now-s->lastCompose));
                [s.ready waitUntilDate:[NSDate dateWithTimeIntervalSinceNow:wait/1000.0]];
                [s.ready unlock];
                continue;
            }
            CVPixelBufferRef frames[8]={0};
            int32_t stamp=(int32_t)now;
            if(s->changed){
                for(int i=0;i<s->count;i++)frames[i]=CVPixelBufferRetain(s->images[i]);
                s->changed=NO;stamp=s->latestStamp;
            }
            [s.ready unlock];
            if(frames[0]){
                s->lastCompose=now;
                CVPixelBufferRef picture=compose(s,frames);
                for(int i=0;i<s->count;i++)CVPixelBufferRelease(frames[i]);
                if(!picture)return fail(@"无法合成多屏画面");
                if(s->previous)CVPixelBufferRelease(s->previous);
                s->previous=picture;
            }
            if(!AdSharingAllowed())return fail(@"共享已停止");
            if(encodePicture(s,stamp)<0)return -1;
        }
    }
}

@interface ADView : NSObject {
@public
    CMVideoFormatDescriptionRef fmt;
    int64_t sequence;
    int fps,w,h;
    BOOL waitIDR;
    int32_t requested;
}
@property(strong) NSData *sps,*pps;
@property(strong) AVSampleBufferDisplayLayer *layer;
@end
@implementation ADView
-(void)dealloc{if(fmt)CFRelease(fmt);}
@end

static size_t findStart(const uint8_t *p,size_t len,size_t from,size_t *skip){
    for(size_t i=from;i+3<len;i++){
        if(p[i]||p[i+1])continue;
        if(p[i+2]==1){*skip=3;return i;}
        if(!p[i+2]&&p[i+3]==1){*skip=4;return i;}
    }
    return len;
}
static int requestIDR(ADView *v){
    int32_t now=nowMs();
    if(!v->requested||(uint32_t)now-(uint32_t)v->requested>=250){
        v->requested=now;ad_request_idr();
    }
    v->waitIDR=YES;return 0;
}
static int present(ADView *v,const uint8_t *p,size_t len){
    NSMutableData *video=[NSMutableData dataWithCapacity:len+32];
    BOOL idr=NO,hasSlice=NO,changed=NO;
    size_t skip=0,off=0;
    BOOL annex=findStart(p,MIN(len,(size_t)12),0,&skip)==0;
    size_t units=0;
    while(off<len){
        if(++units>4096)return requestIDR(v);
        size_t end=0,begin=0;
        if(annex){
            begin=off+skip;
            end=findStart(p,len,begin,&skip);
            off=end;
            while(end>begin&&p[end-1]==0)--end;
        }else{
            if(len-off<4)return requestIDR(v);
            uint32_t n;memcpy(&n,p+off,4);n=CFSwapInt32BigToHost(n);
            begin=off+4;end=begin+n;if(end>len)return requestIDR(v);off=end;
        }
        if(end<=begin)continue;
        size_t count=end-begin;
        int type=p[begin]&31;
        if(type==7||type==8){
            if(count>65535)return requestIDR(v);
            NSData *unit=[NSData dataWithBytes:p+begin length:count];
            if(type==7&&![unit isEqualToData:v.sps]){v.sps=unit;changed=YES;}
            if(type==8&&![unit isEqualToData:v.pps]){v.pps=unit;changed=YES;}
        }else if(type==1||type==5||type==6){
            if(type==5)idr=YES;
            if(type==1||type==5)hasSlice=YES;
            uint32_t n=CFSwapInt32HostToBig((uint32_t)count);
            [video appendBytes:&n length:4];[video appendBytes:p+begin length:count];
        }
    }
    if(changed&&v->fmt){CFRelease(v->fmt);v->fmt=NULL;v->waitIDR=YES;}
    if(!v->fmt&&v.sps&&v.pps){
        const uint8_t *sets[]={v.sps.bytes,v.pps.bytes};
        const size_t sizes[]={v.sps.length,v.pps.length};
        if(CMVideoFormatDescriptionCreateFromH264ParameterSets(NULL,2,sets,sizes,4,&v->fmt))return requestIDR(v);
        CMVideoDimensions dim=CMVideoFormatDescriptionGetDimensions(v->fmt);
        if(dim.width<v->w||dim.height<v->h||dim.width>v->w+31||dim.height>v->h+31){
            CFRelease(v->fmt);v->fmt=NULL;return requestIDR(v);
        }
    }
    if(!hasSlice)return 0;
    if(!v->fmt||(v->waitIDR&&!idr))return requestIDR(v);
    CMBlockBufferRef block=NULL;
    OSStatus err=CMBlockBufferCreateWithMemoryBlock(NULL,NULL,video.length,kCFAllocatorDefault,NULL,0,video.length,0,&block);
    if(err)return requestIDR(v);
    err=CMBlockBufferReplaceDataBytes(video.bytes,block,0,video.length);
    CMSampleBufferRef sample=NULL;
    CMSampleTimingInfo timing={CMTimeMake(1,v->fps),CMTimeMake(v->sequence++,v->fps),kCMTimeInvalid};
    size_t bytes=video.length;
    if(!err)err=CMSampleBufferCreateReady(NULL,block,v->fmt,1,1,&timing,1,&bytes,&sample);
    CFRelease(block);
    if(err||!sample)return requestIDR(v);
    CFMutableDictionaryRef info=(CFMutableDictionaryRef)CFArrayGetValueAtIndex(CMSampleBufferGetSampleAttachmentsArray(sample,true),0);
    CFDictionarySetValue(info,kCMSampleAttachmentKey_DisplayImmediately,kCFBooleanTrue);
    if(!idr)CFDictionarySetValue(info,kCMSampleAttachmentKey_NotSync,kCFBooleanTrue);
    AVSampleBufferDisplayLayer *layer=v.layer;
    if(layer.status==AVQueuedSampleBufferRenderingStatusFailed||!layer.readyForMoreMediaData){
        [layer flush];
        if(!idr){CFRelease(sample);return requestIDR(v);}
    }
    [layer enqueueSampleBuffer:sample];
    CFRelease(sample);v->waitIDR=NO;return 1;
}
int StartView(void **out,void *target,int width,int height,int fps,int rate){
    @autoreleasepool{
        if(!target)return fail(@"显示窗口已关闭");
        ADView *view=[ADView new];
        view.layer=CFBridgingRelease(target);
        view->w=width;view->h=height;view->fps=fps;view->waitIDR=YES;
        *out=(__bridge_retained void*)view;return 0;
    }
}
int Display(void *p,const uint8_t *data,int size){
    @autoreleasepool{
        if(!data||size<4||size>8*1024*1024)return 0;
        return present((__bridge ADView *)p,data,(size_t)size);
    }
}
void Finish(void *p){
    @autoreleasepool{
        id item=CFBridgingRelease(p);
        if([item isKindOfClass:ADSource.class])[(ADSource *)item close];
        else if([item isKindOfClass:ADView.class]){
            ADView *v=item;
            dispatch_async(dispatch_get_main_queue(),^{[v.layer flushAndRemoveImage];});
        }
    }
}

