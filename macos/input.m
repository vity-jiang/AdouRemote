#import "input.h"
#include <stdatomic.h>
#include <pthread.h>
extern void ad_event(uint64_t,uint8_t,int,int);

// macOS physical key codes -> virtual keys used by the existing protocol.
static const uint8_t vk[128]={
    'A','S','D','F','H','G','Z','X','C','V',226,'B','Q','W','E','R',
    'Y','T','1','2','3','4','6','5',187,'9','7',189,'8','0',221,'O',
    'U',219,'I','P',13,'L','J',222,'K',186,220,188,191,'N','M',190,
    9,32,192,8,0,27,17,17,16,20,18,17,16,18,17,0,
    0,110,0,106,0,107,0,144,0,0,0,111,13,0,109,0,
    0,187,96,97,98,99,100,101,102,103,0,104,105,0,0,0,
    116,117,118,114,119,120,0,122,0,0,0,0,0,121,0,123,
    0,0,45,36,33,46,115,35,113,34,112,37,39,40,38,0
};
static int keyCode(int v){
    if(v==160||v==161)v=16;
    if(v==162||v==163)v=17;
    if(v==164||v==165)v=18;
    if(v==17)return 55; // use Command for common Ctrl shortcuts
    if(v==16)return 56;
    if(v==18)return 58;
    for(int i=0;i<128;i++)if(v&&vk[i]==v)return i;
    return -1;
}

