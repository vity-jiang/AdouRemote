#ifndef AD_FULLSCREEN_H
#define AD_FULLSCREEN_H
// Platform-independent layout and state. All dimensions are AppKit points.
#include <stdbool.h>
#include <math.h>
typedef struct {
    bool full, switching, target;
    double deadline, hideAt, errorUntil;
} ADPresentation;
typedef struct { double x, y, width, height; } ADBox;
typedef struct { ADBox picture, bar; } ADLayout;

static inline ADLayout ADViewerLayout(double w,double h,double inset,bool full){
    const double bh=45, margin=(w>=580?12:0);
    if(!full) return (ADLayout){{0,bh,w,fmax(0,h-bh)},{0,0,w,bh}};
    double bw=fmin(780,w-2*margin);
    return (ADLayout){{0,0,w,h},{(w-bw)*.5,fmax(0,h-inset-bh-8),bw,bh}};
}
static inline bool ADBeginSwitch(ADPresentation *s,bool enter,double now){
    if(s->switching)return false;
    s->switching=true; s->target=enter; s->deadline=now+5;
    s->errorUntil=0;
    return true;
}
static inline void ADFinishSwitch(ADPresentation *s,bool full,bool failed,double now){
    s->switching=false; s->full=full; s->deadline=0;
    s->hideAt=full?now+3:0;
    s->errorUntil=failed?now+5:0;
}
static inline bool ADShowBar(ADPresentation *s,ADBox bar,double x,double y,double now,
                              bool wasVisible,bool canHover){
    if(!s->full||s->switching)return true;
    if(canHover){
        bool trigger=fabs(x-(bar.x+bar.width*.5))<=96 && y>=bar.y+bar.height-10;
        bool inside=wasVisible && x>=bar.x-4 && x<=bar.x+bar.width+4 && y>=bar.y-4;
        if(trigger||inside)s->hideAt=fmax(s->hideAt,now+1.0);
    }
    return now<s->hideAt;
}
// F11 and Ctrl-Command-F are local actions, never remote key presses.
static inline bool ADFullScreenKey(unsigned code,bool control,bool command,bool option,bool shift){
    return code==103 || (code==3 && control && command && !option && !shift);
}
#endif
