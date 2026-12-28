#import "input.h"
#import <CoreServices/CoreServices.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <QuartzCore/QuartzCore.h>
#import <SystemConfiguration/SystemConfiguration.h>
#include <net/if.h>
#import "fullscreen.h"
extern void ad_request_idr(void);

// Scope shortcuts to the viewer. AppKit can route Command shortcuts before
// sendEvent:, while plain function keys normally go directly to sendEvent:.
@protocol ADPresentationDelegate <NSWindowDelegate>
-(void)preparePresentation:(NSWindow *)w entering:(BOOL)enter;
@end
@interface ADViewerWindow : NSWindow
@property(nonatomic) BOOL changingPresentation;
-(void)toggleViewerFullScreen:(id)sender;
@end
@implementation ADViewerWindow
-(BOOL)handleLocalShortcut:(NSEvent *)e{
    if(e.type!=NSEventTypeKeyDown&&e.type!=NSEventTypeKeyUp)return NO;
    NSEventModifierFlags m=e.modifierFlags;
    BOOL full=ADFullScreenKey(e.keyCode,(m&NSEventModifierFlagControl)!=0,
        (m&NSEventModifierFlagCommand)!=0,(m&NSEventModifierFlagOption)!=0,
        (m&NSEventModifierFlagShift)!=0);
    if(!full&&e.keyCode!=111)return NO;
    if(e.type==NSEventTypeKeyDown&&!e.isARepeat){
        if(full)[self toggleViewerFullScreen:nil];
        else [self performClose:nil];
    }
    return YES;
}
-(void)toggleViewerFullScreen:(id)sender{
    if(self.changingPresentation||!self.keyWindow||self.attachedSheet||NSApp.modalWindow)return;
    // Arm the watchdog even when the system silently ignores the request.
    [(id<ADPresentationDelegate>)self.delegate preparePresentation:self
        entering:(self.styleMask&NSWindowStyleMaskFullScreen)==0];
    if(self.changingPresentation)[self toggleFullScreen:sender];
}
-(BOOL)performKeyEquivalent:(NSEvent *)e{
    if([self handleLocalShortcut:e])return YES;
    return [super performKeyEquivalent:e];
}
-(void)sendEvent:(NSEvent *)e{
    if(![self handleLocalShortcut:e])[super sendEvent:e];
}
@end

#import <Security/Security.h>
#include <stdatomic.h>

extern char *ad_devices(int);
extern void ad_release_list(char *);
extern int ad_revoke(const char *);
extern int ad_boot(void),ad_start(void);
extern void ad_focus(uint64_t),ad_end(uint64_t);
extern char *ad_preview_path(const char *),*ad_summary(const char *);
extern const uint8_t *ad_placeholder(void);
static NSString *previewPath(NSString *code){
    char *raw=ad_preview_path(code.UTF8String);
    NSString *path=raw?[NSString stringWithUTF8String:raw]:@"";
    ad_release_list(raw);
    return path;
}
extern uint64_t ad_connect(const char*,const char*,uint8_t);
extern void ad_poll(void),ad_stop(void),ad_refresh(void),ad_copy(void);
extern void ad_options(int,int),ad_clip(const char*);
extern int ad_load_ethernet(void),ad_set_ethernet(int);
extern void ad_files(uint64_t,const char *const *,size_t),ad_file_action(int,uint64_t);

static NSString *str(const char *s){return s?([NSString stringWithUTF8String:s]?:@""):@"";}
// Only consider physical interfaces with a currently configured IPv4 gateway.
void MacPhysicalRoutes(uint32_t *wired,uint32_t *wifi){
    @autoreleasepool{
        SCDynamicStoreRef store=SCDynamicStoreCreate(NULL,CFSTR("AdouRemote"),NULL,NULL);
        if(!store)return;
        NSArray *patterns=@[@"State:/Network/Service/[^/]+/IPv4$"];
        NSDictionary *states=CFBridgingRelease(SCDynamicStoreCopyMultiple(store,NULL,(__bridge CFArrayRef)patterns));
        CFRelease(store);
        NSMutableSet *routed=[NSMutableSet set];
        for(NSDictionary *state in states.allValues){
            NSString *name=state[@"InterfaceName"];
            if(name.length && [state[@"Router"] length] && [state[@"Addresses"] count])
                [routed addObject:name];
        }
        if(!routed.count)return;
        NSArray *interfaces=CFBridgingRelease(SCNetworkInterfaceCopyAll());
        for(id item in interfaces){
            SCNetworkInterfaceRef iface=(__bridge SCNetworkInterfaceRef)item;
            NSString *name=(__bridge NSString *)SCNetworkInterfaceGetBSDName(iface);
            if(!name || ![routed containsObject:name])continue;
            CFStringRef type=SCNetworkInterfaceGetInterfaceType(iface);
            if(!type)continue;
            if(!*wired && CFEqual(type,kSCNetworkInterfaceTypeEthernet))
                *wired=if_nametoindex(name.UTF8String);
            if(!*wifi && CFEqual(type,kSCNetworkInterfaceTypeIEEE80211))
                *wifi=if_nametoindex(name.UTF8String);
        }
    }
}
static NSMutableDictionary *keyQuery(void){
    return [@{(__bridge id)kSecClass:(__bridge id)kSecClassGenericPassword,
        (__bridge id)kSecAttrService:@"cn.adou.remote.identity",
        (__bridge id)kSecAttrAccount:@"device.v1"} mutableCopy];
}
int MacLoadIdentity(uint8_t *out,int capacity){
    @autoreleasepool{
        NSMutableDictionary *q=keyQuery();
        q[(__bridge id)kSecReturnData]=@YES;
        CFTypeRef result=NULL;
        OSStatus s=SecItemCopyMatching((__bridge CFDictionaryRef)q,&result);
        if(s==errSecItemNotFound)return 0;
        NSData *data=CFBridgingRelease(result);
        if(s||![data isKindOfClass:NSData.class]||!data.length||capacity<=0||data.length>(NSUInteger)capacity)return -1;
        memcpy(out,data.bytes,data.length);return (int)data.length;
    }
}
int MacSaveIdentity(const uint8_t *data,int size){
    @autoreleasepool{
        NSMutableDictionary *q=keyQuery();
        q[(__bridge id)kSecAttrLabel]=@"阿斗远程设备身份";
        q[(__bridge id)kSecValueData]=[NSData dataWithBytes:data length:size];
        return SecItemAdd((__bridge CFDictionaryRef)q,NULL)==errSecSuccess;
    }
}

static atomic_bool sharing;
bool AdSharingAllowed(void){return atomic_load(&sharing);}
bool AdIncludeCursor(void){return true;}
// Read the wallpaper file chosen for the main display, never a screen image.
int AdWallpaper(uint8_t *out){
    @autoreleasepool {
        __block NSURL *url=nil;
        dispatch_sync(dispatch_get_main_queue(),^{
            NSScreen *primary=NSScreen.screens.firstObject;
            if(primary)url=[NSWorkspace.sharedWorkspace desktopImageURLForScreen:primary];
        });
        if(!url.isFileURL)return 0;
        NSNumber *regular=nil,*local=nil;
        [url getResourceValue:&regular forKey:NSURLIsRegularFileKey error:nil];
        [url getResourceValue:&local forKey:NSURLVolumeIsLocalKey error:nil];
        if(!regular.boolValue||!local.boolValue)return 0;
        NSImage *image=[[NSImage alloc]initWithContentsOfURL:url];
        CGImageRef cg=[image CGImageForProposedRect:NULL context:nil hints:nil];
        if(!cg)return 0;
        CGColorSpaceRef cs=CGColorSpaceCreateDeviceRGB();
        CGContextRef ctx=CGBitmapContextCreate(out,640,360,8,2560,cs,kCGBitmapByteOrder32Little|kCGImageAlphaNoneSkipFirst);
        CGColorSpaceRelease(cs);
        if(!ctx)return 0;
        CGFloat w=CGImageGetWidth(cg),h=CGImageGetHeight(cg),scale=MAX(640/w,360/h);
        CGContextSetInterpolationQuality(ctx,kCGInterpolationHigh);
        CGContextDrawImage(ctx,CGRectMake((640-w*scale)/2,(360-h*scale)/2,w*scale,h*scale),cg);
        CGContextRelease(ctx);
        return 1;
    }
}
static NSImage *wallImage(NSString *code){
    NSString *path=code?previewPath(code):nil;
    NSData *data=path.length?[NSData dataWithContentsOfFile:path options:NSDataReadingMappedIfSafe error:nil]:nil;
    if(data.length!=640*360*4)data=[NSData dataWithBytesNoCopy:(void *)ad_placeholder() length:640*360*4 freeWhenDone:NO];
    CGDataProviderRef provider=CGDataProviderCreateWithCFData((__bridge CFDataRef)data);
    CGColorSpaceRef cs=CGColorSpaceCreateDeviceRGB();
    CGImageRef image=CGImageCreate(640,360,8,32,2560,cs,kCGBitmapByteOrder32Little|kCGImageAlphaNoneSkipFirst,provider,NULL,true,kCGRenderingIntentDefault);
    NSImage *result=[[NSImage alloc]initWithCGImage:image size:NSMakeSize(640,360)];
    CGImageRelease(image);CGColorSpaceRelease(cs);CGDataProviderRelease(provider);
    return result;
}
@interface ADPane : NSObject {
@public
    ADDisplay displays[8];
    int count;
}
@property(strong) ADDesktop *view;
@property(copy) NSString *name,*stats,*transfer;
@property BOOL closing;
@property int screen;
@end
@implementation ADPane
@end
static uint64_t route;
void MacRoute(uint64_t sid){route=sid;}
@interface ADApp : NSObject <NSApplicationDelegate,ADPresentationDelegate>{
@public
    NSWindow *home;
    ADViewerWindow *viewer;
    NSMutableArray<ADPane *> *panes;
    ADPane *current;
    NSButton *addButton,*enterButton;
    NSPopUpButton *sessions;
    NSWindow *settingsWindow;
    NSView *sidebar,*hero;
    NSScrollView *recent;
    NSSearchField *filter;
    NSTextField *previewLabel,*heroTitle,*heroCode,*permission,*brand;
    NSImageView *mark;
    NSButton *manage,*add,*local,*expand,*collapse;NSMenuItem *ime;
    BOOL compact,expanded;
    CAGradientLayer *shade; CALayer *wall;
    NSString *selectedCode,*selectedKey;
    NSMutableDictionary<NSString *,NSString *> *inbound;
    NSArray<NSArray<NSString *> *> *deviceRows;
    uint64_t pending;
    BOOL armed,resumeHost;
    ADPresentation presentation;
    NSVisualEffectView *viewerTools;
    NSButton *fullButton;
    NSTextField *screenNotice;
    NSPanel *strip;
    ADDesktop *desktop;
    NSTextField *device,*password,*expires,*status,*peer,*secret,*progress,*audioStatus,*hostStats;
    NSButton *host,*connect,*copyInvite,*renew,*clipboard,*sound,*access,*screenAccess;
    NSObject *screenRequest;
    NSString *screenResult;
    OSStatus registrationStatus;
    NSTimeInterval statsUpdated;
    NSPopUpButton *quality,*displayMenu;
    ADDisplay displays[8];
    int displayCount;
    NSInteger changeCount;
    BOOL ready,hosting,connecting,closing,canControl,busy,polling;
    uint64_t offer;
    NSAlert *offerDialog;
}
-(ADPane *)findPane:(uint64_t)sid;
-(void)selectPane:(ADPane *)pane activate:(BOOL)active;
-(void)finishPane:(uint64_t)sid;
-(void)layoutViewer;
-(void)adjust;
-(void)installViewerTools;
-(void)updateViewerTools;
-(void)finishPresentation:(NSWindow *)w full:(BOOL)full failed:(BOOL)failed;
-(void)idle;
-(void)disconnect:(id)sender;
-(void)sendFiles:(id)sender;
-(void)fileBar:(NSView *)container;
@end
static ADApp *app;
void AdStopFromSystem(void){
    dispatch_async(dispatch_get_main_queue(),^{
        if(AdSharingAllowed())[app disconnect:nil];
    });
}
void AdCaptureAudio(BOOL available){
    dispatch_async(dispatch_get_main_queue(),^{
        if(AdSharingAllowed())app->audioStatus.stringValue=available?@"正在共享系统声音":@"系统声音不可用，已静音";
    });
}

