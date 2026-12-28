package cn.adou.remote;

import android.graphics.Color;
import android.text.InputFilter;
import android.view.*;
import android.view.inputmethod.*;
import android.widget.*;

/** Focus-scoped remote keys with an optional local draft for composition. */
final class RemoteKeyboard extends LinearLayout {
    private static final int BACKSPACE=8, DELETE=46;
    private final Main owner;
    private final RemoteView target;
    private final Draft draft;
    private final LinearLayout edit;
    private final HorizontalScrollView scroll;
    private final Space divider;
    private final InputMethodManager ime;
    private final int surface=0xff172539, keyColor=0xff293c54;
    private boolean direct=true;
    private final boolean mobile;
    private TextView toggle,submitButton;
    private TextView held;
    private int repeating;
    private final Runnable repeat=new Runnable(){
        public void run(){
            if(held==null||!held.isPressed()||!active()){stopRepeat();return;}
            chord(repeating);
            postDelayed(this,85);
        }
    };

    RemoteKeyboard(Main m,RemoteView view){
        super(m);
        owner=m;
        target=view;
        mobile="Android".equals(Core.action(15,0,0,m.target).split(" · ")[0]);
        ime=m.getSystemService(InputMethodManager.class);
        setOrientation(VERTICAL);
        setBackgroundColor(surface);
        m.pad(this,8,5);
        edit=m.put(this,m.row(true));
        draft=m.add(edit,new Draft(),0,44,1);
        m.gap(edit,6);
        toggle=key(edit,"远端输入",80,keyColor,()->switchMode());
        submitButton=key(edit,"发送",55,0xff0875f5,this::submit);submitButton.setVisibility(GONE);
        key(edit,"收起",52,surface,m::closeKeyboard);
        divider=m.add(this,new Space(m),5,5,0);
        scroll=m.add(this,new HorizontalScrollView(m),-1,43,0);
        scroll.setHorizontalScrollBarEnabled(false);
        LinearLayout keys=m.row(true);
        scroll.addView(keys);
        remoteKey(keys,"退格",BACKSPACE);
        remoteKey(keys,"Delete",DELETE);
        remoteKey(keys,"←",37);
        remoteKey(keys,"→",39);
        remoteKey(keys,"回车",13);
        remoteKey(keys,"全选",17,65);
        remoteKey(keys,"撤销",17,90);
        remoteKey(keys,"复制",17,67);
        remoteKey(keys,"粘贴",17,86);
        remoteKey(keys,"↑",38);
        remoteKey(keys,"↓",40);
        remoteKey(keys,"Home",36);
        remoteKey(keys,"End",35);
        remoteKey(keys,"Tab",9);
        remoteKey(keys,"Esc",27);
        remoteKey(keys,"Alt Tab",18,9);
        arrange();
    }

    // A landscape IME can leave less than 140 dp above it for video and controls.
    void arrange(){
        boolean wide=owner.landscape()&&getResources().getConfiguration().screenWidthDp>=550;
        setOrientation(wide?HORIZONTAL:VERTICAL);
        edit.setLayoutParams(new LayoutParams(wide?0:-1,owner.dp(44),wide?1:0));
        scroll.setLayoutParams(new LayoutParams(wide?0:-1,owner.dp(43),wide?1:0));
        divider.setVisibility(wide?GONE:VISIBLE);
        draft.setHint(direct?"直接输入":wide?"草稿":"输入草稿");
        draft.setCursorVisible(!direct);
    }

    private TextView key(LinearLayout row,String title,int w,int color,Runnable action){
        TextView key=owner.add(row,owner.txt(title,14,Color.WHITE,true),w,43,0);
        key.setBackground(owner.box(color,10));
        key.setGravity(Gravity.CENTER);
        owner.tap(key,action);
        key.setFocusableInTouchMode(false);
        return key;
    }

    private void remoteKey(LinearLayout row,String title,int... keys){
        TextView key=key(row,title,title.length()>4?70:56,keyColor,()->chord(keys));
        owner.gap(row,6);
        if(keys.length!=1)return;
        int vk=keys[0];
        if(vk!=BACKSPACE&&vk!=DELETE&&(vk<37||vk>40))return;
        // Repeat complete pairs rather than leaving a modifier/key held over the network.
        key.setOnLongClickListener(v->{
            stopRepeat();
            held=key;repeating=vk;
            repeat.run();return true;
        });
        key.setOnTouchListener((v,e)->{
            int a=e.getActionMasked();
            if(a==MotionEvent.ACTION_CANCEL||a==MotionEvent.ACTION_UP)stopRepeat();
            return false;
        });
    }

