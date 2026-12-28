#import <Cocoa/Cocoa.h>
#import <AVFoundation/AVFoundation.h>

typedef struct {
    uint64_t id;
    int x,y,w,h,pw,ph,number,left,top,width,height;
} ADDisplay;
_Static_assert(sizeof(ADDisplay)==56,"Rust display ABI");
extern int ad_display(int index,int x,int y);

@interface ADDesktop : NSView <NSTextInputClient>
@property(nonatomic,strong) AVSampleBufferDisplayLayer *video;
@property(nonatomic) NSSize source,canvas;
@property(nonatomic) NSRect tile;
@property(nonatomic,strong) CALayer *viewport;
@property(nonatomic) uint64_t sid;
@property(nonatomic) BOOL selected;
@property(nonatomic) BOOL localIME;
@property(nonatomic) BOOL overview;
@property(nonatomic,copy) void (^pick)(int,int);
-(void)fitVideo;
@property(nonatomic) BOOL control;
@property(nonatomic) BOOL suspended;
-(void)resetInput;
@end

// Main thread only. Invalidates all queued remote events on stop and before local dialogs.
void AdEnableInput(BOOL enable);
BOOL AdCanPostInput(void);
bool AdSharingAllowed(void);
bool AdIncludeCursor(void);

// A full ScreenCaptureKit query requires macOS consent. This never starts a stream.
@class SCShareableContent;
void AdReadScreens(void (^reply)(SCShareableContent *,NSError *));
NSString *AdScreenProblem(SCShareableContent *content,NSError *error);