static NSTextField *label(NSView *parent,NSString *value,NSRect frame,CGFloat size,CGFloat weight){
    NSTextField *l=[NSTextField labelWithString:value];l.frame=frame;
    l.font=[NSFont systemFontOfSize:size weight:weight];
    l.textColor=NSColor.labelColor;
    l.lineBreakMode=NSLineBreakByTruncatingTail;
    [parent addSubview:l];return l;
}
static NSTextField *note(NSView *v,NSString *s,int x,int y,int w){
    NSTextField *l=label(v,s,NSMakeRect(x,y,w,18),12,NSFontWeightRegular);
    l.textColor=NSColor.secondaryLabelColor;return l;
}
static NSButton *button(NSView *v,NSString *s,SEL action,int x,int y,int w,BOOL large){
    NSButton *b=[NSButton buttonWithTitle:s target:app action:action];
    b.bezelStyle=NSBezelStyleRounded;
    b.controlSize=large?NSControlSizeLarge:NSControlSizeRegular;
    b.frame=NSMakeRect(x,y,w,large?40:30);
    [v addSubview:b];return b;
}
static NSTextField *field(NSView *v,NSString *hint,int y,BOOL secure){
    NSTextField *f=secure?[NSSecureTextField new]:[NSTextField new];
    f.controlSize=NSControlSizeLarge;f.bezelStyle=NSTextFieldRoundedBezel;
    f.placeholderString=hint;f.font=[NSFont systemFontOfSize:16];
    f.frame=NSMakeRect(22,y,270,36);
    [(NSTextFieldCell *)f.cell setUsesSingleLineMode:YES];
    [(NSTextFieldCell *)f.cell setScrollable:YES];
    [v addSubview:f];return f;
}
static NSView *card(NSView *parent,int x,NSString *title,NSString *symbol){
    NSBox *box=[[NSBox alloc]initWithFrame:NSMakeRect(x,103,316,300)];
    box.boxType=NSBoxCustom;box.titlePosition=NSNoTitle;box.borderWidth=1;box.cornerRadius=16;
    box.fillColor=NSColor.controlBackgroundColor;box.borderColor=NSColor.separatorColor;
    box.contentViewMargins=NSZeroSize;[parent addSubview:box];
    NSView *v=box.contentView;
    NSImage *symbolImage=[NSImage imageWithSystemSymbolName:symbol accessibilityDescription:title];
    NSImageView *icon=[NSImageView imageViewWithImage:symbolImage?:NSApp.applicationIconImage];
    icon.contentTintColor=NSColor.systemBlueColor;icon.frame=NSMakeRect(22,249,26,26);[v addSubview:icon];
    label(v,title,NSMakeRect(56,248,230,27),18,NSFontWeightSemibold);
    return v;
}
static void menus(void){
    NSMenu *bar=[NSMenu new];
    NSMenu *main=[NSMenu new];
    [bar addItemWithTitle:@"" action:NULL keyEquivalent:@""].submenu=main;
    [main addItemWithTitle:@"关于阿斗远程" action:@selector(orderFrontStandardAboutPanel:) keyEquivalent:@""];
    NSMenuItem *wired=[main addItemWithTitle:@"UDP 直连优先使用有线" action:@selector(toggleEthernet:) keyEquivalent:@""];
    wired.target=app;
    wired.state=ad_load_ethernet()?NSControlStateValueOn:NSControlStateValueOff;
    wired.toolTip=@"下次连接优先有线，其次 Wi-Fi。关闭后使用系统路由。";
    NSMenuItem *ime=[main addItemWithTitle:@"使用本地输入法" action:@selector(toggleIME:) keyEquivalent:@""];
    ime.target=app;app->ime=ime;
    [main addItem:NSMenuItem.separatorItem];
    [main addItemWithTitle:@"断开连接" action:@selector(disconnect:) keyEquivalent:@"."].target=app;
    [main addItemWithTitle:@"退出阿斗远程" action:@selector(terminate:) keyEquivalent:@"q"];
    NSMenu *edit=[[NSMenu alloc]initWithTitle:@"编辑"];
    [bar addItemWithTitle:@"编辑" action:NULL keyEquivalent:@""].submenu=edit;
    [edit addItemWithTitle:@"剪切" action:@selector(cut:) keyEquivalent:@"x"];
    [edit addItemWithTitle:@"复制" action:@selector(copy:) keyEquivalent:@"c"];
    [edit addItemWithTitle:@"粘贴" action:@selector(paste:) keyEquivalent:@"v"];
    [edit addItemWithTitle:@"全选" action:@selector(selectAll:) keyEquivalent:@"a"];
    NSMenu *window=[[NSMenu alloc]initWithTitle:@"窗口"];
    [bar addItemWithTitle:@"窗口" action:NULL keyEquivalent:@""].submenu=window;
    [window addItemWithTitle:@"关闭窗口" action:@selector(performClose:) keyEquivalent:@"w"];
    NSMenuItem *toggle=[window addItemWithTitle:@"切换全屏" action:@selector(toggleViewerFullScreen:) keyEquivalent:@"f"];
    toggle.keyEquivalentModifierMask=NSEventModifierFlagControl|NSEventModifierFlagCommand;
    NSApp.windowsMenu=window;NSApp.mainMenu=bar;
}
static void writeClipboard(NSString *value){
    NSPasteboard *p=NSPasteboard.generalPasteboard;
    [p clearContents];[p setString:value forType:NSPasteboardTypeString];app->changeCount=p.changeCount;
}
static void focus(NSWindow *w){
    [NSApp activateIgnoringOtherApps:YES];[w makeKeyAndOrderFront:nil];
}
static void screenSettings(BOOL accessibility){
    NSString *item=accessibility?@"Privacy_Accessibility":@"Privacy_ScreenCapture";
    [NSWorkspace.sharedWorkspace openURL:[NSURL URLWithString:[@"x-apple.systempreferences:com.apple.preference.security?" stringByAppendingString:item]]];
}
static NSString *const inputHelp=@"请在“辅助功能”中开启阿斗远程。若开关已开，请移除旧条目，重新添加当前应用并重启应用。";
static void beginLocal(void){
    app->busy=YES;AdEnableInput(NO);[app->desktop resetInput];
    [NSApp activateIgnoringOtherApps:YES];
}
static void endLocal(void){
    app->busy=NO;AdEnableInput(app->canControl&&AdSharingAllowed());
    if(app->viewer)[app->viewer makeFirstResponder:app->desktop];
}
@implementation ADApp
-(void)toggleEthernet:(NSMenuItem *)item{
    BOOL on=item.state!=NSControlStateValueOn;
    item.state=on?NSControlStateValueOn:NSControlStateValueOff;
    if(!ad_set_ethernet(on))status.stringValue=@"已切换，但未能保存设置，仅本次运行有效";
}
-(void)applicationDidFinishLaunching:(NSNotification *)n{
    menus();
    home=[[NSWindow alloc]initWithContentRect:NSMakeRect(0,0,1130,700)
        styleMask:NSWindowStyleMaskTitled|NSWindowStyleMaskClosable|NSWindowStyleMaskMiniaturizable|NSWindowStyleMaskResizable
        backing:NSBackingStoreBuffered defer:NO];
    home.releasedWhenClosed=NO;home.title=@"阿斗远程";home.delegate=self;
    home.sharingType=NSWindowSharingNone;home.contentMinSize=NSMakeSize(800,520);
    home.appearance=[NSAppearance appearanceNamed:NSAppearanceNameAqua];
    home.backgroundColor=NSColor.whiteColor;
    settingsWindow=[[NSWindow alloc]initWithContentRect:NSMakeRect(0,0,710,500) styleMask:NSWindowStyleMaskTitled|NSWindowStyleMaskClosable backing:NSBackingStoreBuffered defer:NO];
    settingsWindow.title=@"连接与本机协助";settingsWindow.releasedWhenClosed=NO;settingsWindow.sharingType=NSWindowSharingNone;settingsWindow.appearance=home.appearance;
    NSView *v=settingsWindow.contentView;
    NSImageView *logo=[NSImageView imageViewWithImage:[NSImage imageNamed:@"adou"]];
    logo.frame=NSMakeRect(32,426,50,50);[v addSubview:logo];
    label(v,@"阿斗远程",NSMakeRect(94,448,280,32),23,NSFontWeightBold);
    NSString *version=[NSBundle.mainBundle objectForInfoDictionaryKey:@"CFBundleShortVersionString"];
    note(v,[NSString stringWithFormat:@"远程协助  /  macOS  %@",version],95,426,260);
    screenAccess=button(v,@"录屏权限…",@selector(screenPermission:),402,435,128,NO);
    access=button(v,@"设置辅助功能…",@selector(accessibility:),538,435,142,NO);
    NSView *a=card(v,30,@"共享这台 Mac",@"display");
    note(a,@"本机设备码",24,212,150);
    device=label(a,@"—",NSMakeRect(24,173,260,36),26,NSFontWeightSemibold);
    device.font=[NSFont monospacedDigitSystemFontOfSize:26 weight:NSFontWeightSemibold];
    device.selectable=YES;
    note(a,@"临时密码",24,142,85);
    expires=note(a,@"",114,142,177);expires.alignment=NSTextAlignmentRight;
    password=label(a,@"•••• ••••",NSMakeRect(24,104,264,35),24,NSFontWeightMedium);
    password.font=[NSFont monospacedDigitSystemFontOfSize:24 weight:NSFontWeightMedium];
    password.textColor=NSColor.systemBlueColor;
    copyInvite=button(a,@"复制邀请",@selector(invite:),16,66,145,NO);
    renew=button(a,@"刷新密码",@selector(refresh:),159,66,140,NO);
    host=button(a,@"开启共享",@selector(toggleHost:),16,14,282,YES);
    NSView *b=card(v,364,@"连接其他设备",@"rectangle.connected.to.line.below");
    note(b,@"对方设备码或邀请",24,212,268);
    peer=field(b,@"9 位设备码或完整邀请",171,NO);
    note(b,@"临时密码（选填）",24,142,268);
    secret=field(b,@"留空申请，密码直连",101,YES);secret.target=self;secret.action=@selector(toggleViewer:);
    note(b,@"画质",24,71,60);
    quality=[[NSPopUpButton alloc]initWithFrame:NSMakeRect(83,64,213,30) pullsDown:NO];
    [quality addItemsWithTitles:@[@"自动 · 1080p",@"流畅 · 720p",@"高清 · 1080p",@"超清 · 1080p",@"原画 · 最高 4K"]];
    [b addSubview:quality];
    connect=button(b,@"连接设备",@selector(toggleViewer:),16,14,282,YES);
    panes=[NSMutableArray array];
    connect.bezelColor=NSColor.systemBlueColor;
    clipboard=[NSButton checkboxWithTitle:@"同步文本剪贴板" target:self action:@selector(options:)];
    clipboard.frame=NSMakeRect(32,62,158,24);[v addSubview:clipboard];
    sound=[NSButton checkboxWithTitle:@"播放远程声音" target:self action:@selector(options:)];
    sound.state=NSControlStateValueOn;sound.frame=NSMakeRect(199,62,154,24);[v addSubview:sound];
    status=note(v,@"收到新申请时，请选择仅查看或允许控制。",34,21,642);
    status.frame=NSMakeRect(34,13,642,36);status.maximumNumberOfLines=2;
    [self createHome];[home center];focus(home);
    NSNotificationCenter *center=NSWorkspace.sharedWorkspace.notificationCenter;
    [center addObserver:self selector:@selector(suspend:) name:NSWorkspaceWillSleepNotification object:nil];
    [center addObserver:self selector:@selector(suspend:) name:NSWorkspaceSessionDidResignActiveNotification object:nil];
    [center addObserver:self selector:@selector(suspend:) name:NSWorkspaceScreensDidSleepNotification object:nil];
    ready=ad_boot()!=0;[self options:nil];
    if(ready)hosting=ad_start()!=0;
    [self adjust];[self refreshRecent];
    [NSTimer scheduledTimerWithTimeInterval:0.04 target:self selector:@selector(poll:) userInfo:nil repeats:YES];
    [NSTimer scheduledTimerWithTimeInterval:1 target:self selector:@selector(checkInput:) userInfo:nil repeats:YES];
}
-(void)checkInput:(NSTimer *)timer{
    if(!ready||busy||connecting||screenRequest)return;
    BOOL shared=AdSharingAllowed();
    if(shared&&statsUpdated&&NSProcessInfo.processInfo.systemUptime-statsUpdated>4){
        hostStats.stringValue=@"暂无对端画面统计";
        statsUpdated=0;
    }
    if(shared&&!canControl)return;
    BOOL available=AdCanPostInput();
    if(shared&&!available){
        [self disconnect:nil];
        status.stringValue=@"键鼠权限已撤销，本次共享已断开。";
        return;
    }
    NSString *title=available?@"键鼠权限已就绪":@"设置辅助功能…";
    if([access.title isEqualToString:title])return;
    access.title=title;
    if(hosting||[status.stringValue isEqualToString:inputHelp])
        status.stringValue=available?@"键鼠权限已就绪。收到连接请求后，可选择允许控制。":inputHelp;
}
-(void)adjust{
    BOOL shared=AdSharingAllowed();
    local.title=[NSString stringWithFormat:@"%@   %@",hosting?@"● 本机协助":@"本机",device.stringValue];
    enterButton.title=pending?@"取消连接":selectedCode?@"进入桌面   →":@"新建连接   ＋";
    host.enabled=ready&&!connecting;connect.enabled=ready&&!shared&&!closing&&!screenRequest;
    access.enabled=!shared&&!connecting&&!screenRequest;renew.enabled=copyInvite.enabled=hosting&&!shared;
    screenAccess.enabled=!shared&&!connecting&&!screenRequest;
    quality.enabled=peer.enabled=secret.enabled=ready&&!shared&&!pending&&!screenRequest;
    host.title=screenRequest?@"取消检测":hosting?@"停止共享":@"开启共享";
    host.bezelColor=hosting?NSColor.systemRedColor:nil;
    connect.title=pending?@"取消连接":panes.count?@"添加设备":@"连接设备";
    if(!hosting||shared){password.stringValue=@"•••• ••••";expires.stringValue=shared?@"共享中":@"";}
    clipboard.enabled=!shared;
}
-(void)poll:(NSTimer *)timer{
    if(polling||busy)return;
    polling=YES;ad_poll();
    if(viewer)[self updateViewerTools];
    if(!pending&&!busy&&!AdSharingAllowed()&&home.visible&&((int)timer.fireDate.timeIntervalSince1970%15==0)){
        static NSInteger tick;
        NSInteger now=(NSInteger)timer.fireDate.timeIntervalSince1970;
        if(tick!=now){tick=now;[self refreshRecent];}
    }
    if(AdSharingAllowed()&&(!strip.visible||NSApp.hidden))[self disconnect:nil];
    if(clipboard.state==NSControlStateValueOn&&(AdSharingAllowed()||(viewer.keyWindow&&armed&&desktop.control))){
        NSPasteboard *p=NSPasteboard.generalPasteboard;
        if(changeCount!=p.changeCount){
            changeCount=p.changeCount;
            NSString *s=[p stringForType:NSPasteboardTypeString];
            if(s.length&&s.length<=2097152)ad_clip(s.UTF8String);
        }
    }
    polling=NO;
}
-(void)options:(id)sender{
    changeCount=NSPasteboard.generalPasteboard.changeCount;
    ad_options(clipboard.state==NSControlStateValueOn,sound.state==NSControlStateValueOn);
}
-(void)accessibility:(id)sender{
    if(AdSharingAllowed()||connecting)return;
    if(AdCanPostInput()||CGRequestPostEventAccess()){
        status.stringValue=@"键鼠权限已就绪。收到连接请求后，可选择允许控制。";return;
    }
    status.stringValue=inputHelp;
    screenSettings(YES);
}
-(void)revealApp:(id)sender{
    [NSWorkspace.sharedWorkspace activateFileViewerSelectingURLs:@[NSBundle.mainBundle.bundleURL]];
}
-(void)cancelScreenCheck{
    if(!screenRequest)return;
    screenRequest=nil;
    status.stringValue=@"已取消检测，未开启共享。";
    [self adjust];
}
-(void)checkScreensAndStart:(BOOL)start{
    if(screenRequest||hosting||connecting||busy||!ready)return;
    NSObject *request=[NSObject new];
    screenRequest=request;
    status.stringValue=@"正在检测可共享的屏幕。如出现系统提示，请在提示中选择“打开系统设置”。";
    [self adjust];

    // Finder may have replaced a desktop copy with a new build in Applications.
    // Refresh only this bundle's Launch Services record, never its privacy grants.
    NSURL *url=NSBundle.mainBundle.bundleURL;
    registrationStatus=LSRegisterURL((__bridge CFURLRef)url,true);
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW,30*NSEC_PER_SEC),dispatch_get_main_queue(),^{
        if(self->screenRequest!=request)return;
        self->screenRequest=nil;
        self->screenResult=@"读取屏幕列表超时。请处理系统提示，再点击“开启共享”。";
        self->status.stringValue=self->screenResult;
        [self adjust];
    });
    // ScreenCaptureKit owns the consent prompt. Opening System Settings here
    // races that prompt. A preflight result alone cannot decide readiness.
    AdReadScreens(^(SCShareableContent *content,NSError *error){
        NSString *problem=AdScreenProblem(content,error);
        NSUInteger count=content.displays.count;
        dispatch_async(dispatch_get_main_queue(),^{
            if(self->screenRequest!=request)return;
            self->screenRequest=nil;
            [self adjust];
            self->screenResult=problem?:[NSString stringWithFormat:@"已检测到 %lu 个可共享屏幕。",(unsigned long)count];
            self->status.stringValue=self->screenResult;
            if(problem||!start||!self->ready||self->hosting||self->connecting||self->busy)return;
            if(!NSApp.active||NSApp.hidden||!self->home.visible||self->home.miniaturized){
                self->status.stringValue=@"录屏权限已就绪，请返回阿斗远程点击“开启共享”。";
                return;
            }
            if(ad_start()){
                self->hosting=YES;self->canControl=NO;self->secret.stringValue=@"";
                self->status.stringValue=AdCanPostInput()?@"密码可直接控制主屏，已绑定设备可按原权限重连。":inputHelp;
                [self adjust];
            }
        });
    });
}
-(void)screenPermission:(id)sender{
    if(screenRequest||AdSharingAllowed()||connecting||busy)return;
    NSBundle *bundle=NSBundle.mainBundle;
    NSArray<NSURL *> *apps=[NSWorkspace.sharedWorkspace URLsForApplicationsWithBundleIdentifier:bundle.bundleIdentifier];
    NSURL *here=bundle.bundleURL.URLByResolvingSymlinksInPath;
    BOOL found=NO;
    NSUInteger copies=0;
    for(NSURL *url in apps){
        if(![NSFileManager.defaultManager fileExistsAtPath:url.path])continue;
        copies++;
        if([url.URLByResolvingSymlinksInPath.path isEqualToString:here.path])found=YES;
    }
    NSString *location=[here.path hasPrefix:@"/Applications/"]?@"应用程序":@"其他位置";
    NSString *tip=@"请先检测。若系统开关已开但更新后仍未授权，请从录屏列表移除旧条目，重新添加当前应用并退出重开。";
    if([here.pathComponents containsObject:@"AppTranslocation"]){
        location=@"系统临时目录";
        tip=@"请退出阿斗远程，用访达将应用移到“应用程序”后再打开。";
    }else if(copies>1){
        tip=@"发现多个副本。请在访达中确认正在运行的是“应用程序”里的新版。";
    }
    NSAlert *alert=[NSAlert new];
    alert.messageText=@"屏幕录制权限";
    alert.informativeText=[NSString stringWithFormat:@"%@\n\n当前应用位置　%@\n系统登记　%@，共 %lu 个副本（%d）\n系统预检　%@\n上次检测　%@",
        tip,location,found?@"已找到本应用":@"未找到本应用",(unsigned long)copies,(int)registrationStatus,
        CGPreflightScreenCaptureAccess()?@"已授权":@"未确认",screenResult?:@"尚未检测"];
    [alert addButtonWithTitle:@"关闭"];
    [alert addButtonWithTitle:@"检测录屏权限"];
    [alert addButtonWithTitle:@"打开系统设置"];
    [alert addButtonWithTitle:@"在访达中显示当前应用"];
    NSModalResponse choice=[alert runModal];
    if(choice==NSAlertSecondButtonReturn)[self checkScreensAndStart:NO];
    if(choice==NSAlertThirdButtonReturn)screenSettings(NO);
    if(choice==NSAlertThirdButtonReturn+1)[self revealApp:nil];
}
-(void)toggleHost:(id)sender{
    if(hosting){[self disconnect:nil];return;}
    if(screenRequest){[self cancelScreenCheck];return;}
    [self checkScreensAndStart:YES];
}
-(void)toggleIME:(NSMenuItem *)sender{
    if(!desktop.control||!armed)return;
    [desktop resetInput];desktop.localIME=!desktop.localIME;
    sender.state=desktop.localIME?NSControlStateValueOn:NSControlStateValueOff;
    [viewer makeFirstResponder:desktop];
}
-(void)settings:(id)sender{
    if(AdSharingAllowed()||busy)return;
    [settingsWindow center];focus(settingsWindow);
    if(sender==add||sender==enterButton)[settingsWindow makeFirstResponder:peer];
}
-(void)createHome{
    NSView *v=home.contentView;
    sidebar=[NSView new];sidebar.wantsLayer=YES;sidebar.layer.backgroundColor=[NSColor colorWithRed:.965 green:.973 blue:.985 alpha:1].CGColor;
    [v addSubview:sidebar];
    mark=[NSImageView imageViewWithImage:[NSImage imageNamed:@"adou"]];[sidebar addSubview:mark];
    brand=label(sidebar,@"阿斗远程",NSZeroRect,19,NSFontWeightSemibold);
    add=button(sidebar,@"＋  新建连接",@selector(settings:),0,0,180,YES);add.bezelColor=NSColor.systemBlueColor;
    local=button(sidebar,@"本机协助",@selector(settings:),0,0,190,NO);local.bordered=NO;
    filter=[NSSearchField new];filter.placeholderString=@"最近连接";filter.target=self;filter.action=@selector(rebuildList);
    filter.sendsSearchStringImmediately=YES;[sidebar addSubview:filter];
    recent=[NSScrollView new];recent.drawsBackground=NO;recent.hasVerticalScroller=YES;recent.autohidesScrollers=YES;[sidebar addSubview:recent];
    collapse=button(v,@"",@selector(fold:),0,0,30,NO);
    collapse.image=[NSImage imageWithSystemSymbolName:@"sidebar.left" accessibilityDescription:@"切换侧栏"];collapse.bordered=NO;
    permission=note(v,@"",0,0,270);
    manage=button(v,@"设备管理",@selector(manageDevice:),0,0,112,NO);
    previewLabel=note(v,@"",0,0,300);
    hero=[NSView new];hero.wantsLayer=YES;hero.layer.cornerRadius=22;hero.layer.masksToBounds=YES;
    hero.layer.contentsGravity=kCAGravityResizeAspectFill;
    [v addSubview:hero];
    wall=[CALayer layer];wall.contentsGravity=kCAGravityResizeAspectFill;wall.masksToBounds=YES;[hero.layer addSublayer:wall];
    shade=[CAGradientLayer layer];shade.colors=@[(id)[NSColor colorWithWhite:0 alpha:.68].CGColor,(id)NSColor.clearColor.CGColor];
    shade.startPoint=CGPointMake(.5,0);shade.endPoint=CGPointMake(.5,.65);
    [hero.layer addSublayer:shade];
    heroTitle=label(hero,@"",NSZeroRect,34,NSFontWeightSemibold);heroTitle.textColor=NSColor.whiteColor;
    heroCode=label(hero,@"",NSZeroRect,15,NSFontWeightMedium);heroCode.textColor=NSColor.whiteColor;heroCode.selectable=YES;
    enterButton=button(hero,@"进入桌面   →",@selector(enterDesktop:),0,0,170,YES);
    enterButton.bordered=NO;enterButton.wantsLayer=YES;enterButton.layer.backgroundColor=NSColor.whiteColor.CGColor;
    enterButton.layer.cornerRadius=25;enterButton.font=[NSFont systemFontOfSize:16 weight:NSFontWeightSemibold];
    expand=button(hero,@"",@selector(enlarge:),0,0,36,NO);expand.bordered=NO;
    expand.image=[NSImage imageWithSystemSymbolName:@"arrow.up.left.and.arrow.down.right" accessibilityDescription:@"放大壁纸"];
    expand.contentTintColor=NSColor.whiteColor;expand.wantsLayer=YES;expand.layer.cornerRadius=11;expand.layer.backgroundColor=[NSColor colorWithWhite:0 alpha:.24].CGColor;
    [self layoutHome];
}
-(void)layoutHome{
    CGFloat w=home.contentView.bounds.size.width,h=home.contentView.bounds.size.height;
    CGFloat side=compact?0:MAX(215,MIN(284,round(w*.20))),p=MAX(20,MIN(54,w*.033));
    CGFloat title=MAX(68,MIN(100,h*.115));
    sidebar.hidden=compact;sidebar.frame=NSMakeRect(0,0,side,h);
    if(!compact){
        mark.frame=NSMakeRect(17,h-title/2-19,38,38);
        brand.frame=NSMakeRect(63,h-title/2-15,side-110,30);
        add.frame=NSMakeRect(12,h-title-44,side-24,44);
        filter.frame=NSMakeRect(16,h-title-98,side-32,28);
        recent.frame=NSMakeRect(8,73,side-16,h-title-185);
        local.frame=NSMakeRect(7,16,side-14,41);
    }
    collapse.frame=NSMakeRect(compact?12:side-43,h-title/2-15,30,30);
    permission.frame=NSMakeRect(side+p+(compact?30:0),h-title/2-10,280,20);
    manage.frame=NSMakeRect(w-p-115,h-title/2-17,116,34);
    previewLabel.frame=NSMakeRect(side+p,19,w-side-2*p,24);
    hero.frame=expanded?home.contentView.bounds:NSMakeRect(side+p,64,w-side-p*2,h-title-64);
    CGFloat width=NSWidth(hero.bounds),edge=MIN(54,width*.05);
    [CATransaction begin];[CATransaction setDisableActions:YES];wall.frame=hero.bounds;shade.frame=hero.bounds;[CATransaction commit];shade.hidden=expanded;
    heroTitle.frame=NSMakeRect(edge,edge+26,width-210-edge*2,48);
    heroCode.frame=NSMakeRect(edge,edge,width-192-edge*2,24);
    enterButton.frame=NSMakeRect(width-edge-163,edge+7,163,50);
    expand.frame=NSMakeRect(width-58,NSHeight(hero.bounds)-58,36,36);
    heroCode.hidden=heroTitle.hidden=enterButton.hidden=expanded;
    [self rebuildList];
}
-(void)fold:(id)sender{compact=!compact;[self layoutHome];}
-(void)enlarge:(id)sender{expanded=!expanded;[self layoutHome];}
-(NSString *)alias:(NSString *)code {
    return [NSUserDefaults.standardUserDefaults stringForKey:[@"alias." stringByAppendingString:code]]?:[NSString stringWithFormat:@"设备 %@",[code substringFromIndex:5]];
}
-(void)refreshRecent{
    NSMutableArray *rows=[NSMutableArray array];inbound=[NSMutableDictionary dictionary];
    for(int n=0;n<2;n++){
        char *raw=ad_devices(n);NSString *data=str(raw);ad_release_list(raw);
        for(NSString *line in [data componentsSeparatedByString:@"\n"]){
            NSArray *cols=[line componentsSeparatedByString:@"\t"];
            if(cols.count!=2||[cols[1] length]<9)continue;
            if(n)inbound[cols[0]]=cols[1];else [rows addObject:cols];
        }
    }
    deviceRows=rows;
    NSInteger idx=[deviceRows indexOfObjectPassingTest:^BOOL(NSArray *row,NSUInteger i,BOOL *stop){return [row[0] isEqual:selectedKey];}];
    [self displayRow:idx==NSNotFound?0:idx];
}
-(void)rebuildList{
    if(!recent||compact)return;
    CGFloat width=recent.contentSize.width;
    NSMutableArray *ids=[NSMutableArray array];
    for(int i=0;i<deviceRows.count;i++){
        NSString *code=[deviceRows[i][1] substringToIndex:9];
        if(!filter.stringValue.length||[[[self alias:code] stringByAppendingString:code] localizedCaseInsensitiveContainsString:filter.stringValue])[ids addObject:@(i)];
    }
    CGFloat offset=recent.documentView?NSHeight(recent.documentView.bounds)-NSMaxY(recent.documentVisibleRect):0;
    CGFloat height=MAX(recent.contentSize.height,ids.count*68);
    NSView *list=[[NSView alloc]initWithFrame:NSMakeRect(0,0,width,height)];
    recent.documentView=list;int y=(int)height-65;
    for(NSNumber *number in ids){
        int i=number.intValue;NSString *code=[deviceRows[i][1] substringToIndex:9];
        NSView *bg=[[NSView alloc]initWithFrame:NSMakeRect(4,y,width-8,61)];
        bg.wantsLayer=YES;bg.layer.cornerRadius=13;[list addSubview:bg];
        if([selectedKey isEqual:deviceRows[i][0]])bg.layer.backgroundColor=[NSColor colorWithRed:.88 green:.92 blue:1 alpha:1].CGColor;
        NSView *thumb=[[NSView alloc]initWithFrame:NSMakeRect(10,12,40,37)];thumb.wantsLayer=YES;thumb.layer.cornerRadius=9;thumb.layer.masksToBounds=YES;
        thumb.layer.contentsGravity=kCAGravityResizeAspectFill;NSImage *icon=wallImage(code);thumb.layer.contents=(__bridge id)[icon CGImageForProposedRect:NULL context:nil hints:nil];[bg addSubview:thumb];
        label(bg,[self alias:code],NSMakeRect(60,30,width-109,21),14,NSFontWeightMedium);
        note(bg,[deviceRows[i][1] substringFromIndex:9],60,10,width-108);
        NSButton *row=button(bg,@"",@selector(selectDevice:),0,0,width-44,NO);row.bordered=NO;row.frame=NSMakeRect(0,0,width-44,61);row.tag=i;
        NSButton *more=button(bg,@"•••",@selector(manageDevice:),width-45,16,34,NO);more.tag=i;more.bordered=NO;
        y-=68;
    }
    [list scrollPoint:NSMakePoint(0,MAX(0,height-recent.contentSize.height-MAX(0,offset)))];
}
-(void)selectDevice:(NSButton *)sender{[self displayRow:sender.tag];}
-(void)displayRow:(NSInteger)index{
    BOOL exists=index>=0&&index<deviceRows.count;
    selectedCode=exists?[deviceRows[index][1] substringToIndex:9]:nil;
    selectedKey=exists?deviceRows[index][0]:nil;
    manage.hidden=!exists;
    CATransition *fade=[CATransition animation];fade.duration=.3;fade.type=kCATransitionFade;
    if([selectedCode length]&&![wall.name isEqual:selectedCode])[wall addAnimation:fade forKey:@"wallpaper"];
    wall.name=selectedCode;
    NSImage *image=wallImage(selectedCode);
    wall.contents=(__bridge id)[image CGImageForProposedRect:NULL context:nil hints:nil];
    heroTitle.stringValue=exists?[self alias:selectedCode]:@"阿斗远程";
    heroCode.stringValue=exists?deviceRows[index][1]:@"连接其他设备";
    permission.stringValue=@"本机就绪";previewLabel.stringValue=@"";
    if(exists){
        char *raw=ad_summary(selectedCode.UTF8String);NSArray *info=[str(raw) componentsSeparatedByString:@"\t"];ad_release_list(raw);
        if(info.count==3){
            permission.stringValue=info[0];
            previewLabel.stringValue=[NSString stringWithFormat:@"%@     %@",info[1],info[2]];
        }
    }
    [self adjust];[self rebuildList];
}
-(void)manageDevice:(NSButton *)sender{
    if(sender!=manage)[self displayRow:sender.tag];
    if(!selectedCode||busy||AdSharingAllowed())return;
    NSString *code=selectedCode,*key=selectedKey;
    NSAlert *alert=[NSAlert new];alert.messageText=@"设备管理";
    alert.informativeText=[NSString stringWithFormat:@"%@    %@\n此设备访问本机   %@",code,permission.stringValue,
        inbound[key]?([inbound[key] containsString:@"允许控制"]?@"允许控制":@"仅查看"):@"未绑定"];
    NSTextField *alias=[NSTextField textFieldWithString:[self alias:code]];alias.frame=NSMakeRect(0,0,290,27);alert.accessoryView=alias;
    [alert addButtonWithTitle:@"完成"];[alert addButtonWithTitle:@"取消"];
    if(inbound[key])[alert addButtonWithTitle:@"解除绑定"];
    busy=YES;NSModalResponse result=[alert runModal];busy=NO;
    if(result==NSAlertFirstButtonReturn&&alias.stringValue.length&&alias.stringValue.length<=40)
        [NSUserDefaults.standardUserDefaults setObject:alias.stringValue forKey:[@"alias." stringByAppendingString:code]];
    if(result==NSAlertThirdButtonReturn&&!ad_revoke(key.UTF8String))status.stringValue=@"解绑未保存，请重试";
    [self refreshRecent];
}
-(void)enterDesktop:(id)sender{
    if(screenRequest||AdSharingAllowed())return;
    if(pending){ad_end(pending);return;}
    if(!selectedCode){[self settings:sender];return;}
    for(ADPane *p in panes)if([p.name isEqualToString:selectedCode]){
        [self selectPane:p activate:YES];focus(viewer);return;
    }
    peer.stringValue=selectedCode;secret.stringValue=@"";
    [self toggleViewer:nil];
}
-(void)resumeAssistance{
    if(!resumeHost||pending||panes.count||hosting)return;
    resumeHost=NO;hosting=ad_start()!=0;[self adjust];
}
-(void)kick:(id)sender{
    BOOL ok=ad_revoke(NULL);
    [self disconnect:nil];
    status.stringValue=ok?@"已解绑并断开":@"已断开，请在管理绑定中检查解绑状态";
}
-(void)toggleViewer:(id)sender{
    if(screenRequest||busy||AdSharingAllowed())return;
    if(pending){ad_end(pending);return;}
    if(hosting){resumeHost=YES;ad_stop();hosting=NO;}
    pending=ad_connect(peer.stringValue.UTF8String,secret.stringValue.UTF8String,(uint8_t)quality.indexOfSelectedItem);
    if(!pending)[self resumeAssistance];
    if(pending){connecting=YES;secret.stringValue=@"";previewLabel.stringValue=status.stringValue=@"正在连接…";[self adjust];}
}
-(ADPane *)findPane:(uint64_t)sid{
    for(ADPane *p in panes)if(p.view.sid==sid)return p;
    return nil;
}
-(void)selectPane:(ADPane *)p activate:(BOOL)active{
    if(!p||p.closing||![panes containsObject:p])return;
    [desktop resetInput];
    desktop.selected=NO;desktop.suspended=YES;
    current=p;desktop=p.view;armed=active;
    ime.state=desktop.localIME?NSControlStateValueOn:NSControlStateValueOff;
    displayCount=p->count;memcpy(displays,p->displays,sizeof(displays));
    changeCount=NSPasteboard.generalPasteboard.changeCount;
    ad_focus(active?desktop.sid:0);
    [viewerTools removeFromSuperview];[screenNotice removeFromSuperview];
    [self installViewerTools];
    if(displayMenu)[displayMenu selectItemAtIndex:p.screen];
    progress.stringValue=p.transfer?:@"";
    [self layoutViewer];
    if(active)[viewer makeFirstResponder:desktop];else [viewer makeFirstResponder:nil];
}
-(void)addPeer:(id)sender{
    [desktop resetInput];focus(home);[self settings:add];
}
-(void)switchSession:(NSPopUpButton *)sender{
    NSInteger index=sender.indexOfSelectedItem;
    if(index>=0&&index<panes.count)[self selectPane:panes[index] activate:YES];
}
-(void)stopPane:(ADPane *)p{
    if(!p||p.closing)return;
    if(current==p){[desktop resetInput];ad_focus(0);armed=NO;}
    p.closing=YES;p.view.suspended=YES;ad_end(p.view.sid);[self layoutViewer];
}
-(void)finishPane:(uint64_t)sid{
    if(pending==sid)pending=0;
    ADPane *p=[self findPane:sid];
    if(p){
        [p.view removeFromSuperview];
        [panes removeObject:p];
    }
    if(!panes.count){
        presentation=(ADPresentation){0};
        current=nil;ad_focus(0);armed=NO;
        if(!pending){[self idle];[self resumeAssistance];return;}
        [viewer orderOut:nil];viewer.delegate=nil;viewer=nil;desktop=nil;
    }else if(current==p){
        for(ADPane *other in panes)if(!other.closing){[self selectPane:other activate:NO];break;}
    }else{
        [self layoutViewer];
    }
    [self adjust];
}
-(void)refresh:(id)sender{ad_refresh();}
-(void)invite:(id)sender{ad_copy();}
-(void)idle{
    atomic_store(&sharing,false);AdEnableInput(NO);
    hosting=connecting=canControl=closing=NO;
    [strip orderOut:nil];strip=nil;audioStatus=nil;hostStats=nil;
    [self refreshRecent];
    [viewer orderOut:nil];viewer.delegate=nil;viewer=nil;desktop=nil;
    progress=nil;viewerTools=nil;fullButton=nil;screenNotice=nil;
    presentation=(ADPresentation){0};
    [self adjust];focus(home);
}
-(void)disconnect:(id)sender{
    [self cancelScreenCheck];
    if(!hosting&&connecting){
        if(current)[self stopPane:current];else if(pending)ad_end(pending);else focus(home);
        return;
    }
    if(!hosting&&!connecting)return;
    atomic_store(&sharing,false);AdEnableInput(NO);canControl=NO;
    [desktop resetInput];desktop.control=NO;
    ad_stop();status.stringValue=@"已停止连接";
    if(connecting){closing=YES;[viewer orderOut:nil];[self adjust];focus(home);}
    else [self idle];
}
-(BOOL)windowShouldClose:(NSWindow *)w{
    if(w==viewer||w==strip){[self disconnect:nil];return NO;}
    [NSApp terminate:nil];return NO;
}
// Viewer presentation stays on the main thread, including native green-button
// transitions. No display layer or transport is replaced when the window moves.
-(BOOL)canPresent:(NSWindow *)w{
    return w!=nil&&w==viewer&&desktop!=nil&&!closing;
}
-(void)layoutViewer{
    if(![self canPresent:viewer])return;
    NSView *content=viewer.contentView;
    NSRect b=content.bounds;
    ADLayout layout=ADViewerLayout(b.size.width,b.size.height,content.safeAreaInsets.top,presentation.full);
    ADBox d=layout.picture,t=layout.bar;
    [CATransaction begin];[CATransaction setDisableActions:YES];
    CGFloat width=b.size.width,height=b.size.height-content.safeAreaInsets.top;
    addButton.frame=NSMakeRect(width-116,height-35,108,30);
    sessions.frame=NSMakeRect(12,height-35,224,30);
    [sessions removeAllItems];
    for(ADPane *p in panes)[sessions addItemWithTitle:p.name];
    if(armed)[sessions selectItemAtIndex:[panes indexOfObject:current]];
    else [sessions selectItem:nil];
    sessions.hidden=presentation.full;
    for(ADPane *p in panes){
        BOOL show=p==current;
        BOOL selected=armed&&p==current&&show&&!p.closing;
        ADDesktop *v=p.view;
        v.selected=selected;v.suspended=!selected||presentation.switching;
        v.hidden=!show;
        if(!show)continue;
            v.frame=NSMakeRect(d.x,d.y,d.width,MAX(1,d.height-(presentation.full?0:40)));
        [v fitVideo];v.video.contentsScale=viewer.backingScaleFactor;
    }
    viewer.subtitle=current.stats?:@"";
    viewer.title=[NSString stringWithFormat:@"%@ · %@   ｜   F11 全屏    F12 断开",current.name,!armed?@"请选择设备":desktop.control?@"远程控制":@"仅查看"];
    addButton.hidden=presentation.full;

    viewerTools.frame=NSMakeRect(t.x,t.y,t.width,t.height);
    if(displayMenu){
        CGFloat menuWidth=MAX(86,MIN(180,t.width-478));
        displayMenu.frame=NSMakeRect(282,7,menuWidth,30);
        progress.frame=NSMakeRect(288+menuWidth,13,MAX(0,t.width-482-menuWidth),18);
    }
    viewerTools.layer.cornerRadius=presentation.full?12:0;
    viewerTools.material=presentation.full?NSVisualEffectMaterialHUDWindow:NSVisualEffectMaterialWindowBackground;
    viewerTools.appearance=presentation.full?[NSAppearance appearanceNamed:NSAppearanceNameDarkAqua]:nil;
    CGFloat noticeWidth=MIN(470,b.size.width-24);
    screenNotice.frame=NSMakeRect((b.size.width-noticeWidth)/2,
        (presentation.full?t.y:b.size.height)-42,noticeWidth,30);
    [CATransaction commit];
}
-(void)updateViewerTools{
    if(![self canPresent:viewer])return;
    double now=CACurrentMediaTime();
    if(presentation.switching&&now>=presentation.deadline){
        BOOL full=(viewer.styleMask&NSWindowStyleMaskFullScreen)!=0;
        [self finishPresentation:viewer full:full failed:full!=presentation.target];
        return;
    }
    if(!screenNotice.hidden&&now>=presentation.errorUntil)screenNotice.hidden=YES;
    if(!presentation.full||presentation.switching)return;
    NSView *content=viewer.contentView;
    NSRect r=viewerTools.frame;
    NSPoint p=[content convertPoint:viewer.mouseLocationOutsideOfEventStream fromView:nil];
    BOOL hover=viewer.keyWindow&&!busy&&NSEvent.pressedMouseButtons==0&&NSPointInRect(p,content.bounds);
    BOOL visible=ADShowBar(&presentation,(ADBox){r.origin.x,r.origin.y,r.size.width,r.size.height},
        p.x,p.y,now,!viewerTools.hidden,hover);
    if(viewerTools.hidden==visible)viewerTools.hidden=!visible;
}
-(void)preparePresentation:(NSWindow *)w entering:(BOOL)enter{
    if(![self canPresent:w]||!ADBeginSwitch(&presentation,enter,CACurrentMediaTime()))return;
    viewer.changingPresentation=YES;
    fullButton.enabled=NO;
    screenNotice.hidden=YES;
    [desktop resetInput];
    desktop.suspended=YES;
    NSLog(@"[Adou] fullscreen begin enter=%d",enter);
}
-(void)finishPresentation:(NSWindow *)w full:(BOOL)full failed:(BOOL)failed{
    if(![self canPresent:w])return;
    if(!presentation.switching&&presentation.full==full&&!failed)return;
    BOOL entering=presentation.switching?presentation.target:!full;
    ADFinishSwitch(&presentation,full,failed,CACurrentMediaTime());
    viewer.changingPresentation=NO;
    fullButton.enabled=YES;
    fullButton.title=full?@"退出全屏":@"全屏";
    viewerTools.hidden=NO;
    [self layoutViewer];
    desktop.suspended=!armed;
    if(!busy&&w.keyWindow&&!w.attachedSheet&&!NSApp.modalWindow)[w makeFirstResponder:desktop];
    if(failed){
        screenNotice.stringValue=entering?@"未能进入全屏，可用窗口左上角的绿色按钮重试":@"未能退出全屏，请在“窗口”菜单中重试";
        screenNotice.hidden=NO;
    }
    NSLog(@"[Adou] fullscreen end full=%d failed=%d",full,failed);
    // Ask for a fresh frame even if the remote desktop is static. Keep the
    // last image visible until its replacement is ready.
    ad_request_idr();
}
-(void)windowWillEnterFullScreen:(NSNotification *)n{[self preparePresentation:n.object entering:YES];}
-(void)windowWillExitFullScreen:(NSNotification *)n{[self preparePresentation:n.object entering:NO];}
-(void)windowDidEnterFullScreen:(NSNotification *)n{[self finishPresentation:n.object full:YES failed:NO];}
-(void)windowDidExitFullScreen:(NSNotification *)n{[self finishPresentation:n.object full:NO failed:NO];}
-(void)windowDidFailToEnterFullScreen:(NSWindow *)w{[self finishPresentation:w full:NO failed:YES];}
-(void)windowDidFailToExitFullScreen:(NSWindow *)w{[self finishPresentation:w full:YES failed:YES];}
-(void)windowDidResize:(NSNotification *)n{if(n.object==viewer)[self layoutViewer];if(n.object==home)[self layoutHome];}
-(void)windowDidChangeBackingProperties:(NSNotification *)n{if(n.object==viewer)[self layoutViewer];}
-(void)windowDidChangeScreen:(NSNotification *)n{if(n.object==viewer)[self layoutViewer];}
-(void)windowDidBecomeKey:(NSNotification *)n{
    if(n.object==viewer && armed){changeCount=NSPasteboard.generalPasteboard.changeCount;ad_focus(desktop.sid);[viewer invalidateCursorRectsForView:desktop];}
    if([self canPresent:n.object]&&armed&&!busy&&!presentation.switching&&!viewer.attachedSheet&&!NSApp.modalWindow)
        [viewer makeFirstResponder:desktop];
}
-(void)showDisplay:(int)i{
    if(i<0||i>displayCount||!desktop||closing)return;
    [desktop resetInput];
    current.screen=i;desktop.overview=i==displayCount;
    NSRect rect=NSMakeRect(0,0,desktop.canvas.width,desktop.canvas.height);
    if(!desktop.overview){
        ADDisplay d=displays[i];
        rect=NSMakeRect(d.left,d.top,d.width,d.height);
    }
    [displayMenu selectItemAtIndex:i];
    desktop.tile=rect;desktop.source=rect.size;
    [self layoutViewer];
    [viewer makeFirstResponder:desktop];
}
-(void)selectDisplay:(NSPopUpButton *)sender{
    if(![self canPresent:viewer]||presentation.switching)return;
    [self showDisplay:ad_display((int)sender.indexOfSelectedItem,0,0)];
}
-(void)installViewerTools{
    NSView *content=viewer.contentView;
    viewerTools=[[NSVisualEffectView alloc]initWithFrame:NSMakeRect(0,0,content.bounds.size.width,45)];
    viewerTools.wantsLayer=YES;
    viewerTools.layer.masksToBounds=YES;
    viewerTools.blendingMode=NSVisualEffectBlendingModeWithinWindow;
    viewerTools.state=NSVisualEffectStateActive;
    [content addSubview:viewerTools positioned:NSWindowAbove relativeTo:desktop];
    [self fileBar:viewerTools];
    displayMenu=nil;
    if(displayCount>1){
        displayMenu=[[NSPopUpButton alloc]initWithFrame:NSMakeRect(282,7,120,30) pullsDown:NO];
        for(int i=0;i<displayCount;i++){
            ADDisplay d=displays[i];
            NSString *name=d.number==1?@"主屏":[NSString stringWithFormat:@"屏幕 %d",d.number];
            [displayMenu addItemWithTitle:[NSString stringWithFormat:@"%@  %d × %d",name,d.pw,d.ph]];
        }
        [displayMenu addItemWithTitle:@"多屏预览（仅查看）"];
        displayMenu.toolTip=@"切换已授权的屏幕。预览时点击画面即可进入单屏。";
        displayMenu.target=self;displayMenu.action=@selector(selectDisplay:);
        [viewerTools addSubview:displayMenu];
        __weak ADApp *owner=self;
        desktop.pick=^(int x,int y){[owner showDisplay:ad_display(-1,x,y)];};
    }
    fullButton=button(viewerTools,@"全屏",@selector(toggleViewerFullScreen:),viewerTools.bounds.size.width-190,7,96,NO);
    fullButton.target=viewer;fullButton.autoresizingMask=NSViewMinXMargin;
    fullButton.toolTip=@"切换全屏（⌃⌘F 或 F11）。全屏时将指针移到顶部中央显示工具栏。";
    progress.frame=NSMakeRect(288,13,MAX(0,viewerTools.bounds.size.width-482),18);
    for(NSView *v in viewerTools.subviews){
        if([v isKindOfClass:NSButton.class])((NSButton *)v).refusesFirstResponder=YES;
    }
    screenNotice=label(content,@"",NSZeroRect,13,NSFontWeightMedium);
    screenNotice.alignment=NSTextAlignmentCenter;
    screenNotice.textColor=NSColor.whiteColor;
    screenNotice.drawsBackground=YES;
    screenNotice.backgroundColor=[NSColor.blackColor colorWithAlphaComponent:0.86];
    screenNotice.hidden=YES;
    [self layoutViewer];
}
-(void)windowDidMiniaturize:(NSNotification *)n{if(n.object==viewer)[self layoutViewer];}
-(void)windowDidDeminiaturize:(NSNotification *)n{if(n.object==viewer)[self layoutViewer];}
-(void)applicationDidUnhide:(NSNotification *)n{[self layoutViewer];}
-(void)windowDidResignKey:(NSNotification *)n{
    if(n.object==viewer){[desktop resetInput];ad_focus(0);[viewer invalidateCursorRectsForView:desktop];}
}
-(void)applicationWillTerminate:(NSNotification *)n{
    screenRequest=nil;
    atomic_store(&sharing,false);AdEnableInput(NO);[desktop resetInput];ad_stop();
}
-(BOOL)applicationShouldHandleReopen:(NSApplication *)a hasVisibleWindows:(BOOL)v{
    if(AdSharingAllowed())[strip orderFrontRegardless];else focus(viewer?:home);
    return YES;
}
-(void)suspend:(NSNotification *)n{
    [self cancelScreenCheck];
    if(hosting){
        if(NSApp.modalWindow)[NSApp abortModal];
        [self disconnect:nil];
    }
}
-(void)applicationDidHide:(NSNotification *)n{
    [self layoutViewer];
    [self cancelScreenCheck];
    if(AdSharingAllowed())[self disconnect:nil];
}
-(void)fileBar:(NSView *)container{
    button(container,@"发文件",@selector(sendFiles:),8,7,84,NO);
    button(container,@"请求文件",@selector(request:),90,7,96,NO);
    button(container,@"取消传输",@selector(cancel:),184,7,96,NO);
    NSButton *stop=button(container,@"断开",@selector(disconnect:),container.bounds.size.width-92,7,84,NO);
    stop.bezelColor=NSColor.systemRedColor;stop.autoresizingMask=NSViewMinXMargin;
    progress=note(container,@"",288,13,container.bounds.size.width-388);
    progress.autoresizingMask=NSViewWidthSizable;
}
-(void)sendFiles:(id)sender{
    if(busy||(!AdSharingAllowed()&&!viewer))return;
    beginLocal();
    uint64_t recipient=desktop.sid;
    NSOpenPanel *panel=[NSOpenPanel openPanel];
    panel.title=@"选择要发给对方的文件或文件夹";panel.prompt=@"发送";
    panel.canChooseDirectories=YES;panel.canChooseFiles=YES;panel.allowsMultipleSelection=YES;
    panel.resolvesAliases=NO;
    if([panel runModal]==NSModalResponseOK){
        NSArray<NSURL *> *files=panel.URLs;
        if(files.count>10000)progress.stringValue=@"一次最多选择 10000 项";
        else if(files.count){
            const char **paths=calloc(files.count,sizeof(*paths));
            if(paths){
                for(NSUInteger i=0;i<files.count;i++)paths[i]=[files[i] fileSystemRepresentation];
                ad_files(recipient,paths,files.count);free(paths);
            }
        }
    }
    endLocal();
}
-(void)request:(id)sender{ad_file_action(2,desktop.sid);}
-(void)cancel:(id)sender{ad_file_action(3,desktop.sid);}
@end
void MacTextInput(uint64_t sid){
    dispatch_async(dispatch_get_main_queue(),^{
        ADDesktop *v=[app findPane:sid].view;v.localIME=YES;
        if(v==app->desktop)app->ime.state=NSControlStateValueOn;
    });
}
uint8_t MacAutomatic(uint8_t preset){
    __block uint8_t grant=0;
    dispatch_sync(dispatch_get_main_queue(),^{
        if(!app->hosting||app->busy||AdSharingAllowed()||NSApp.hidden)return;
        app->canControl=preset==2&&AdCanPostInput();
        grant=app->canControl?2:1;
    });
    return grant;
}
uint8_t MacGrant(const char *origin,const ADDisplay *list,int n,uint32_t *selected){
    if(!list||n<1||n>8||!selected)return 0;
    *selected=0;
    @autoreleasepool{
        NSString *s=str(origin);
        __block uint8_t result=0;
        dispatch_sync(dispatch_get_main_queue(),^{
            if(!app->hosting||app->busy||AdSharingAllowed())return;
            beginLocal();
            NSAlert *a=[NSAlert new];a.messageText=@"是否允许这次远程协助？";
            a.informativeText=[NSString stringWithFormat:@"请求来自 %@\n请勾选共享屏幕。连接后自动绑定，可按原权限重连。对方可听到系统声音。%@\n选择“允许控制”后，对方还可以操作鼠标和键盘。",
                s,app->clipboard.state==NSControlStateValueOn?@"双方将同步新复制的文本。":@""];
            [a addButtonWithTitle:@"拒绝"];[a addButtonWithTitle:@"仅查看"];
            NSButton *control=[a addButtonWithTitle:@"允许控制"];
            NSView *choices=[[NSView alloc]initWithFrame:NSMakeRect(0,0,340,28*n+116)];
            NSTextField *hint=note(choices,@"",0,32,340);
            hint.frame=NSMakeRect(0,32,340,50);
            hint.lineBreakMode=NSLineBreakByWordWrapping;hint.maximumNumberOfLines=3;
            NSButton *settings=button(choices,@"设置辅助功能…",@selector(accessibility:),-6,0,148,NO);
            NSButton *reveal=button(choices,@"在访达中显示当前应用",@selector(revealApp:),141,0,196,NO);
            NSMutableArray<NSButton *> *checks=[NSMutableArray array];
            for(int i=0;i<n;i++){
                ADDisplay d=list[i];
                NSString *name=d.number==1?@"主屏":[NSString stringWithFormat:@"屏幕 %d",d.number];
                NSString *title=[NSString stringWithFormat:@"%@   %d × %d",name,d.pw,d.ph];
                NSButton *b=[NSButton checkboxWithTitle:title target:nil action:NULL];
                b.state=d.number==1?NSControlStateValueOn:NSControlStateValueOff;
                b.frame=NSMakeRect(0,116+(n-1-i)*28,338,26);
                [choices addSubview:b];[checks addObject:b];
            }
            a.accessoryView=choices;
            // runModal suspends the home timer. Refresh in the modal run loop as
            // well, but never upgrade a grant just because the permission changed.
            void (^refreshAccess)(void)=^{
                BOOL can=AdCanPostInput();
                control.enabled=can;
                hint.stringValue=can?@"选择“允许控制”后，重连也会开放键鼠操作。":inputHelp;
                settings.hidden=reveal.hidden=can;
            };
            refreshAccess();
            NSTimer *timer=[NSTimer timerWithTimeInterval:0.75 repeats:YES block:^(NSTimer *t){refreshAccess();}];
            [NSRunLoop.mainRunLoop addTimer:timer forMode:NSModalPanelRunLoopMode];
            NSModalResponse choice=[a runModal];
            [timer invalidate];
            for(int i=0;i<n;i++)if(checks[i].state==NSControlStateValueOn)*selected|=1u<<i;
            if(!*selected||!app->hosting||NSApp.hidden)choice=NSAlertFirstButtonReturn;
            if(choice==NSAlertSecondButtonReturn)result=1;
            if(choice==NSAlertThirdButtonReturn&&AdCanPostInput())result=2;
            app->canControl=result==2;
            endLocal();
        });
        return result;
    }
}
intptr_t MacSharing(const char *text){
    if(!app->hosting||app->busy||AdSharingAllowed()||NSApp.hidden)return 0;
    [app->settingsWindow orderOut:nil];
    if(app->canControl&&!AdCanPostInput())return 0;
    NSPanel *p=[[NSPanel alloc]initWithContentRect:NSMakeRect(0,0,632,92)
        styleMask:NSWindowStyleMaskNonactivatingPanel|NSWindowStyleMaskBorderless
        backing:NSBackingStoreBuffered defer:NO];
    p.level=NSFloatingWindowLevel;p.floatingPanel=YES;p.hidesOnDeactivate=NO;
    p.releasedWhenClosed=NO;p.hasShadow=YES;p.movableByWindowBackground=YES;
    p.collectionBehavior=NSWindowCollectionBehaviorCanJoinAllSpaces|NSWindowCollectionBehaviorFullScreenAuxiliary;
    p.canHide=NO;
    NSRect screen=NSScreen.screens.firstObject.visibleFrame;
    [p setFrameTopLeftPoint:NSMakePoint(NSMidX(screen)-316,NSMaxY(screen)-6)];
    NSTextField *state=label(p.contentView,[NSString stringWithFormat:@"●  阿斗远程   %@",str(text)],
          NSMakeRect(18,63,354,21),14,NSFontWeightSemibold);
    state.textColor=NSColor.systemRedColor;
    app->audioStatus=note(p.contentView,@"正在启动共享…",374,64,240);
    app->audioStatus.alignment=NSTextAlignmentRight;
    app->hostStats=note(p.contentView,@"等待对方回报画面数据…",18,43,596);
    app->statsUpdated=NSProcessInfo.processInfo.systemUptime;
    [app fileBar:p.contentView];
    app->progress.frame=NSMakeRect(288,13,145,22);
    button(p.contentView,@"解绑断开",@selector(kick:),436,7,102,NO);
    app->strip=p;[p orderFrontRegardless];
    if(!p.visible)return 0;
    [app->home orderOut:nil];
    atomic_store(&sharing,true);
    [app options:nil];[app adjust];AdEnableInput(app->canControl);
    return 1;
}
intptr_t MacOpen(uint64_t sid,const char *peer,int w,int h,int grant,const ADDisplay *list,int n){
    if(n<0||n>8||(n&&!list))return 0;
    if(sid!=app->pending)return 0;
    ADPane *pane=[ADPane new];pane.name=str(peer);pane->count=n;
    if(n)memcpy(pane->displays,list,sizeof(ADDisplay)*n);
    NSSize canvas=NSMakeSize(w,h);
    NSRect tile=NSMakeRect(0,0,w,h);
    if(n>1){
        w=list[0].width;h=list[0].height;
        tile=NSMakeRect(list[0].left,list[0].top,w,h);
    }
    if(!app->connecting||app->closing||w<1||h<1)return 0;
    NSRect screen=NSScreen.mainScreen.visibleFrame;
    double scale=fmin(1.,fmin((screen.size.width-54)/w,(screen.size.height-126)/h));
    CGFloat width=fmax(n>1?680:588,round(w*scale)),height=fmax(310,round(h*scale));
    ADViewerWindow *v=app->viewer;
    if(!v){
    v=[[ADViewerWindow alloc]initWithContentRect:NSMakeRect(0,0,width,height+45)
        styleMask:NSWindowStyleMaskTitled|NSWindowStyleMaskClosable|NSWindowStyleMaskMiniaturizable|NSWindowStyleMaskResizable
        backing:NSBackingStoreBuffered defer:NO];
    v.contentMinSize=NSMakeSize(680,390);v.releasedWhenClosed=NO;v.delegate=app;
    v.title=grant==2?@"远程控制   ·   ⌃⌘F / F11 全屏    F12 断开":@"仅查看   ·   ⌃⌘F / F11 全屏    F12 断开";
    v.acceptsMouseMovedEvents=YES;v.collectionBehavior=NSWindowCollectionBehaviorFullScreenPrimary;
    app->viewer=v;
    app->sessions=[[NSPopUpButton alloc]initWithFrame:NSZeroRect pullsDown:NO];
    app->sessions.target=app;app->sessions.action=@selector(switchSession:);
    [v.contentView addSubview:app->sessions];
    app->addButton=button(v.contentView,@"添加设备",@selector(addPeer:),0,0,110,NO);
    [v center];
    }
    ADDesktop *d=[[ADDesktop alloc]initWithFrame:NSMakeRect(0,45,width,height)];
    pane.view=d;d.sid=sid;
    d.autoresizingMask=NSViewNotSizable;
    d.canvas=canvas;d.tile=tile;d.source=tile.size;d.control=grant==2;d.wantsLayer=YES;
    d.layer.backgroundColor=NSColor.blackColor.CGColor;
    d.video=[AVSampleBufferDisplayLayer layer];d.video.frame=d.bounds;
    [app->settingsWindow orderOut:nil]; app->selectedKey=nil;
    d.video.videoGravity=AVLayerVideoGravityResize;
    d.viewport=[CALayer layer];d.viewport.masksToBounds=YES;
    v.contentView.wantsLayer=YES;
    [d.layer addSublayer:d.viewport];[d.viewport addSublayer:d.video];[d fitVideo];[v.contentView addSubview:d];
    app->pending=0;
    [app->panes addObject:pane];
    app->peer.stringValue=@"";app->status.stringValue=@"已连接，可继续添加设备";
    [app selectPane:pane activate:YES];
    [app adjust];[app options:nil];focus(v);
    return (intptr_t)(__bridge_retained void *)d.video;
}
void MacPin(const char *pin,uint32_t seconds){
    if(!app->hosting||AdSharingAllowed())return;
    NSString *value=str(pin);
    if(![app->password.stringValue isEqualToString:value])app->password.stringValue=value;
    NSString *time=[NSString stringWithFormat:@"%u:%02u 后更新",seconds/60,seconds%60];
    if(![time isEqualToString:app->expires.stringValue])app->expires.stringValue=time;
}
void MacReport(int event,const char *value){
    NSString *text=str(value);
    switch(event){
    case 1:app->device.stringValue=text;break;
    case 2:app->status.stringValue=text;app->status.toolTip=text;app->previewLabel.stringValue=text;break;
    case 3:[app idle];app->hosting=ad_start()!=0;[app adjust];app->status.stringValue=text;break;
    case 4:{
        ADPane *p=[app findPane:route];p.stats=text;
        if(p==app->current)app->viewer.subtitle=text;break;
    }
    case 10:if(!app->busy&&app->viewer.keyWindow&&app->armed&&app->desktop.control&&app->clipboard.state==NSControlStateValueOn)writeClipboard(text);break;
    case 5:[app finishPane:route];break;
    case 6:{
        ADPane *p=[app findPane:route];p.transfer=text;
        if(!route||p==app->current){app->progress.stringValue=text;app->progress.toolTip=text;}
        break;
    }
    case 7:writeClipboard(text);app->status.stringValue=@"邀请已复制。请单独告知对方临时密码。";break;
    case 9:if(AdSharingAllowed()){
        app->hostStats.stringValue=text;
        app->statsUpdated=NSProcessInfo.processInfo.systemUptime;
    }break;
    case 8:if(route&&(!app->armed||route!=app->desktop.sid)){
        app->status.stringValue=[NSString stringWithFormat:@"%@ 请求文件，请选中设备后发送",[app findPane:route].name];break;
    }
    if(!app->busy&&(app->viewer||AdSharingAllowed())){
        beginLocal();NSAlert *a=[NSAlert new];a.messageText=text;
        a.informativeText=@"只有你所选择的文件和文件夹才会发送给对方。";
        [a addButtonWithTitle:@"忽略"];[a addButtonWithTitle:@"选择文件…"];
        BOOL send=[a runModal]==NSAlertSecondButtonReturn;
        endLocal();if(send)[app sendFiles:nil];
    }break;
    }
}
void MacClipboard(const char *text){
    @autoreleasepool{
        NSString *s=str(text);
        dispatch_async(dispatch_get_main_queue(),^{
            if(!app->busy&&app->clipboard.state==NSControlStateValueOn&&(AdSharingAllowed()||app->viewer))
                writeClipboard(s);
        });
    }
}
void MacOffer(uint64_t transfer,const char *text){
    @autoreleasepool{
        NSString *s=str(text);
        dispatch_async(dispatch_get_main_queue(),^{
            if(app->busy||(!AdSharingAllowed()&&!app->viewer)){ad_file_action(0,transfer);return;}
            beginLocal();app->offer=transfer;
            NSAlert *a=[NSAlert new];app->offerDialog=a;
            a.messageText=@"接收对方发送的文件？";a.informativeText=s;
            [a addButtonWithTitle:@"拒绝"];[a addButtonWithTitle:@"接收"];
            BOOL ok=[a runModal]==NSAlertSecondButtonReturn;
            app->offerDialog=nil;app->offer=0;
            ad_file_action(ok?1:0,transfer);endLocal();
        });
    }
}
void MacCancelOffer(uint64_t transfer){
    dispatch_async(dispatch_get_main_queue(),^{
        if(app->offerDialog&&app->offer==transfer&&NSApp.modalWindow==app->offerDialog.window)[NSApp abortModal];
    });
}
int main(void){
    @autoreleasepool{
        [NSApplication sharedApplication];[NSApp setActivationPolicy:NSApplicationActivationPolicyRegular];
        app=[ADApp new];NSApp.delegate=app;[NSApp run];
    }
    return 0;
}