static atomic_uint_fast64_t generation;
// Only the last consecutive motion in a pending run is replaceable. A press,
// release, wheel, keyboard event or reset closes the run before it is queued.
@interface ADMotion : NSObject {
@public
    uint64_t token;
    int x,y;
}
@end
@implementation ADMotion
@end
static pthread_mutex_t inputLock=PTHREAD_MUTEX_INITIALIZER;
static ADMotion *pendingMove;
static BOOL pressed[128],buttons[3];
static UniChar surrogate;
static CGPoint point;
static CGEventFlags flags(void){
    return (pressed[56]?kCGEventFlagMaskShift:0)|
        (pressed[55]?kCGEventFlagMaskCommand:0)|(pressed[58]?kCGEventFlagMaskAlternate:0);
}
static void postEvent(CGEventRef e){
    if(!e)return;
    CGEventSetFlags(e,flags());
    CGEventPost(kCGHIDEventTap,e);
    CFRelease(e);
}
static void key(int k,BOOL down){
    if(k<0||k>=128||(!down&&!pressed[k]))return;
    pressed[k]=down;
    postEvent(CGEventCreateKeyboardEvent(NULL,(CGKeyCode)k,down));
}
static void button(int b,BOOL down){
    if(b<0||b>2||buttons[b]==down)return;
    static const CGEventType types[3][2]={
        {kCGEventLeftMouseUp,kCGEventLeftMouseDown},{kCGEventRightMouseUp,kCGEventRightMouseDown},
        {kCGEventOtherMouseUp,kCGEventOtherMouseDown}};
    static CFAbsoluteTime lastTime;
    static CGPoint lastPoint;
    static int lastButton,clicks[3];
    if(down){
        double now=CFAbsoluteTimeGetCurrent();
        clicks[b]=(b==lastButton&&now-lastTime<NSEvent.doubleClickInterval&&
           hypot(point.x-lastPoint.x,point.y-lastPoint.y)<5)?MIN(3,clicks[b]+1):1;
        lastTime=now;lastButton=b;lastPoint=point;
    }
    buttons[b]=down;
    CGEventRef e=CGEventCreateMouseEvent(NULL,types[b][down?1:0],point,(CGMouseButton)b);
    if(e)CGEventSetIntegerValueField(e,kCGMouseEventClickState,clicks[b]);
    postEvent(e);
}
// Check the capability used by CGEventPost for this running copy of the app.
// The broader AX client trust check does not test this operation directly.
BOOL AdCanPostInput(void){
    return CGPreflightPostEventAccess();
}
void AdEnableInput(BOOL enable){
    uint64_t old=atomic_load(&generation);
    uint64_t next=(old|1)+1;
    atomic_store(&generation,next);
    for(int k=0;k<128;k++)if(pressed[k])key(k,NO);
    for(int b=0;b<3;b++)if(buttons[b])button(b,NO);
    surrogate=0;
    if(enable&&AdSharingAllowed()&&AdCanPostInput()){
        CGEventRef e=CGEventCreate(NULL);
        if(e){point=CGEventGetLocation(e);CFRelease(e);}
        atomic_store(&generation,next+1);
    }
}
static BOOL overLocalWindow(void){
    NSPoint p=NSMakePoint(point.x,CGDisplayBounds(CGMainDisplayID()).size.height-point.y);
    for(NSWindow *w in NSApp.windows)if(w.visible&&!w.miniaturized&&NSPointInRect(p,w.frame))return YES;
    return NO;
}
static void applyInput(uint64_t token,int kind,int x,int y){
        if(token!=atomic_load(&generation)||!AdSharingAllowed())return;
        if(kind==3){button(x,NO);return;}
        if(kind==6){key(keyCode(x),NO);return;}
        if(kind==7){surrogate=0;return;}
        if(NSApp.modalWindow)return;
        if(kind==1){
            // Rust has mapped the approved tile to global CoreGraphics points.
            point=CGPointMake(x,y);
            int b=buttons[0]?0:buttons[1]?1:buttons[2]?2:-1;
            CGEventType t=b==0?kCGEventLeftMouseDragged:b==1?kCGEventRightMouseDragged:
                b==2?kCGEventOtherMouseDragged:kCGEventMouseMoved;
            postEvent(CGEventCreateMouseEvent(NULL,t,point,(CGMouseButton)MAX(0,b)));
        }else if(kind==2){
            if(!overLocalWindow())button(x,YES);
        }else if(kind==4){
            if(!overLocalWindow())postEvent(CGEventCreateScrollWheelEvent(NULL,kCGScrollEventUnitPixel,1,(int32_t)(x/2)));
        }else if(!NSApp.active){
            if(kind==5)key(keyCode(x),YES);
            else if(kind==8){
                UniChar chars[2]={(UniChar)x,0};int n=1;
                if(x>=0xd800&&x<0xdc00){surrogate=x;return;}
                if(x>=0xdc00&&x<0xe000){
                    if(!surrogate)return;
                    chars[0]=surrogate;chars[1]=x;n=2;
                }
                surrogate=0;
                for(int i=0;i<2;++i){
                    CGEventRef e=CGEventCreateKeyboardEvent(NULL,0,i==0);
                    if(e){CGEventKeyboardSetUnicodeString(e,n,chars);postEvent(e);}
                }
            }
        }
}
void MacInject(int kind,int x,int y){
    uint64_t token=atomic_load(&generation);
    if(!(token&1))return;
    pthread_mutex_lock(&inputLock);
    if(kind==1){
        if(pendingMove&&pendingMove->token==token){
            pendingMove->x=x;pendingMove->y=y;
        }else{
            ADMotion *move=[ADMotion new];
            move->x=x;move->y=y;move->token=token;
            pendingMove=move;
            dispatch_async(dispatch_get_main_queue(),^{
                pthread_mutex_lock(&inputLock);
                if(pendingMove==move)pendingMove=nil;
                int px=move->x,py=move->y;
                pthread_mutex_unlock(&inputLock);
                applyInput(token,1,px,py);
            });
        }
    }else{
        ADMotion *move=pendingMove;pendingMove=nil;
        if(move){int mx=move->x,my=move->y;dispatch_async(dispatch_get_main_queue(),^{applyInput(token,1,mx,my);applyInput(token,kind,x,y);});}
        else dispatch_async(dispatch_get_main_queue(),^{applyInput(token,kind,x,y);});
    }
    pthread_mutex_unlock(&inputLock);
}

