package cn.adou.remote;

import android.graphics.*;
import android.view.*;
import android.widget.*;
import android.os.SystemClock;

final class RemoteView extends FrameLayout implements TextureView.SurfaceTextureListener {
    final int width,height,id;
    boolean control;
    final Main owner;
    final TextureView texture;
    final RectF crop=new RectF(),shown=new RectF();
    final RectF[] screens;
    final Matrix transform=new Matrix();
    final int slop;
    int selected;
    float zoom=1,dx,dy,startX,startY,lastX,lastY,baseSpan,lastSpan,scroll;
    long began;
    boolean multi,down,pinching,valid,dragging,ready;
    Surface surface;
    final Runnable right=()->{
        if(valid&&!multi&&!dragging&&control&&ready){
            click(startX,startY,1);valid=false;performHapticFeedback(HapticFeedbackConstants.LONG_PRESS);
        }
    };
    RemoteView(Main m,int id,int w,int h,boolean allow,String layout){
        super(m);owner=m;this.id=id;width=w;height=h;control=allow;
        slop=ViewConfiguration.get(m).getScaledTouchSlop();
        setBackgroundColor(0xff07101c);setKeepScreenOn(true);
        String[] parts=layout.isEmpty()?new String[]{"0,0,"+w+","+h}:layout.split(";");
        screens=new RectF[parts.length];
        for(int i=0;i<parts.length;i++){
            String[] p=parts[i].split(",");
            int x=Integer.parseInt(p[0]),y=Integer.parseInt(p[1]);
            screens[i]=new RectF(x,y,x+Integer.parseInt(p[2]),y+Integer.parseInt(p[3]));
        }
        crop.set(screens[0]);texture=new TextureView(m);texture.setOpaque(false);
        texture.setSurfaceTextureListener(this);addView(texture,new LayoutParams(-1,-1));
        setContentDescription("远程画面");setClickable(true);
    }
    @Override public void onSurfaceTextureAvailable(SurfaceTexture tex,int w,int h){
        tex.setDefaultBufferSize(width,height);surface=new Surface(tex);
        if(id==Core.viewer)Core.surface=surface;fit();
    }
    @Override public void onSurfaceTextureSizeChanged(SurfaceTexture t,int w,int h){fit();}
    @Override public void onSurfaceTextureUpdated(SurfaceTexture t){}
    @Override public boolean onSurfaceTextureDestroyed(SurfaceTexture t){
        if(Core.surface==surface)Core.surface=null;
        if(surface!=null){surface.release();surface=null;}
        if(Core.viewer==id)post(()->{if(Core.viewer==id)owner.end("画面已关闭");});
        return true;
    }
    void choose(int n){
        cancelInput();selected=n;crop.set(screens[n]);zoom=1;dx=dy=0;
        Core.send.execute(()->{if(Core.viewer==id)Core.action(6,n,0,"");});fit();
    }
    void resetZoom(){zoom=1;dx=dy=0;fit();}
    @Override protected void onSizeChanged(int w,int h,int oldW,int oldH){
        cancelInput();
        // Resizing for the IME must not lose the portion of the document being edited.
        if(oldW==w&&oldH>0&&h>0&&zoom>1){
            float ratio=Math.min(w/crop.width(),h/crop.height())/
                        Math.min(oldW/crop.width(),oldH/crop.height());
            dx*=ratio;dy*=ratio;fit();
        }else resetZoom();
    }
    static float clamp(float v,float max){return Math.max(-max,Math.min(max,v));}
    void fit(){
        int w=getWidth(),h=getHeight();if(w==0||h==0)return;
        float scale=Math.min(w/crop.width(),h/crop.height())*zoom;
        float sw=crop.width()*scale,sh=crop.height()*scale;
        dx=clamp(dx,Math.max(0,(sw-w)/2));dy=clamp(dy,Math.max(0,(sh-h)/2));
        float l=(w-sw)/2+dx,t=(h-sh)/2+dy;
        shown.set(l,t,l+sw,t+sh);
        transform.setScale(width*scale/w,height*scale/h);
        transform.postTranslate(l-crop.left*scale,t-crop.top*scale);
        texture.setTransform(transform);invalidate();
    }
    @Override protected void dispatchDraw(Canvas canvas){
        int save=canvas.save();canvas.clipRect(shown);super.dispatchDraw(canvas);canvas.restoreToCount(save);
    }
    void send(int kind,int x,int y){
        if(!control||!ready||id!=Core.viewer)return;
        Core.send.execute(()->{if(id==Core.viewer)Core.input(id,kind,x,y);});
    }
    static int norm(float v,float origin,float extent){
        return Math.round(65535f*Math.min(1f,Math.max(0f,(v-origin)/Math.max(1f,extent-1f))));
    }
    void move(float x,float y){send(1,norm(x,shown.left,shown.width()),norm(y,shown.top,shown.height()));}
    void click(float x,float y,int button){move(x,y);send(2,button,0);send(3,button,0);}
    void cancelInput(){
        removeCallbacks(right);if(down)send(7,0,0);
        valid=down=multi=pinching=dragging=false;
    }
    @Override public boolean onGenericMotionEvent(MotionEvent e){
        if(control&&ready&&e.isFromSource(InputDevice.SOURCE_MOUSE)&&shown.contains(e.getX(),e.getY())){
            move(e.getX(),e.getY());
            if(e.getActionMasked()==MotionEvent.ACTION_SCROLL)send(4,Math.round(e.getAxisValue(MotionEvent.AXIS_VSCROLL)*120),0);
            return true;
        }
        return super.onGenericMotionEvent(e);
    }
    int mouseButton=-1;
    @Override public boolean onTouchEvent(MotionEvent e){
        if(e.isFromSource(InputDevice.SOURCE_MOUSE)&&ready&&control){
            if(e.getActionMasked()==MotionEvent.ACTION_CANCEL){send(7,0,0);mouseButton=-1;return true;}
            if(!shown.contains(e.getX(),e.getY())&&mouseButton<0)return true;
            move(e.getX(),e.getY());
            if(e.getActionMasked()==MotionEvent.ACTION_DOWN){
                mouseButton=e.isButtonPressed(MotionEvent.BUTTON_SECONDARY)?1:e.isButtonPressed(MotionEvent.BUTTON_TERTIARY)?2:0;
                send(2,mouseButton,0);
            }else if(e.getActionMasked()==MotionEvent.ACTION_UP&&mouseButton>=0){send(3,mouseButton,0);mouseButton=-1;}
            return true;
        }
        float x=e.getX(),y=e.getY();
        switch(e.getActionMasked()){
          case MotionEvent.ACTION_DOWN:
            cancelInput();valid=shown.contains(x,y);startX=x;startY=y;
            began=e.getEventTime();if(valid&&control)postDelayed(right,520);break;
          case MotionEvent.ACTION_POINTER_DOWN:
            removeCallbacks(right);
            if(down){send(7,0,0);down=false;}
            multi=true;
            lastX=(x+e.getX(1))/2;lastY=(y+e.getY(1))/2;
            baseSpan=lastSpan=Math.max(1,(float)Math.hypot(x-e.getX(1),y-e.getY(1)));scroll=0;
            break;
          case MotionEvent.ACTION_MOVE:
            if(multi&&e.getPointerCount()==2){
                float cx=(x+e.getX(1))/2,cy=(y+e.getY(1))/2;
                float span=Math.max(1,(float)Math.hypot(x-e.getX(1),y-e.getY(1)));
                if(Math.abs(span-baseSpan)>slop*1.3)pinching=true;
                if(pinching||zoom>1.001f){
                    float old=zoom;
                    if(pinching)zoom=Math.max(1,Math.min(5,zoom*span/lastSpan));
                    dx=cx-getWidth()/2f-(lastX-getWidth()/2f-dx)*zoom/old;
                    dy=cy-getHeight()/2f-(lastY-getHeight()/2f-dy)*zoom/old;fit();
                }else if(valid&&control&&shown.contains(cx,cy)){
                    scroll+=cy-lastY;
                    if(Math.abs(scroll)>slop*2){move(cx,cy);send(4,scroll>0?120:-120,0);scroll=0;}
                }
                lastX=cx;lastY=cy;lastSpan=span;
            }else if(!multi&&valid){
                if(!dragging&&Math.hypot(x-startX,y-startY)>slop){
                    removeCallbacks(right);dragging=true;
                    if(control&&ready){move(startX,startY);send(2,0,0);down=true;}
                }
                if(down)move(x,y);
                if(!control&&dragging){dx+=x-startX;dy+=y-startY;startX=x;startY=y;fit();}
            }
            break;
          case MotionEvent.ACTION_UP:
            if(valid&&!multi&&ready){
                if(down){move(x,y);send(3,0,0);down=false;}
                else if(!dragging&&shown.contains(x,y)&&e.getEventTime()-began<520)click(x,y,0);
            }
            cancelInput();break;
          case MotionEvent.ACTION_CANCEL:cancelInput();break;
        }
        return true;
    }
}
