package cn.adou.remote;

import android.app.*;
import android.content.*;
import android.hardware.display.*;
import android.media.*;
import android.media.projection.*;
import android.os.*;
import android.view.Surface;
import java.nio.ByteBuffer;

public final class Share extends Service {
    volatile MediaProjection projection;
    private VirtualDisplay display;
    private Surface sink;
    private MediaCodec encoder;
    private byte[] config;
    private final MediaCodec.BufferInfo info=new MediaCodec.BufferInfo();
    private boolean stopping, firstFrame=true;
    private final BroadcastReceiver lock=new BroadcastReceiver(){
        public void onReceive(Context context,Intent intent){terminate();}
    };
    public IBinder onBind(Intent i){return null;}
    @Override public void onCreate(){
        super.onCreate();
        registerReceiver(lock,new IntentFilter(Intent.ACTION_SCREEN_OFF));
        NotificationManager manager=getSystemService(NotificationManager.class);
        manager.createNotificationChannel(new NotificationChannel("share","屏幕共享",NotificationManager.IMPORTANCE_DEFAULT));
    }
    @Override public int onStartCommand(Intent intent,int flags,int startId){
        if(intent==null||"stop".equals(intent.getAction())){terminate();return START_NOT_STICKY;}
        int serial=intent.getIntExtra("serial",0);
        Main m=Core.main;
        if(m==null||m.serial!=serial||serial==0||projection!=null){terminate();return START_NOT_STICKY;}
        try{
            PendingIntent close=PendingIntent.getService(this,1,new Intent(this,Share.class).setAction("stop"),PendingIntent.FLAG_IMMUTABLE);
            PendingIntent show=PendingIntent.getActivity(this,2,new Intent(this,Main.class),PendingIntent.FLAG_IMMUTABLE);
            startForeground(741,new Notification.Builder(this,"share").setSmallIcon(android.R.drawable.ic_menu_view)
                .setContentTitle("阿斗远程正在共享屏幕").setContentText("点击查看权限或停止共享")
                .setContentIntent(show).setOngoing(true).addAction(new Notification.Action.Builder(null,"立即断开",close).build()).build());
            Intent data=intent.getParcelableExtra("result");
            projection=getSystemService(MediaProjectionManager.class).getMediaProjection(Activity.RESULT_OK,data);
            projection.registerCallback(new MediaProjection.Callback(){
                @Override public void onStop(){terminate();}
                @Override public void onCapturedContentResize(int w,int h){
                    int size=Core.size;
                    if(Math.abs((double)w/h-(double)(size>>16)/(size&65535))>0.035)terminate();
                }
            },Core.ui);
            Core.service=this;
            m.granted(serial);
        }catch(Exception e){terminate();}
        return START_NOT_STICKY;
    }
    void terminate(){
        if(stopping)return;
        stopping=true;Core.control=false;
        if(Core.service==this)Core.service=null;
        if(projection!=null){projection.stop();projection=null;}
        if(Core.main!=null)Core.main.end("已停止共享");
        else Core.cmd(5);
        stopForeground(STOP_FOREGROUND_REMOVE);
        stopSelf();
    }
    @Override public void onDestroy(){
        if(!stopping)terminate();
        unregisterReceiver(lock);
        releaseEncoder();
        if(display!=null){display.release();display=null;}
        super.onDestroy();
    }
    synchronized int encode(int w,int h,int fps,int rate)throws Exception{
        if(projection==null)return -1;
        releaseEncoder();
        MediaFormat fmt=MediaFormat.createVideoFormat("video/avc",w,h);
        fmt.setInteger(MediaFormat.KEY_COLOR_FORMAT,MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface);
        fmt.setInteger(MediaFormat.KEY_BIT_RATE,rate);
        fmt.setInteger(MediaFormat.KEY_FRAME_RATE,fps);
        fmt.setInteger(MediaFormat.KEY_I_FRAME_INTERVAL,2);
        fmt.setLong(MediaFormat.KEY_REPEAT_PREVIOUS_FRAME_AFTER,250000);
        if(Build.VERSION.SDK_INT>=29){fmt.setFloat("max-fps",fps);fmt.setInteger("max-bframes",0);}
        try{
            encoder=MediaCodec.createEncoderByType("video/avc");
            encoder.configure(fmt,null,null,MediaCodec.CONFIGURE_FLAG_ENCODE);
            sink=encoder.createInputSurface();encoder.start();
            int dpi=getResources().getDisplayMetrics().densityDpi;
            if(display==null)display=projection.createVirtualDisplay("Adou",w,h,dpi,
                DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR,sink,null,null);
            else{display.resize(w,h,dpi);display.setSurface(sink);}
            return display==null?-1:1;
        }catch(Exception ex){releaseEncoder();throw ex;}
    }
    synchronized int frame(ByteBuffer out){
        if(encoder==null||projection==null)return -1;
        int i=encoder.dequeueOutputBuffer(info,12000);
        if(i<0)return 0;
        try{
            ByteBuffer src=encoder.getOutputBuffer(i);
            if((info.flags&MediaCodec.BUFFER_FLAG_CODEC_CONFIG)!=0){
                config=new byte[src.remaining()];src.get(config);return 0;
            }
            if((info.flags&MediaCodec.BUFFER_FLAG_KEY_FRAME)!=0&&config!=null)out.put(config);
            out.put(src);
            if(firstFrame && info.size>0){
                firstFrame=false;
                Core.ui.post(()->{
                    Main m=Core.main;
                    if(Core.service==this && projection!=null && m!=null && m.state==5 && m.visible)
                        m.showDesktop();
                });
            }
            return out.position();
        }finally{encoder.releaseOutputBuffer(i,false);}
    }
    synchronized int adjust(int op,int a){
        if(encoder==null)return 0;
        Bundle v=new Bundle();
        if(op==15)v.putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME,0);
        else v.putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE,a);
        encoder.setParameters(v);return 1;
    }
    synchronized void releaseEncoder(){
        if(display!=null)try{display.setSurface(null);}catch(Exception ignored){}
        if(encoder!=null){encoder.release();encoder=null;}
        if(sink!=null){sink.release();sink=null;}
        config=null;
    }
}