@implementation ADDesktop {
    NSEventModifierFlags prior;
    BOOL keys[128],held[3];
    NSString *composition;
    double remainder;
}
-(BOOL)acceptsFirstResponder{return YES;}
-(void)resetCursorRects{[super resetCursorRects];}
-(BOOL)resignFirstResponder{[self resetInput];return YES;}
-(void)layout{
    [super layout];
    [self fitVideo];
}
-(void)fitVideo{
    if(!_viewport||_source.width<=0||_source.height<=0)return;
    CGFloat k=MIN(NSWidth(self.bounds)/_source.width,NSHeight(self.bounds)/_source.height);
    if(k<=0)return;
    [CATransaction begin];[CATransaction setDisableActions:YES];
    _viewport.frame=CGRectMake((NSWidth(self.bounds)-_source.width*k)/2,
        (NSHeight(self.bounds)-_source.height*k)/2,_source.width*k,_source.height*k);
    // Tiles use a top-left origin. AppKit layer coordinates start at bottom left.
    CGFloat top=_viewport.geometryFlipped?_tile.origin.y:(_canvas.height-NSMaxY(_tile));
    _video.frame=CGRectMake(-_tile.origin.x*k,-top*k,_canvas.width*k,_canvas.height*k);
    [CATransaction commit];
    [self.window invalidateCursorRectsForView:self];
}
-(void)resetInput{
    if(self.control)ad_event(self.sid,7,0,0);
    prior=0;composition=nil;remainder=0;
    memset(keys,0,sizeof(keys));memset(held,0,sizeof(held));
}
-(BOOL)movePointer:(NSEvent *)e{
    if(!self.selected||self.suspended||self.overview||!self.control||!self.window.keyWindow||_source.width<=0||_source.height<=0)return NO;
    NSPoint pt=[self convertPoint:e.locationInWindow fromView:nil];
    CGFloat scale=MIN(self.bounds.size.width/_source.width,self.bounds.size.height/_source.height);
    if(scale<=0)return NO;
    double x=(pt.x-NSMidX(self.bounds))/(scale*_source.width)+.5;
    double y=.5-(pt.y-NSMidY(self.bounds))/(scale*_source.height);
    if(x<0||x>1||y<0||y>1)return NO;
    ad_event(self.sid,1,(int)lrint(x*65535),(int)lrint(y*65535));return YES;
}
-(void)mouseMoved:(NSEvent *)e{[self movePointer:e];}
-(void)mouseDragged:(NSEvent *)e{[self movePointer:e];}
-(void)rightMouseDragged:(NSEvent *)e{[self movePointer:e];}
-(void)otherMouseDragged:(NSEvent *)e{[self movePointer:e];}
-(void)mouseDown:(NSEvent *)e{
    if(!self.selected)return;
    [self.window makeFirstResponder:self];
    if(self.overview && !self.suspended && self.pick && e.buttonNumber==0){
        NSPoint p=[self convertPoint:e.locationInWindow fromView:nil];
        NSRect r=self.viewport.frame;
        if(NSPointInRect(p,r)&&r.size.width>0&&r.size.height>0)
            self.pick((int)lrint((p.x-NSMinX(r))/NSWidth(r)*65535),(int)lrint((NSMaxY(r)-p.y)/NSHeight(r)*65535));
        return;
    }
    NSInteger b=e.buttonNumber;
    if(b>=0&&b<=2&&[self movePointer:e]){held[b]=YES;ad_event(self.sid,2,(int)b,0);}
}
-(void)mouseUp:(NSEvent *)e{
    NSInteger b=e.buttonNumber;
    if(b>=0&&b<=2&&held[b]){[self movePointer:e];held[b]=NO;ad_event(self.sid,3,(int)b,0);}
}
-(void)rightMouseDown:(NSEvent *)e{[self mouseDown:e];}
-(void)rightMouseUp:(NSEvent *)e{[self mouseUp:e];}
-(void)otherMouseDown:(NSEvent *)e{[self mouseDown:e];}
-(void)otherMouseUp:(NSEvent *)e{[self mouseUp:e];}
-(void)scrollWheel:(NSEvent *)e{
    if(![self movePointer:e])return;
    remainder+=e.scrollingDeltaY*(e.hasPreciseScrollingDeltas?2:120);
    int delta=MAX(-2400,MIN(2400,trunc(remainder)));
    if(delta){ad_event(self.sid,4,delta,0);remainder-=delta;}
}
-(void)syncModifiers:(NSEvent *)e{
    NSUInteger m=e.modifierFlags;
    if(m&NSEventModifierFlagCommand)m|=NSEventModifierFlagControl;
    const NSUInteger masks[]={NSEventModifierFlagShift,NSEventModifierFlagControl,NSEventModifierFlagOption};
    for(int i=0;i<3;i++)if((prior^m)&masks[i])ad_event(self.sid,(m&masks[i])?5:6,16+i,0);
    prior=m;
}
-(void)flagsChanged:(NSEvent *)e{if(!self.suspended&&self.control)[self syncModifiers:e];}
-(BOOL)performKeyEquivalent:(NSEvent *)e{
    if(!self.suspended&&self.control&&self.window.firstResponder==self&&(e.modifierFlags&NSEventModifierFlagCommand)
        &&e.keyCode<128&&vk[e.keyCode]&&vk[e.keyCode]!='Q'&&vk[e.keyCode]!='W'){
        [self keyDown:e];return YES;
    }
    return [super performKeyEquivalent:e];
}
-(void)keyDown:(NSEvent *)e{
    if(self.suspended||!self.control||e.keyCode>=128)return;
    [self syncModifiers:e];
    int k=vk[e.keyCode];
    if(!k)return;
    if(self.localIME&&!(prior&(NSEventModifierFlagControl|NSEventModifierFlagOption))&&
        (composition.length||k==32||(k>=48&&k<=90)||(k>=96&&k<=111)||k>=186)){
        [self interpretKeyEvents:@[e]];return;
    }
    keys[e.keyCode]=YES;ad_event(self.sid,5,k,0);
}
-(void)keyUp:(NSEvent *)e{
    if(e.keyCode<128&&keys[e.keyCode]){keys[e.keyCode]=NO;ad_event(self.sid,6,vk[e.keyCode],0);}
}
-(void)insertText:(id)s replacementRange:(NSRange)r{
    composition=nil;
    if(self.suspended||!self.control)return;
    NSString *str=[s isKindOfClass:NSAttributedString.class]?[s string]:s;
    for(NSUInteger i=0;i<str.length;i++){
        unichar c=[str characterAtIndex:i];if(c>=32&&c!=127)ad_event(self.sid,8,c,0);
    }
}
-(void)insertText:(id)s{[self insertText:s replacementRange:NSMakeRange(NSNotFound,0)];}
-(void)doCommandBySelector:(SEL)selector{
    NSEvent *e=NSApp.currentEvent;
    if(!self.suspended&&self.control&&e.type==NSEventTypeKeyDown&&e.keyCode<128&&vk[e.keyCode]){
        ad_event(self.sid,5,vk[e.keyCode],0);ad_event(self.sid,6,vk[e.keyCode],0);
    }
}
-(void)setMarkedText:(id)s selectedRange:(NSRange)r replacementRange:(NSRange)rep{
    composition=[[s isKindOfClass:NSAttributedString.class]?[s string]:s copy];
}
-(void)unmarkText{composition=nil;}
-(BOOL)hasMarkedText{return composition.length>0;}
-(NSRange)markedRange{return NSMakeRange(composition.length?0:NSNotFound,composition.length);}
-(NSRange)selectedRange{return NSMakeRange(composition.length,0);}
-(NSArray *)validAttributesForMarkedText{return @[];}
-(NSAttributedString *)attributedSubstringForProposedRange:(NSRange)range actualRange:(NSRangePointer)actual{return nil;}
-(NSUInteger)characterIndexForPoint:(NSPoint)point{return NSNotFound;}
-(NSRect)firstRectForCharacterRange:(NSRange)range actualRange:(NSRangePointer)outRange{
    if(outRange)*outRange=range;
    NSPoint p=self.window.mouseLocationOutsideOfEventStream;
    return [self.window convertRectToScreen:NSMakeRect(p.x,p.y,1,16)];
}
@end
