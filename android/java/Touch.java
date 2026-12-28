package cn.adou.remote;

import android.accessibilityservice.*;
import android.view.accessibility.AccessibilityEvent;
import android.view.accessibility.AccessibilityNodeInfo;
import android.os.Bundle;
import android.text.InputType;
import android.graphics.Path;
import android.os.SystemClock;
import android.app.KeyguardManager;

public final class Touch extends AccessibilityService {
    static volatile Touch active;
    static volatile int epoch;
    private float x,y;
    private Path stroke;
    private long began;
    private boolean allowed,ctrl;
    private char high;
    @Override protected void onServiceConnected(){active=this;}
    @Override public void onDestroy(){active=null;clear();super.onDestroy();}
    @Override public void onInterrupt(){clear();}
    @Override public void onAccessibilityEvent(AccessibilityEvent e){
        if(!Core.control)return;
        allowed=ordinary(e.getPackageName());
        high=0;ctrl=false;
        if(!allowed)stroke=null;
    }
    private boolean ordinary(CharSequence pkg){
        String name=String.valueOf(pkg);
        return !name.isEmpty()&&!name.equals(getPackageName())&&!name.equals("com.android.systemui")&&!name.equals("com.android.settings")
          &&!name.contains("permissioncontroller")&&!name.contains("packageinstaller")&&!name.equals("null");
    }
    static void clear(){epoch++;if(active!=null){active.stroke=null;active.allowed=false;active.high=0;active.ctrl=false;}}
    static void accept(int kind,int x,int y){
        int tag=epoch;
        Core.ui.post(()->{if(active!=null&&Core.control&&tag==epoch&&Core.service!=null)active.apply(kind,x,y);});
    }
    private void apply(int kind,int a,int b){
        if(kind==7){stroke=null;high=0;ctrl=false;return;}
        if((kind==5||kind==6)&&(a==17||a==162||a==163)){ctrl=kind==5;return;}
        if(getSystemService(KeyguardManager.class).isKeyguardLocked())return;
        // Keyboard actions validate the focused editor itself. A newly connected
        // service may not have received a window-state event yet.
        if(kind==8){
            if(a<32||a>65535||a==127){high=0;return;}
            char c=(char)a,prev=high;high=0;
            if(Character.isHighSurrogate(c)){high=c;return;}
            if(Character.isLowSurrogate(c)){
                if(prev!=0)edit(0,new String(new char[]{prev,c}));
            }else edit(0,String.valueOf(c));
            return;
        }
        if(kind==5&&a!=27){
            high=0;
            if(ctrl?a==65:(a==8||a==13||a==35||a==36||a==37||a==39||a==46))edit(a,"");
            return;
        }
        if(!allowed)return;
        int w=Core.size>>>16,h=Core.size&65535,edge=(int)(28*getResources().getDisplayMetrics().density);
        if(kind==1){
            x=a;y=b;
            if(y<edge||y>=h-edge||x<0||x>=w){stroke=null;return;}
            if(stroke!=null)stroke.lineTo(x,y);
        }else if(kind==2&&a==0&&y>=edge&&y<h-edge){
            stroke=new Path();stroke.moveTo(x,y);began=SystemClock.uptimeMillis();
        }else if(kind==3&&a==0&&stroke!=null){
            perform(stroke,Math.max(50,Math.min(1500,SystemClock.uptimeMillis()-began)));stroke=null;
        }else if(kind==4&&a!=0&&y>=edge&&y<h-edge){
            Path p=new Path();p.moveTo(x,y);p.lineTo(x,Math.max(edge,Math.min(h-edge-1,y+Math.signum(a)*h/4)));
            perform(p,210);
        }else if((kind==3&&a==1)||(kind==5&&a==27))performGlobalAction(GLOBAL_ACTION_BACK);
    }
    private static boolean sensitive(AccessibilityNodeInfo n){
        int t=n.getInputType(),type=t&InputType.TYPE_MASK_CLASS,v=t&InputType.TYPE_MASK_VARIATION;
        return n.isPassword() || (type==InputType.TYPE_CLASS_NUMBER && v==InputType.TYPE_NUMBER_VARIATION_PASSWORD)
            || (type==InputType.TYPE_CLASS_TEXT && (v==InputType.TYPE_TEXT_VARIATION_PASSWORD
                || v==InputType.TYPE_TEXT_VARIATION_WEB_PASSWORD || v==InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD));
    }
    private static void select(AccessibilityNodeInfo n,int start,int end){
        Bundle args=new Bundle();
        args.putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_START_INT,start);
        args.putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_END_INT,end);
        n.performAction(AccessibilityNodeInfo.ACTION_SET_SELECTION,args);
    }
    private void edit(int key,String insert){
        AccessibilityNodeInfo n=null;
        try{
            n=findFocus(AccessibilityNodeInfo.FOCUS_INPUT);
            if(n==null||!n.refresh()||!n.isFocused()||!n.isEditable()||!n.isEnabled()||!n.isVisibleToUser()
                ||!ordinary(n.getPackageName())||sensitive(n)||!Core.control||Core.service==null)return;
            CharSequence value=n.isShowingHintText()?null:n.getText();
            String s=value==null?"":value.toString();
            int a=n.getTextSelectionStart(),b=n.getTextSelectionEnd();
            int left=Math.min(a,b),right=Math.max(a,b),end=s.length();
            if(end==0)left=right=0;
            if(left<0||right>end||end>100000)return;
            int before=left==0?0:s.offsetByCodePoints(left,-1);
            int after=right==end?end:s.offsetByCodePoints(right,1);
            switch(key){
                case 65:select(n,0,end);return;
                case 35:select(n,end,end);return;
                case 36:select(n,0,0);return;
                case 37:if(left==right)left=before;select(n,left,left);return;
                case 39:if(left==right)right=after;select(n,right,right);return;
                case 8:if(left==right)left=before;break;
                case 46:if(left==right)right=after;break;
                case 13:
                    if(!n.isMultiLine()){
                        if(android.os.Build.VERSION.SDK_INT>=30)
                            n.performAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_IME_ENTER.getId());
                        return;
                    }
                    insert="\n";break;
            }
            if(left==right&&insert.isEmpty())return;
            String result=s.substring(0,left)+insert+s.substring(right);
            if(n.getMaxTextLength()>0&&result.length()>n.getMaxTextLength())return;
            Bundle args=new Bundle();
            args.putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE,result);
            if(n.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT,args)){
                int cursor=left+insert.length();
                select(n,cursor,cursor);
            }
        }catch(RuntimeException ignored){
            // The editor can disappear between focus lookup and the action.
        }finally{if(n!=null)n.recycle();}
    }
    private void perform(Path p,long ms){
        dispatchGesture(new GestureDescription.Builder().addStroke(new GestureDescription.StrokeDescription(p,0,ms)).build(),null,null);
    }
}
