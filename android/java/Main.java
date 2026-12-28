package cn.adou.remote;
import android.app.*;
import android.content.*;
import android.content.pm.*;
import android.content.res.Configuration;
import android.graphics.*;
import android.graphics.drawable.*;
import android.media.projection.*;
import android.os.*;
import android.provider.Settings;
import android.text.*;
import android.view.*;
import android.view.inputmethod.*;
import android.widget.*;
import java.util.*;

public final class Main extends Activity {
    static final int WHITE=0xffffffff,RED=0xffe74250;
    int ink,muted,card,pale,base,blue;
    int state,serial,requested,quality;
    boolean returnPortrait,night,sound,visible,full,pinShown,waitingAccess,awaitingCapture;
    String own,invite="",target="",last="",origin="",stats="";
    String[] qualities={"自动","流畅 · 720p","高清 · 1080p","超清 · 高码率","最高 · 4K"};
    SharedPreferences prefs;
    LinearLayout root,body,bar,head;
    TextView pin,ttl,status,notice,statText,compact;
    Dialog dialog;
    RemoteView remote;
    RemoteKeyboard editor;
    ScannerUI scanner;
    int dp(float n){return Math.round(n*getResources().getDisplayMetrics().density);}
    void palette(){
        ink=night?0xffedf5ff:0xff14223b;muted=night?0xffa1b5ce:0xff637690;
        card=night?0xff192638:WHITE;pale=night?0xff1b395c:0xffe5eeff;
        blue=night?0xff72b7ff:0xff2968f5;base=night?0xff111b29:0xfff6f8fb;
    }
    @Override protected void onCreate(Bundle b){
        super.onCreate(b);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
        prefs=getSharedPreferences("prefs",0);
        night=prefs.getBoolean("night",false);quality=prefs.getInt("quality",0);sound=prefs.getBoolean("sound",true);
        palette();Core.main=this;measureScreen();
        own=Core.action(0,getPackageName().equals("cn.adou.lab")?1:0,0,getNoBackupFilesDir().getAbsolutePath());
        Core.action(7,sound?1:0,0,"");
        if(own.startsWith("!")){toast(own.substring(1));finish();return;}
        listen();
        home();
    }
    void measureScreen(){Point pt=new Point();getWindowManager().getDefaultDisplay().getRealSize(pt);Core.size=(pt.x<<16)|pt.y;}
    void toast(String s){Toast.makeText(this,s,Toast.LENGTH_SHORT).show();}
    void dismiss(){if(dialog!=null){dialog.dismiss();dialog=null;}}
    GradientDrawable box(int color,int radius){GradientDrawable d=new GradientDrawable();d.setColor(color);d.setCornerRadius(dp(radius));return d;}
    LinearLayout row(boolean horizontal){
        LinearLayout v=new LinearLayout(this);v.setOrientation(horizontal?0:1);
        if(horizontal)v.setGravity(Gravity.CENTER_VERTICAL);
        return v;
    }
    void pad(View v,int x,int y){v.setPadding(dp(x),dp(y),dp(x),dp(y));}
    <T extends View> T add(LinearLayout l,T v,int w,int h,float weight){
        l.addView(v,new LinearLayout.LayoutParams(w>0?dp(w):w,h>0?dp(h):h,weight));return v;
    }
    <T extends View> T put(LinearLayout l,T v){return add(l,v,-1,-2,0);}
    void gap(LinearLayout l,int n){if(l.getOrientation()==1)add(l,new Space(this),1,n,0);else add(l,new Space(this),n,1,0);}
    TextView txt(String str,int size,int color,boolean bold){
        TextView v=new TextView(this);v.setText(str);v.setTextColor(color);v.setTextSize(size);v.setIncludeFontPadding(false);
        if(bold)v.setTypeface(Typeface.create("sans-serif-medium",Typeface.BOLD));v.setGravity(Gravity.CENTER_VERTICAL);return v;
    }
    TextView label(LinearLayout l,String s,int size,int color,boolean bold){return put(l,txt(s,size,color,bold));}
    TextView center(LinearLayout l,String s,int size,int color){TextView t=label(l,s,size,color,false);t.setGravity(17);return t;}
    ImageView icon(int id,int color){
        ImageView v=new ImageView(this);v.setImageResource(id);v.setScaleType(ImageView.ScaleType.FIT_CENTER);
        if(color!=0)v.setColorFilter(color);return v;
    }
    <T extends View> T tap(T v,Runnable f){
        v.setClickable(true);v.setFocusable(true);v.setOnClickListener(x->f.run());
        v.setForeground(new RippleDrawable(android.content.res.ColorStateList.valueOf(0x251582fe),null,box(WHITE,14)));return v;
    }
    TextView button(LinearLayout l,String s,int bg,int fg,Runnable r){
        TextView v=txt(s,16,fg,true);v.setGravity(17);v.setBackground(box(bg,14));tap(v,r);return add(l,v,-1,50,0);
    }
    TextView primary(LinearLayout l,String t,Runnable f){
        TextView v=button(l,t,blue,WHITE,f);
        GradientDrawable g=new GradientDrawable(GradientDrawable.Orientation.LEFT_RIGHT,new int[]{0xff198aff,0xff0968f3});g.setCornerRadius(dp(14));v.setBackground(g);return v;
    }
    LinearLayout panel(LinearLayout l,int p){
        LinearLayout v=put(l,row(false));pad(v,p,p);v.setBackground(box(card,21));v.setElevation(dp(1));return v;
    }
    LinearLayout item(LinearLayout parent,int res,String name,String sub,Runnable click){
        LinearLayout l=put(parent,row(true));pad(l,15,13);l.setMinimumHeight(dp(60));
        ImageView i=add(l,icon(res,blue),44,44,0);i.setBackground(box(pale,14));pad(i,10,10);gap(l,13);
        LinearLayout col=add(l,row(false),0,-2,1);label(col,name,15,ink,true);
        if(!sub.isEmpty()){gap(col,4);l.setTag(label(col,sub,12,muted,false));}
        if(click!=null){add(l,txt("›",23,muted,false),-2,-2,0);tap(l,click);}
        return l;
    }
    EditText field(LinearLayout l,String hint,boolean secret){
        EditText e=new EditText(this);e.setBackground(box(base,13));e.setTextColor(ink);e.setTextSize(16);e.setSingleLine();
        e.setHint(hint);e.setHintTextColor(muted);pad(e,14,0);e.setImeOptions(EditorInfo.IME_FLAG_NO_EXTRACT_UI|EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING|EditorInfo.IME_ACTION_DONE);
        e.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);
        if(secret){e.setInputType(InputType.TYPE_CLASS_NUMBER|InputType.TYPE_NUMBER_VARIATION_PASSWORD);e.setFilters(new InputFilter[]{new InputFilter.LengthFilter(8)});}
        return add(l,e,-1,52,0);
    }
    void chrome(boolean dark,boolean immersive){
        Window w=getWindow();int flags=dark?0:View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR|View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR;
        if(immersive)flags=View.SYSTEM_UI_FLAG_FULLSCREEN|View.SYSTEM_UI_FLAG_HIDE_NAVIGATION|View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY|View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN|View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION|View.SYSTEM_UI_FLAG_LAYOUT_STABLE;
        w.getDecorView().setSystemUiVisibility(flags);
        w.setStatusBarColor(dark?0xff0d1524:0xffeaf4ff);w.setNavigationBarColor(dark?0xff152134:WHITE);
    }
    void mount(View v){
        v.setOnApplyWindowInsetsListener((view,in)->{
            if(Build.VERSION.SDK_INT>=35){Insets i=in.getInsets(WindowInsets.Type.systemBars()|WindowInsets.Type.displayCutout()|WindowInsets.Type.ime());
                view.setPadding(i.left,i.top,i.right,i.bottom);}
            return in;
        });
        setContentView(v);
    }
    void page(int n,String title){
        dismiss();state=n;if(n<3)getWindow().clearFlags(WindowManager.LayoutParams.FLAG_SECURE);else getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);root=row(false);chrome(night,false);
        root.setBackgroundColor(base);
        ScrollView sv=add(root,new ScrollView(this),-1,0,1);sv.setVerticalScrollBarEnabled(false);body=row(false);pad(body,18,12);sv.addView(body);
        LinearLayout top=add(body,row(true),-1,54,0);
        if(n==0){add(top,icon(R.drawable.adou,0),38,38,0);gap(top,9);}
        if(n>2){ImageView back=add(top,icon(R.drawable.back,ink),42,42,0);pad(back,9,9);back.setContentDescription("返回");tap(back,this::onBackPressed);}
        add(top,txt(title,22,ink,true),0,-2,1);
        if(n==0){
            ImageView scan=add(top,icon(R.drawable.scan,ink),44,44,0);
            pad(scan,11,11);scan.setContentDescription("扫码或粘贴邀请");tap(scan,this::scanOptions);
        }
        gap(body,10);
        if(n<=2){
            LinearLayout tabs=add(root,row(true),-1,74,0);tabs.setBackgroundColor(card);
            String[] names={"连接","设备","设置"};int[] ids={R.drawable.link,R.drawable.device,R.drawable.setting};
            for(int i=0;i<3;i++){
                int j=i;boolean chosen=n==i;
                LinearLayout tab=add(tabs,row(false),0,-1,1);tab.setGravity(17);int col=chosen?blue:muted;
                ImageView im=add(tab,icon(ids[i],col),58,32,0);pad(im,16,4);if(chosen)im.setBackground(box(pale,20));
                gap(tab,3);center(tab,names[i],12,col);tap(tab,()->{if(j==0)home();if(j==1)devices();if(j==2)settings();});
            }
        }
        body.setAlpha(0);body.setTranslationY(dp(8));
        body.animate().alpha(1f).translationY(0).setDuration(240).setInterpolator(new android.view.animation.DecelerateInterpolator()).start();
        mount(root);
    }
    LinearLayout sheet(String title){
        dismiss();Dialog d=new Dialog(this,night?android.R.style.Theme_Material_Dialog_NoActionBar:android.R.style.Theme_Material_Light_Dialog_NoActionBar);
        dialog=d;
        ScrollView sc=new ScrollView(this);LinearLayout content=row(false);pad(content,22,24);sc.addView(content);
        sc.setBackground(box(card,24));LinearLayout header=put(content,row(true));
        add(header,txt(title,20,ink,true),0,-2,1);
        TextView close=add(header,txt("×",26,muted,false),40,40,0);close.setGravity(17);tap(close,d::cancel);
        gap(content,14);d.setContentView(sc);Window w=d.getWindow();w.setBackgroundDrawable(new ColorDrawable(Color.TRANSPARENT));
        w.addFlags(WindowManager.LayoutParams.FLAG_SECURE);w.setGravity(Gravity.BOTTOM);
        w.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE);
        d.show();w.setLayout(Math.min(dp(540),getResources().getDisplayMetrics().widthPixels),-2);
        return content;
    }
    String fmt(String id){return id.length()==9?id.substring(0,3)+" "+id.substring(3,6)+" "+id.substring(6):id;}
    boolean assistance=true,listening;
    void listen(){
        if(!assistance||listening||Core.viewer!=0||state>=4)return;
        measureScreen();
        String result=Core.cmd(2);
        if(result.startsWith("!")){toast(result.substring(1));return;}
        listening=true;invite=result;
    }
    void pauseListener(){
        if(listening){Core.cmd(5);listening=false;invite="";}
    }
    static final int WALL_BYTES=640*360*4;
    java.io.File chosenWall(){return new java.io.File(getNoBackupFilesDir(),"my-wallpaper.bgra");}
    // Android limits access to the system wallpaper. A local picker can supply
    // the same picture without requesting storage or screen capture permissions.
    int writeWallpaper(java.nio.ByteBuffer out){
        if(out==null||out.remaining()!=WALL_BYTES)return 0;
        try{
            if(prefs.getBoolean("customWall",false)&&chosenWall().length()==WALL_BYTES){
                byte[] buf=java.nio.file.Files.readAllBytes(chosenWall().toPath());
                if(buf.length==WALL_BYTES){out.put(buf);return 1;}
            }
            WallpaperManager manager=WallpaperManager.getInstance(this);
            if(Build.VERSION.SDK_INT>=33||manager.getWallpaperInfo()!=null)return 0;
            Drawable wall=manager.peekDrawable();if(wall==null)return 0;
            drawWall(wall,out);return 1;
        }catch(Exception|OutOfMemoryError ex){return 0;}
    }
    void drawWall(Drawable wall,java.nio.ByteBuffer out){
        int w=Math.max(1,wall.getIntrinsicWidth()),h=Math.max(1,wall.getIntrinsicHeight());
        float s=Math.max(640f/w,360f/h);int dx=Math.round((640-w*s)/2),dy=Math.round((360-h*s)/2);
        Bitmap bitmap=Bitmap.createBitmap(640,360,Bitmap.Config.ARGB_8888);
        Canvas canvas=new Canvas(bitmap);canvas.drawColor(Color.BLACK);
        Rect original=wall.copyBounds();
        wall.setBounds(dx,dy,640-dx,360-dy);wall.draw(canvas);wall.setBounds(original);
        int[] row=new int[640];out.order(java.nio.ByteOrder.LITTLE_ENDIAN);
        for(int y=0;y<360;y++){bitmap.getPixels(row,0,640,0,y,640,1);for(int c:row)out.putInt(c);}
        bitmap.recycle();
    }
    Bitmap readWall(String id){
        String fn=Core.action(13,0,0,id);
        if(!fn.matches("wallpaper-[0-9a-fA-F]{64}-[0-9a-fA-F]{64}[.]bgra"))return null;
        java.io.File file=new java.io.File(getNoBackupFilesDir(),fn);
        if(file.length()!=WALL_BYTES)return null;
        try{
            int[] pixels=new int[640*360];
            java.nio.ByteBuffer.wrap(java.nio.file.Files.readAllBytes(file.toPath())).order(java.nio.ByteOrder.LITTLE_ENDIAN).asIntBuffer().get(pixels);
            for(int i=0;i<pixels.length;i++)pixels[i]|=0xff000000;
            return Bitmap.createBitmap(pixels,640,360,Bitmap.Config.ARGB_8888);
        }catch(Exception ex){return null;}
    }
    void loadWall(ImageView v,String id){
        v.setScaleType(ImageView.ScaleType.CENTER_CROP);
        v.setBackground(new GradientDrawable(GradientDrawable.Orientation.TOP_BOTTOM,new int[]{0xffffd9b0,0xff8999cb,0xff235498,0xff0b2759}));
        v.setContentDescription("设备壁纸占位图");
        walls.execute(()->{
            Bitmap bmp=readWall(id);
            if(bmp!=null)Core.ui.post(()->{
                if(!v.isAttachedToWindow())return;
                v.setImageBitmap(bmp);v.setContentDescription("设备壁纸");
                v.setAlpha(.55f);v.animate().alpha(1).setDuration(260).start();
            });
        });
    }
    static final java.util.concurrent.ExecutorService walls=java.util.concurrent.Executors.newSingleThreadExecutor();
    String displayName(String id){
        return name(id).equals(fmt(id))?"设备 "+id.substring(5):name(id);
    }
    void hero(LinearLayout parent,String id){
        int height=Math.min(390,Math.max(215,getResources().getConfiguration().screenHeightDp/2-80));
        FrameLayout frame=add(parent,new FrameLayout(this),-1,height,0);
        frame.setBackground(box(ink,23));frame.setClipToOutline(true);
        ImageView photo=new ImageView(this);frame.addView(photo,new FrameLayout.LayoutParams(-1,-1));loadWall(photo,id);
        LinearLayout content=row(false);pad(content,21,19);content.setGravity(Gravity.BOTTOM);
        content.setBackground(new GradientDrawable(GradientDrawable.Orientation.TOP_BOTTOM,new int[]{0,0x0806132e,0xcc051838}));
        frame.addView(content,new FrameLayout.LayoutParams(-1,-1));
        TextView title=label(content,displayName(id),25,WHITE,true);title.setSingleLine();title.setEllipsize(TextUtils.TruncateAt.END);
        gap(content,6);label(content,fmt(id)+"   ·   "+Core.action(9,0,0,id),13,0xffeef4ff,false);
        gap(content,17);TextView go=button(content,"进入桌面",WHITE,0xff183359,()->reconnect(id));go.setBackground(box(WHITE,25));
        TextView more=txt("设备管理",13,0xff243651,true);more.setGravity(17);more.setBackground(box(0xf0ffffff,18));tap(more,()->manage(id));
        FrameLayout.LayoutParams lp=new FrameLayout.LayoutParams(dp(90),dp(37),Gravity.END|Gravity.TOP);
        lp.setMargins(0,dp(15),dp(15),0);frame.addView(more,lp);
        String spec=Core.action(15,0,0,id);
        if(!spec.isEmpty()){gap(parent,10);center(parent,spec,13,muted);}
    }
    void newConnection(){
        LinearLayout l=sheet("新建连接");EditText code=field(l,"输入 9 位设备码",false);
        code.setInputType(InputType.TYPE_CLASS_NUMBER);
        gap(l,15);primary(l,"继续连接",()->connect(code.getText().toString()));gap(l,8);
        button(l,"扫码或粘贴邀请",pale,blue,this::scanOptions);
        code.setOnEditorActionListener((v,a,e)->{connect(v.getText().toString());return true;});
    }
    List<String> recentDevices(){
        LinkedHashSet<String> items=new LinkedHashSet<>(history());
        for(String entry:Core.cmd(10).split("\n")){
            String[] cols=entry.split("\t");
            if(cols.length==2&&cols[1].length()>=9)items.add(cols[1].substring(0,9));
        }
        return new ArrayList<>(items);
    }
    void home(){
        page(0,"阿斗远程");
        List<String> recent=recentDevices();
        boolean split=!recent.isEmpty()&&getResources().getConfiguration().screenWidthDp>=720;
        if(split){
            LinearLayout columns=put(body,row(true));columns.setGravity(Gravity.TOP);
            LinearLayout rail=add(columns,row(false),Math.min(282,getResources().getConfiguration().screenWidthDp/3),-2,0);
            gap(columns,20);LinearLayout wide=add(columns,row(false),0,-2,1);
            hero(wide,recent.get(0));body=rail;
        }else if(!recent.isEmpty()){hero(body,recent.get(0));gap(body,15);}
        primary(body,"＋   新建连接",this::newConnection);
        gap(body,15);item(panel(body,0),R.drawable.share,"共享本机",
            listening?"等待协助   ·   "+fmt(own):"协助已关闭，点击开启",this::host);
        gap(body,21);LinearLayout heading=put(body,row(true));
        add(heading,txt("最近连接",17,ink,true),0,-2,1);
        tap(add(heading,txt("全部  ›",14,muted,false),-2,34,0),this::devices);gap(body,9);
        LinearLayout records=panel(body,0);populate(records,true,"");
    }
    List<String> history(){
        String raw=prefs.getString("history","");return raw.isEmpty()?new ArrayList<>():new ArrayList<>(Arrays.asList(raw.split(",")));
    }
    void remember(){
        List<String> list=history();list.remove(target);list.add(0,target);
        prefs.edit().putString("history",TextUtils.join(",",list)).putLong("at"+target,System.currentTimeMillis()).apply();
    }
    String name(String id){return prefs.getString("name"+id,fmt(id));}
    void populate(LinearLayout records,boolean recent,String q){
        records.removeAllViews();int count=0;
        for(String id:recentDevices()){
            if(!id.contains(q)&&!name(id).toLowerCase().contains(q.toLowerCase()))continue;
            long at=prefs.getLong("at"+id,0);
            long minutes=Math.max(0,(System.currentTimeMillis()-at)/60000);
            String when=at==0?"访问过本机":minutes<1?"刚刚":minutes<60?minutes+" 分钟前":
                new java.text.SimpleDateFormat("M 月 d 日 HH:mm",Locale.CHINA).format(new Date(at));
            String sub=(name(id).equals(fmt(id))?"":fmt(id)+" · ")+when;
            LinearLayout row=item(records,R.drawable.screen,name(id),Core.action(9,0,0,id)+" · "+sub,()->detail(id));
            ImageView photo=(ImageView)row.getChildAt(0);photo.setPadding(0,0,0,0);photo.clearColorFilter();photo.setImageDrawable(null);
            loadWall(photo,id);
            ((GradientDrawable)photo.getBackground()).setCornerRadius(dp(12));photo.setClipToOutline(true);
            TextView more=(TextView)row.getChildAt(row.getChildCount()-1);
            more.setText("•••");more.setTextSize(15);more.setGravity(17);more.setMinWidth(dp(42));more.setMinHeight(dp(44));
            more.setContentDescription("管理 "+name(id));tap(more,()->manage(id));
            row.postDelayed(new Runnable(){public void run(){
                if(!row.isAttachedToWindow())return;
                if(visible)((TextView)row.getTag()).setText(Core.action(9,0,0,id)+" · "+sub);
                row.postDelayed(this,5000);
            }},2000);
            if(++count==3&&recent)break;
        }
        if(count==0){
            gap(records,26);ImageView im=add(records,icon(R.drawable.device,blue),-1,36,0);im.setAlpha(.65f);gap(records,12);
            center(records,q.isEmpty()?"还没有连接记录":"没有匹配的设备",15,ink);gap(records,5);
            center(records,q.isEmpty()?"成功连接后，设备会显示在这里":"请尝试其他名称或设备码",12,muted);gap(records,25);
        }
    }
    void devices(){
        page(1,"最近连接");
        gap(body,12);EditText q=field(body,"搜索设备名称或设备码",false);q.setBackground(box(card,14));
        gap(body,12);LinearLayout l=panel(body,0);populate(l,false,"");
        q.addTextChangedListener(new TextWatcher(){
            public void beforeTextChanged(CharSequence s,int a,int b,int c){}
            public void onTextChanged(CharSequence s,int a,int b,int c){populate(l,false,s.toString().replace(" ",""));}
            public void afterTextChanged(Editable s){}
        });
        gap(body,15);button(body,"＋   新建连接",pale,blue,this::newConnection);
    }
    void detail(String id){
        LinearLayout panel=sheet("最近连接");hero(panel,id);
    }
    void manage(String id){
        LinearLayout l=sheet("设备管理");
        label(l,fmt(id),16,muted,true);gap(l,12);EditText alias=field(l,"设备备注",false);alias.setText(prefs.getString("name"+id,""));
        gap(l,19);String mode=Core.action(14,0,0,id);
        label(l,"我访问此设备    "+("2".equals(mode)?"上次允许控制":"1".equals(mode)?"上次仅查看":"暂无记录"),14,ink,false);
        gap(l,14);boolean found=false;
        for(String entry:Core.cmd(10).split("\n")){
            String[] pair=entry.split("\t");if(pair.length!=2||!pair[1].startsWith(id+" "))continue;
            found=true;
            label(l,"此设备访问本机    "+(pair[1].contains("允许控制")?"允许控制":"仅查看"),14,ink,false);
            gap(l,10);button(l,"解除绑定",pale,RED,()->{
                LinearLayout confirm=sheet("解除绑定？");
                label(confirm,name(id)+" 下次访问本机需重新申请。",15,muted,false);
                gap(confirm,18);button(confirm,"确认解绑",RED,WHITE,()->{
                    String r=Core.action(11,0,0,pair[0]);
                    if(r.startsWith("!"))toast(r.substring(1));else{devices();toast("已解除绑定");}
                });
            });
        }
        if(!found)label(l,"此设备访问本机    未绑定",14,ink,false);
        gap(l,20);primary(l,"完成",()->{
            String nick=alias.getText().toString().trim();prefs.edit().putString("name"+id,nick.isEmpty()?null:nick).apply();
            if(state==0)home();else devices();
        });
    }
    void settings(){
        page(2,"设置");item(panel(body,0),R.drawable.phone,"我的手机","设备码   "+fmt(own),null);gap(body,20);
        label(body,"远程体验",17,ink,true);gap(body,10);LinearLayout l=panel(body,0);
        item(l,R.drawable.screen,"连接画质",qualities[quality],this::qualitySheet);
        item(l,R.drawable.key,"播放远端声音",sound?"开启":"关闭",()->{setSound();settings();});
        item(l,R.drawable.full,"手势与全屏","直接触控 · 横屏自动全屏",this::help);
        gap(body,18);l=panel(body,0);
        item(l,R.drawable.setting,"深色模式",night?"开启":"关闭",()->{night=!night;prefs.edit().putBoolean("night",night).apply();palette();settings();});
        item(l,R.drawable.shield,"权限与安全","密码直连与设备绑定",()->{
            LinearLayout x=sheet("权限与安全");label(x,"开启无障碍服务并同意系统录屏后，持有临时密码或已获控制授权的绑定设备可操作本机。键盘输入需要访问窗口内容，仅在本机处理当前普通输入框，跳过密码框。锁屏或断开会停止共享。",15,muted,false);
            gap(x,16);button(x,"管理无障碍服务",pale,blue,()->startActivity(new Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS)));
        });gap(body,22);center(body,"阿斗远程    Android  0.3.0",12,muted);
    }
    void setSound(){sound=!sound;prefs.edit().putBoolean("sound",sound).apply();Core.action(7,sound?1:0,0,"");}
    void qualitySheet(){
        LinearLayout l=sheet("下次连接画质");
        for(int i=0;i<qualities.length;i++){int j=i;button(l,qualities[i]+(i==quality?"   ✓":""),i==quality?pale:card,ink,()->{quality=j;prefs.edit().putInt("quality",j).apply();dismiss();if(state==2)settings();else toast("下次连接生效");});}
    }
    void help(){
        LinearLayout l=sheet("直接触控");
        label(l,"单指轻点定位并单击，按住移动可拖拽。长按为鼠标右键。\n\n双指捏合缩放，放大后双指平移。原始比例下双指上下滑动滚屏。\n\n手机转为横屏自动全屏。轻点右上角工具按钮可展开菜单或断开。\n\n默认直接输入，电脑端按键由远端输入法处理。需要在手机上先编辑时，点“远端输入”切换草稿模式。",15,ink,false);
    }
    void scanOptions(){
        LinearLayout l=sheet("使用完整邀请");
        EditText e=field(l,"粘贴对方的完整邀请",false);gap(l,13);
        primary(l,"继续连接",()->connect(e.getText().toString()));gap(l,12);
        button(l,"扫描邀请二维码",pale,blue,()->{
            dismiss();
            if(checkSelfPermission(android.Manifest.permission.CAMERA)!=PackageManager.PERMISSION_GRANTED)
                requestPermissions(new String[]{android.Manifest.permission.CAMERA},41);
            else camera();
        });
    }
    void camera(){
        LinearLayout l=sheet("扫描邀请二维码");
        TextureView preview=add(l,new TextureView(this),-1,320,0);
        gap(l,16);center(l,"对准阿斗远程共享页的二维码",14,muted);
        scanner=new ScannerUI(this,preview);dialog.setOnDismissListener(d->stopScan());
    }
    void stopScan(){if(scanner!=null){scanner.close();scanner=null;}}
    void reconnect(String id){connect(id,true);}
    void connect(String input){connect(input,false);}
    void connect(String input,boolean quick){
        String v=input.trim().replace(" ","");
        if(!v.matches("[0-9]{9}(/[a-fA-F0-9]{64}/[a-fA-F0-9.,:-]{1,512})?")){toast("请输入 9 位设备码或完整邀请");return;}
        target=v.substring(0,9);if(target.equals(own)){toast("不能连接本机");return;}
        LinearLayout l=sheet("确认连接");item(l,R.drawable.screen,name(target),"设备码   "+fmt(target),null);
        gap(l,12);EditText e=field(l,"选填，留空申请连接",true);gap(l,14);
        Runnable go=()->{
            String pin=e.getText().toString();if(!pin.isEmpty()&&pin.length()!=8){toast("请输入 8 位临时密码");return;}
            pauseListener();
            String result=Core.action(1,quality,0,pin+"|"+v);e.setText("");
            if(result.startsWith("!")){listen();toast(result.substring(1));return;}
            Core.viewer=Integer.parseInt(result);last="";stats="";
            page(4,"连接设备");item(panel(body,0),R.drawable.device,name(target),fmt(target),null);
            gap(body,26);put(body,new ProgressBar(this));gap(body,15);
            status=center(body,"正在连接并核验权限…",15,muted);gap(body,28);
            button(body,"取消连接",pale,blue,()->end("已取消连接"));
        };
        if(quick){go.run();return;}
        label(l,"输入 8 位临时密码可直连，已绑定设备留空即可重连。",13,muted,false);gap(l,12);
        primary(l,"请求远程协助",go);e.setOnEditorActionListener((a,b,c)->{go.run();return true;});
    }
    void host(){
        assistance=true;listen();if(!listening)return;
        dismiss();Core.ui.removeCallbacks(timer);
        page(3,"共享本机");pinShown=false;getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        LinearLayout l=panel(body,20);label(l,"本机邀请",18,ink,true);gap(l,8);
        label(l,"共享后自动回到桌面。临时密码可直连并控制，支持点按和输入，未开启无障碍服务时仅查看。成功后自动绑定，系统录屏仍需确认。",14,muted,false);
        gap(l,20);label(l,"本机设备码",13,muted,false);label(l,fmt(own),29,ink,true);
        gap(l,16);ttl=label(l,"一次性临时密码",13,muted,false);pin=label(l,"••••••••",27,ink,true);gap(l,14);
        LinearLayout buttons=put(l,row(true));
        TextView show=add(buttons,txt("显示密码",15,blue,true),0,44,1);show.setBackground(box(pale,12));show.setGravity(17);
        tap(show,()->{pinShown=!pinShown;show.setText(pinShown?"隐藏密码":"显示密码");updatePin();});
        gap(buttons,12);TextView change=add(buttons,txt("刷新密码",15,blue,true),0,44,1);change.setGravity(17);change.setBackground(box(pale,12));
        tap(change,()->{Core.action(3,1,0,"");updatePin();});
        gap(body,16);item(panel(body,0),R.drawable.scan,"邀请二维码","仅包含设备信息，不含临时密码",()->{
            LinearLayout x=sheet("本机邀请");ImageView qr=add(x,new ImageView(this),-1,236,0);
            qr.setImageBitmap(ScannerUI.qr(invite));gap(x,10);center(x,"请对方使用阿斗远程扫一扫",14,muted);
        });
        gap(body,12);button(body,"选择本机壁纸",pale,blue,()->{
            LinearLayout x=sheet("本机壁纸");label(x,"系统限制读取时，可选择同一张壁纸。授权连接后，对方会在最近连接中看到这张图片。",14,muted,false);
            gap(x,16);primary(x,"选取图片",()->{dismiss();startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("image/*"),66);});
            if(chosenWall().exists()){gap(x,8);button(x,"恢复跟随系统",card,blue,()->{prefs.edit().putBoolean("customWall",false).apply();dismiss();});}
        });
        gap(body,18);notice=center(body,"等待连接 · 尚未共享屏幕",14,muted);
        gap(body,18);button(body,"关闭协助",card,RED,()->{assistance=false;end("协助已关闭");});timer.run();
    }
    void updatePin(){
        if(state!=3)return;String[] p=Core.cmd(3).split("/");if(p.length!=2)return;
        pin.setText(pinShown?p[0]:"••••••••");ttl.setText("一次性临时密码  ·  "+p[1]+" 秒内更新");
    }
    final Runnable timer=new Runnable(){public void run(){
        if(state==3){updatePin();Core.ui.postDelayed(this,5000);}
    }};
    @Override public void onRequestPermissionsResult(int code,String[] p,int[] grant){
        super.onRequestPermissionsResult(code,p,grant);
        if(grant.length==0||grant[0]!=0){
            if(code==42)reject();
            toast(code==41?"可改用设备码连接":"共享需要通知权限，便于随时断开");return;
        }
        if(code==41)camera();if(code==42&&serial!=0)authorize(requested);
    }
    void ask(int n,int preset,String who){
        if(!listening||state>3||serial!=0||!visible){Core.action(4,n,0,"");return;}
        if(state!=3)host();
        serial=n;origin=who;updatePin();
        Core.ui.postDelayed(()->{if(n==serial)reject();},88000);
        if(preset>0){authorize(preset==2&&Touch.active!=null?2:1);return;}
        LinearLayout l=sheet("允许这次远程协助吗？");item(l,R.drawable.device,"请求来源",who,null);
        label(l,"对方可以看到个人信息和通知。同意后自动绑定，下次共享时可按原权限重连。",14,muted,false);
        gap(l,16);button(l,"仅查看",pale,blue,()->authorize(1));
        gap(l,12);primary(l,"允许控制",()->authorize(2));gap(l,10);button(l,"拒绝",card,RED,this::reject);
        dialog.setOnCancelListener(d->reject());
    }
    void reject(){
        if(serial==0)return;
        int id=serial;serial=0;waitingAccess=awaitingCapture=false;dismiss();Core.action(4,id,0,"");updatePin();
        if(notice!=null)notice.setText("已拒绝或请求超时");
    }
    void authorize(int grant){
        requested=grant;dismiss();
        if(Build.VERSION.SDK_INT>=33&&checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS)!=PackageManager.PERMISSION_GRANTED){
            requestPermissions(new String[]{android.Manifest.permission.POST_NOTIFICATIONS},42);return;
        }
        if(!getSystemService(NotificationManager.class).areNotificationsEnabled()){
            reject();toast("请开启通知，以便随时停止共享");
            startActivity(new Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(Settings.EXTRA_APP_PACKAGE,getPackageName()));return;
        }
        if(grant==2&&Touch.active==null){
            LinearLayout l=sheet("允许对方操作手机");
            label(l,"请开启“阿斗远程 · 本次协助操作”无障碍服务。对方可点按、滑动和输入。键盘操作需要访问窗口内容，仅在本机处理当前普通输入框，跳过密码框。可在通知栏随时停止共享。",15,muted,false);
            gap(l,16);primary(l,"前往无障碍设置",()->{dismiss();waitingAccess=true;startActivity(new Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS));});
            gap(l,9);button(l,"改为仅查看",pale,blue,()->authorize(1));dialog.setOnCancelListener(d->reject());return;
        }
        awaitingCapture=true;
        MediaProjectionManager manager=getSystemService(MediaProjectionManager.class);
        Intent i=Build.VERSION.SDK_INT>=34?manager.createScreenCaptureIntent(MediaProjectionConfig.createConfigForDefaultDisplay()):manager.createScreenCaptureIntent();
        startActivityForResult(i,65);
    }
    @Override protected void onActivityResult(int req,int result,Intent data){
        super.onActivityResult(req,result,data);
        if(req==66){
            if(result==RESULT_OK&&data!=null&&data.getData()!=null)walls.execute(()->{
                try{
                    ImageDecoder.Source source=ImageDecoder.createSource(getContentResolver(),data.getData());
                    Bitmap image=ImageDecoder.decodeBitmap(source,(decoder,info,src)->{
                        decoder.setAllocator(ImageDecoder.ALLOCATOR_SOFTWARE);
                        decoder.setTargetSampleSize(Math.max(1,Math.max(info.getSize().getWidth(),info.getSize().getHeight())/1280));
                    });
                    java.nio.ByteBuffer bytes=java.nio.ByteBuffer.allocate(WALL_BYTES);
                    drawWall(new BitmapDrawable(getResources(),image),bytes);image.recycle();
                    java.nio.file.Files.write(chosenWall().toPath(),bytes.array());
                    prefs.edit().putBoolean("customWall",true).apply();Core.ui.post(()->toast("壁纸已保存"));
                }catch(Exception ex){Core.ui.post(()->toast("图片读取失败"));}
            });
            return;
        }
        if(req!=65||serial==0||!awaitingCapture)return;awaitingCapture=false;
        if(result!=RESULT_OK||data==null){reject();return;}
        measureScreen();
        try{startForegroundService(new Intent(this,Share.class).putExtra("serial",serial).putExtra("result",data));}
        catch(Exception ex){reject();toast("系统未允许共享屏幕");}
    }
    void granted(int n){
        if(serial!=n||state!=3||(requested==2&&Touch.active==null)){end("授权已失效");return;}
        serial=0;Touch.clear();Core.control=requested==2;Core.ui.removeCallbacks(timer);
        page(5,"正在共享此手机");getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        shareStatus();
        if(Core.action(4,n,requested,"").startsWith("!"))end("请求已失效");
    }
    void showDesktop(){
        try{
            startActivity(new Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_HOME)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
        }catch(ActivityNotFoundException|SecurityException e){
            toast("请按主屏幕键回到桌面，共享仍在进行");
        }
    }
    void shareStatus(){
        LinearLayout l=panel(body,20);
        item(l,R.drawable.shield,Core.control?"对方可以控制此手机":"对方只能查看屏幕",origin,null);gap(l,10);
        label(l,"共享开始后自动回到桌面。本页受保护，对方看到的是黑屏。可从通知栏停止共享，锁屏也会断开。",15,muted,false);gap(l,18);
        button(l,"回到桌面继续共享",pale,blue,this::showDesktop);gap(l,10);
        if(Core.control){
            button(l,"收回控制，继续共享",pale,blue,()->{Core.control=false;Touch.clear();String r=Core.action(12,0,0,"");if(r.startsWith("!"))toast(r.substring(1));page(5,"正在共享此手机");shareStatus();});
            gap(l,12);
        }
        button(l,"解绑并断开",pale,RED,()->{
            String r=Core.action(11,0,0,"");
            end(r.startsWith("!")?r.substring(1):"已解绑并断开");
        });gap(l,10);
        button(l,"立即断开",RED,WHITE,()->end("已断开连接"));
    }
    void event(int op,int a,int b,int c,int d,String text){
        if(op>=1&&op<=4||op==21||op==23){if(a!=Core.viewer||a==0)return;}
        switch(op){
            // Discard any earlier port retry message once a session opens.
            case 1:last="";openViewer(a,b,c,d==2,text);break;
            case 2:last=text;if(state==4)status.setText(text);break;
            case 3:stats=text;if(statText!=null)statText.setText(text);break;
            case 4:end(last.isEmpty()?"连接已结束":last);break;
            case 5:ask(a,b,text);break;
            case 7:if(state==5)end("对方已断开");break;
            case 8:if(state==3&&notice!=null){notice.setText(text);updatePin();}break;
            case 21:end(text);break;
            case 22:if(state==5)end(text);break;
            case 23:if(remote!=null){remote.ready=true;remember();}break;
        }
    }
    void end(String message){
        if(state<3&&serial==0&&Core.viewer==0){pauseListener();return;}
        if(editor!=null){editor.close();editor=null;}
        if(remote!=null)remote.cancelInput();
        Core.control=false;Touch.clear();Core.viewer=0;Core.surface=null;
        serial=0;waitingAccess=awaitingCapture=false;Core.ui.removeCallbacks(timer);
        Core.cmd(5);listening=false;state=0;remote=null;invite="";pin=null;notice=null;statText=null;
        if(Core.service!=null)Core.service.terminate();
        getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        setRequestedOrientation(returnPortrait?ActivityInfo.SCREEN_ORIENTATION_PORTRAIT:ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED);returnPortrait=false;
        last=message;
        if(!isFinishing()&&!isDestroyed()){if(visible)listen();home();toast(message);}
    }
    void openViewer(int id,int w,int h,boolean grant,String layout){
        returnPortrait=!landscape();dismiss();state=6;if(getPackageName().equals("cn.adou.lab"))getWindow().clearFlags(WindowManager.LayoutParams.FLAG_SECURE);
        FrameLayout frame=new FrameLayout(this);frame.setBackgroundColor(0xff0d1524);
        root=row(false);frame.addView(root,new FrameLayout.LayoutParams(-1,-1));
        head=add(root,row(true),-1,58,0);pad(head,12,3);
        LinearLayout col=add(head,row(false),0,-2,1);
        label(col,name(target),16,WHITE,true);gap(col,3);
        label(col,(grant?"允许控制":"仅查看")+"  ·  "+w+" × "+h,12,0xff78ddc3,false);
        TextView stop=add(head,txt("断开",14,0xffff9197,true),66,40,0);stop.setBackground(box(0xff3e2130,18));stop.setGravity(17);
        tap(stop,()->end("已断开连接"));
        remote=add(root,new RemoteView(this,id,w,h,grant,layout),-1,0,1);
        bar=add(root,row(true),-1,68,0);bar.setBackgroundColor(0xff172539);
        if(grant)tool(R.drawable.key,"键盘",this::keyboard);
        tool(R.drawable.screen,"画质",this::qualitySheet);
        if(remote.screens.length>1)tool(R.drawable.device,"切屏",this::screens);
        tool(R.drawable.full,"横屏全屏",this::rotate);
        tool(R.drawable.more,"更多",this::more);
        compact=txt("工具  ·  断开",12,WHITE,true);compact.setBackground(box(0xc424344b,18));compact.setGravity(17);
        FrameLayout.LayoutParams p=new FrameLayout.LayoutParams(dp(96),dp(38),Gravity.TOP|Gravity.END);p.setMargins(0,dp(8),dp(10),0);
        frame.addView(compact,p);tap(compact,this::more);
        compact.setOnTouchListener(new View.OnTouchListener(){
            float start,initial;
            boolean moved;
            public boolean onTouch(View v,MotionEvent e){
                if(e.getActionMasked()==MotionEvent.ACTION_DOWN){start=e.getRawY();initial=v.getTranslationY();moved=false;}
                if(e.getActionMasked()==MotionEvent.ACTION_MOVE){
                    float delta=e.getRawY()-start;
                    if(Math.abs(delta)>dp(5))moved=true;
                    if(moved)v.setTranslationY(Math.max(0,Math.min(frame.getHeight()-v.getHeight()-dp(18),initial+delta)));
                }
                if(e.getActionMasked()==MotionEvent.ACTION_UP&&!moved)v.performClick();
                return true;
            }
        });
        mount(frame);setRequestedOrientation(ActivityInfo.SCREEN_ORIENTATION_FULL_SENSOR);
        fullscreen(landscape());
        Core.ui.postDelayed(()->{if(Core.viewer==id&&remote!=null&&!remote.ready)Core.send.execute(()->{if(Core.viewer==id)Core.cmd(8);});},2000);
        Core.ui.postDelayed(()->{if(Core.viewer==id&&remote!=null&&!remote.ready)end("等待画面超时，请尝试流畅画质");},15000);
    }
    void tool(int icon,String name,Runnable r){
        LinearLayout x=add(bar,row(false),0,-1,1);x.setGravity(17);
        add(x,icon(icon,WHITE),23,23,0);gap(x,5);center(x,name,12,WHITE);tap(x,r);
    }
    boolean landscape(){return getResources().getConfiguration().orientation==Configuration.ORIENTATION_LANDSCAPE;}
    void fullscreen(boolean flag){
        full=flag;compact.setTranslationY(0);head.setVisibility(flag?8:0);bar.setVisibility(flag||editor!=null?8:0);compact.setVisibility(flag?0:8);chrome(true,flag&&editor==null);
        if(Build.VERSION.SDK_INT>=30){
            WindowInsetsController c=getWindow().getInsetsController();
            if(c!=null){c.setSystemBarsBehavior(WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
                if(flag&&editor==null)c.hide(WindowInsets.Type.systemBars());else c.show(WindowInsets.Type.systemBars());}
        }
    }
    void rotate(){dismiss();fullscreen(true);if(!landscape())setRequestedOrientation(ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE);}
    void screens(){
        LinearLayout l=sheet("选择屏幕");
        for(int i=0;i<remote.screens.length;i++){int j=i;button(l,"屏幕 "+(i+1)+(remote.selected==j?"   ✓":""),card,ink,()->{remote.choose(j);dismiss();});}
    }
    void more(){
        LinearLayout l=sheet("远程工具");
        statText=label(l,stats.isEmpty()?"正在统计连接质量…":stats,13,muted,false);
        if(full){
            gap(l,10);button(l,"断开连接",RED,WHITE,()->end("已断开连接"));
            button(l,"显示工具栏",card,blue,()->{dismiss();fullscreen(false);});
            button(l,"返回竖屏",card,blue,()->{dismiss();fullscreen(false);setRequestedOrientation(ActivityInfo.SCREEN_ORIENTATION_PORTRAIT);});
            if(remote.control)button(l,"远程键盘",card,ink,this::keyboard);
        }
        button(l,"还原画面比例",card,ink,()->{remote.resetZoom();dismiss();});
        button(l,sound?"关闭远端声音":"播放远端声音",card,ink,()->{setSound();dismiss();});
        button(l,"手势指南",card,ink,this::help);
    }
    void keyboard(){
        if(remote==null||!remote.control)return;
        if(!remote.ready){toast("等待远程画面就绪");return;}
        dismiss();
        if(editor==null){
            editor=put(root,new RemoteKeyboard(this,remote));
            fullscreen(full);
        }
        editor.showIme();
    }
    void closeKeyboard(){
        if(editor==null)return;
        editor.close();
        root.removeView(editor);
        editor=null;
        fullscreen(full);
    }
    @Override public void onConfigurationChanged(Configuration cfg){
        super.onConfigurationChanged(cfg);
        int old=Core.size;measureScreen();
        if(state==5&&old!=Core.size){end("共享屏幕方向已改变，请重新授权");return;}
        if(state==0&&dialog==null)home();
        if(state==6&&remote!=null){
            remote.cancelInput();
            if(editor!=null){editor.stopRepeat();editor.arrange();}
            fullscreen(landscape());
            if(!landscape())returnPortrait=true;
        }
    }
    @Override protected void onResume(){
        super.onResume();visible=true;
        if(state<4&&!listening&&assistance){listen();if(state==0)home();}
        if(waitingAccess&&serial!=0){
            waitingAccess=false;
            if(Touch.active==null){reject();toast("未开启操作服务，本次请求已取消");}
            else authorize(2);
        }
    }
    static int virtualKey(int k){
        if(k>=KeyEvent.KEYCODE_A&&k<=KeyEvent.KEYCODE_Z)return 65+k-KeyEvent.KEYCODE_A;
        if(k>=KeyEvent.KEYCODE_0&&k<=KeyEvent.KEYCODE_9)return 48+k-KeyEvent.KEYCODE_0;
        switch(k){
            case KeyEvent.KEYCODE_SHIFT_LEFT:case KeyEvent.KEYCODE_SHIFT_RIGHT:return 16;
            case KeyEvent.KEYCODE_ALT_LEFT:case KeyEvent.KEYCODE_ALT_RIGHT:return 18;
            case KeyEvent.KEYCODE_CTRL_LEFT:case KeyEvent.KEYCODE_CTRL_RIGHT:return 17;
            case KeyEvent.KEYCODE_ENTER:return 13;case KeyEvent.KEYCODE_DEL:return 8;
            case KeyEvent.KEYCODE_TAB:return 9;case KeyEvent.KEYCODE_ESCAPE:return 27;
            case KeyEvent.KEYCODE_DPAD_LEFT:return 37;case KeyEvent.KEYCODE_DPAD_RIGHT:return 39;
            case KeyEvent.KEYCODE_DPAD_UP:return 38;case KeyEvent.KEYCODE_DPAD_DOWN:return 40;
            case KeyEvent.KEYCODE_SPACE:return 32;case KeyEvent.KEYCODE_FORWARD_DEL:return 46;
            case KeyEvent.KEYCODE_PERIOD:return 190;case KeyEvent.KEYCODE_COMMA:return 188;
            default:return 0;
        }
    }
    @Override public boolean dispatchKeyEvent(KeyEvent e){
        if(visible&&hasWindowFocus()&&state==6&&remote!=null&&remote.ready&&remote.control&&editor==null&&dialog==null&&
           e.getDeviceId()>=0&&e.getDevice()!=null&&e.getDevice().getKeyboardType()==InputDevice.KEYBOARD_TYPE_ALPHABETIC&&
           (e.getAction()==KeyEvent.ACTION_DOWN||e.getAction()==KeyEvent.ACTION_UP)){
            int vk=virtualKey(e.getKeyCode());
            if(vk!=0){remote.send(e.getAction()==KeyEvent.ACTION_DOWN?5:6,vk,0);return true;}
        }
        return super.dispatchKeyEvent(e);
    }
    @Override public void onWindowFocusChanged(boolean focus){
        super.onWindowFocusChanged(focus);if(!focus&&remote!=null)remote.send(7,0,0);
    }
    @Override protected void onPause(){visible=false;stopScan();if(editor!=null)editor.stopRepeat();if(remote!=null){remote.cancelInput();remote.send(7,0,0);}super.onPause();}
    @Override protected void onStop(){
        if(state==6||state==4)end("已离开远程会话");
        else if(state<4&&serial==0)pauseListener();
        super.onStop();
    }
    @Override public void onBackPressed(){
        if(editor!=null){closeKeyboard();return;}
        if(state==6&&full){fullscreen(false);return;}
        if(state==3&&serial==0){Core.ui.removeCallbacks(timer);getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);home();return;}
        if(state==6||state==4||state==3||state==5){end("已断开连接");return;}
        if(state!=0)home();else super.onBackPressed();
    }
    @Override protected void onDestroy(){
        assistance=false;dismiss();end("已关闭");if(Core.main==this)Core.main=null;super.onDestroy();
    }
}