    void stopRepeat(){
        held=null;removeCallbacks(repeat);
    }
    @Override protected void onDetachedFromWindow(){
        stopRepeat();super.onDetachedFromWindow();
    }
    private boolean active(){
        return isAttachedToWindow()&&hasWindowFocus()&&owner.remote==target&&
            target.ready&&target.control&&Core.viewer==target.id;
    }
    private void chord(int... keys){
        if(!active())return;
        for(int vk:keys)target.send(5,vk,0);
        for(int i=keys.length-1;i>=0;i--)target.send(6,keys[i],0);
    }
    private void switchMode(){
        if(!direct&&draft.length()>0){owner.toast("请先发送或清空草稿");return;}
        direct=!direct;toggle.setText(direct?"远端输入":"本地草稿");
        submitButton.setVisibility(direct?GONE:VISIBLE);
        arrange();ime.restartInput(draft);showIme();
    }
    private void type(CharSequence text){
        if(!active()||text==null)return;
        for(int i=0;i<Math.min(text.length(),512);i++){
            char c=text.charAt(i);
            if(c=='\n'||c=='\r')chord(13);
            else if(!mobile&&c>='a'&&c<='z')chord(c-32);
            else if(!mobile&&c>='A'&&c<='Z')chord(16,c);
            else if(!mobile&&(c==' '||c>='0'&&c<='9'))chord(c);
            else if(c>=32&&c!=127)target.send(8,c,0);
        }
    }
    private void submit(){
        if(!active()||draft.length()==0)return;
        String text=draft.getText().toString();
        for(int i=0;i<text.length();i++){
            int c=text.charAt(i);
            if(c>=32&&c!=127)target.send(8,c,0);
        }
        draft.getText().clear();
        ime.restartInput(draft);
        draft.requestFocus();
    }
    void showIme(){
        draft.requestFocus();
        draft.post(()->{if(isAttachedToWindow()&&draft.hasFocus())ime.showSoftInput(draft,InputMethodManager.SHOW_IMPLICIT);});
    }
    void close(){
        stopRepeat();
        ime.hideSoftInputFromWindow(draft.getWindowToken(),0);
        draft.clearFocus();
    }

    private final class Draft extends EditText {
        private int generation;
        Draft(){
            super(owner);
            setSingleLine(true);
            setTextSize(15);
            setTextColor(Color.WHITE);
            setHintTextColor(0xffc3d5e9);
            setBackground(owner.box(0xff0c192a,10));
            owner.pad(this,10,0);
            setImportantForAutofill(IMPORTANT_FOR_AUTOFILL_NO);
            setFilters(new InputFilter[]{new InputFilter.LengthFilter(512)});
            setImeOptions(EditorInfo.IME_FLAG_NO_EXTRACT_UI|EditorInfo.IME_FLAG_NO_FULLSCREEN|
                EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING|EditorInfo.IME_ACTION_SEND);
            setOnEditorActionListener((v,action,e)->{
                if(action!=EditorInfo.IME_ACTION_SEND&&action!=EditorInfo.IME_ACTION_DONE&&
                   (e==null||e.getKeyCode()!=KeyEvent.KEYCODE_ENTER))return false;
                if(e==null||e.getAction()==KeyEvent.ACTION_DOWN&&e.getRepeatCount()==0){if(direct)chord(13);else submit();}
                return true;
            });
        }

        private boolean emptyAndFocused(){
            return length()==0&&isFocused()&&active()&&
                BaseInputConnection.getComposingSpanStart(getText())<0;
        }

        @Override public boolean onKeyDown(int key,KeyEvent event){
            if(direct&&active()){
                int vk=Main.virtualKey(key);
                if(vk!=0&&!mobile){chord(vk);return true;}
                int c=event.getUnicodeChar();if(c>=32&&Character.isValidCodePoint(c)){type(new String(Character.toChars(c)));return true;}
            }
            if(emptyAndFocused()&&!event.isCtrlPressed()&&!event.isAltPressed()){
                switch(key){
                    case KeyEvent.KEYCODE_DEL:chord(BACKSPACE);return true;
                    case KeyEvent.KEYCODE_FORWARD_DEL:chord(DELETE);return true;
                    case KeyEvent.KEYCODE_DPAD_LEFT:chord(37);return true;
                    case KeyEvent.KEYCODE_DPAD_RIGHT:chord(39);return true;
                    case KeyEvent.KEYCODE_DPAD_UP:chord(38);return true;
                    case KeyEvent.KEYCODE_DPAD_DOWN:chord(40);return true;
                }
            }
            return super.onKeyDown(key,event);
        }

        @Override public InputConnection onCreateInputConnection(EditorInfo out){
            InputConnection base=super.onCreateInputConnection(out);
            if(base==null)return null;
            if(direct){
                out.inputType=android.text.InputType.TYPE_CLASS_TEXT|android.text.InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS;
                out.imeOptions=EditorInfo.IME_FLAG_NO_EXTRACT_UI|EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING|EditorInfo.IME_ACTION_DONE;
            }
            final int connection=++generation;
            return new InputConnectionWrapper(base,false){
                @Override public boolean commitText(CharSequence text,int pos){
                    if(connection!=generation)return false;
                    if(!direct)return super.commitText(text,pos);
                    super.finishComposingText();getText().clear();type(text);return true;
                }
                @Override public boolean finishComposingText(){
                    if(connection!=generation)return false;
                    if(direct&&length()>0){String text=getText().toString();getText().clear();type(text);}
                    return super.finishComposingText();
                }
                private boolean forward(int before,int after){
                    if(connection!=generation||!emptyAndFocused())return false;
                    if(before==1&&after==0)chord(BACKSPACE);
                    else if(before==0&&after==1)chord(DELETE);
                    else return false;
                    return true;
                }
                @Override public boolean deleteSurroundingText(int before,int after){
                    return forward(before,after)||super.deleteSurroundingText(before,after);
                }
                @Override public boolean deleteSurroundingTextInCodePoints(int before,int after){
                    return forward(before,after)||super.deleteSurroundingTextInCodePoints(before,after);
                }
            };
        }
    }
}
