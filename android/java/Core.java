package cn.adou.remote;
import android.os.*;
import android.view.*;
import android.media.*;
import android.content.*;
import java.nio.*;
import java.util.concurrent.*;

final class Core {
    static { System.loadLibrary("adou"); }
    static native String action(int op,int a,int b,String value);
    static native void input(int id,int kind,int x,int y);
    static String cmd(int n){return action(n,0,0,"");}
    static final Handler ui=new Handler(Looper.getMainLooper());
    static final ExecutorService send=Executors.newSingleThreadExecutor();
    static volatile Main main;
    static volatile int size,viewer;
    static volatile boolean control;
    static volatile Surface surface;
    static volatile Share service;
    static volatile Decoder decoder;
    static Sound audio;
    static void event(int op,int a,int b,int c,int d,String text){
        ui.post(()->{Main m=main;if(m!=null)m.event(op,a,b,c,d,text==null?"":text);});
    }
    static int receive(int op,int a,int b,int c,int d,ByteBuffer data,String text){
        try{
            Share s=service;
            switch(op){
                case 24:return main==null?0:main.writeWallpaper(data);
                case 6:return s!=null&&s.projection!=null?1:0;
                case 7:control=false; event(op,a,b,c,d,text);return 1;
                case 9:return size;
                case 10:if(control)Touch.accept(a,b,c);return 1;
                case 11:return s!=null?s.encode(a,b,c,d):-1;
                case 12:{
                    for(int i=0;i<500 && viewer==a && surface==null;i++)Thread.sleep(10);
                    Surface out=surface;
                    if(viewer!=a||out==null||!out.isValid())return -1;
                    Decoder next=new Decoder(a,b,c,out);
                    synchronized(Core.class){
                        if(viewer!=a){next.close();return -1;}
                        decoder=next;
                    }
                    return 1;
                }
                case 13:return s==null?-1:s.frame(data);
                case 14:{
                    Decoder v=decoder;
                    return v!=null&&v.id==a&&viewer==a?v.feed(data):0;
                }
                case 15:case 16:return s==null?0:s.adjust(op,a);
                case 17:
                    if(a==0){if(s!=null)s.releaseEncoder();}
                    else finishDecoder(a);
                    return 1;
                case 20:play(a,data);return 1;
                default:event(op,a,b,c,d,text);return 1;
            }
        }catch(Exception e){
            if(op==12||op==14)event(21,a,0,0,0,"视频解码失败，请尝试流畅画质");
            if(op==11||op==13)event(22,0,0,0,0,"屏幕编码失败，请重新共享");
            return -1;
        }
    }
    static synchronized void finishDecoder(int id){
        if(decoder!=null&&decoder.id==id){decoder.close();decoder=null;}
        if(audio!=null&&audio.id==id){audio.close();audio=null;}
    }
    static synchronized void play(int id,ByteBuffer data){
        if(viewer!=id)return;
        try{
            if(audio==null)audio=new Sound(id);
            if(audio.id==id)audio.feed(data);
        }catch(Exception ignored){if(audio!=null)audio.close();audio=null;}
    }
    static class Decoder {
        final int id;
        MediaCodec codec;
        volatile boolean running=true;
        boolean sentConfig;
        long lastRequest;
        Decoder(int id,int w,int h,Surface out)throws Exception{
            this.id=id;
            for(int pass=0;pass<2;pass++){
                try{
                    codec=MediaCodec.createDecoderByType("video/avc");
                    MediaFormat f=MediaFormat.createVideoFormat("video/avc",w,h);
                    f.setInteger(MediaFormat.KEY_MAX_INPUT_SIZE,Math.max(1<<20,w*h));
                    if(pass==0&&Build.VERSION.SDK_INT>=30&&codec.getCodecInfo().getCapabilitiesForType("video/avc").isFeatureSupported("low-latency"))
                        f.setInteger("low-latency",1);
                    codec.configure(f,out,null,0);codec.start();break;
                }catch(Exception ex){if(codec!=null)codec.release();if(pass!=0)throw ex;}
            }
            new Thread(this::drain,"Adou-Surface").start();
        }
        void drain(){
            MediaCodec.BufferInfo info=new MediaCodec.BufferInfo();
            try{
                while(running){
                    int i=codec.dequeueOutputBuffer(info,25000);
                    if(i>=0){
                        codec.releaseOutputBuffer(i,true);
                        if(!sentConfig){sentConfig=true;event(23,id,0,0,0,"");}
                    }
                }
            }catch(Exception e){if(running)event(21,id,0,0,0,"解码器不可用");}
        }
        int feed(ByteBuffer packet){
            int i=codec.dequeueInputBuffer(9000);
            if(i<0){
                long now=SystemClock.elapsedRealtime();
                if(now-lastRequest>500){lastRequest=now;send.execute(()->{if(viewer==id)cmd(8);});}
                return 0;
            }
            ByteBuffer dst=codec.getInputBuffer(i);dst.clear();
            int len=packet.remaining();
            if(len>dst.remaining())throw new IllegalArgumentException();
            dst.put(packet);
            codec.queueInputBuffer(i,0,len,System.nanoTime()/1000,0);
            return 1;
        }
        void close(){running=false;codec.release();}
    }
    static class Sound{
        final int id;
        MediaCodec codec;
        AudioTrack track;
        MediaCodec.BufferInfo info=new MediaCodec.BufferInfo();
        Sound(int id)throws Exception{
            this.id=id;
            MediaFormat fmt=MediaFormat.createAudioFormat("audio/opus",48000,2);
            fmt.setByteBuffer("csd-0",ByteBuffer.wrap(new byte[]{79,112,117,115,72,101,97,100,1,2,0,0,(byte)128,(byte)187,0,0,0,0,0}));
            fmt.setByteBuffer("csd-1",ByteBuffer.allocate(8));fmt.setByteBuffer("csd-2",ByteBuffer.allocate(8));
            codec=MediaCodec.createDecoderByType("audio/opus");
            try{
                codec.configure(fmt,null,null,0);codec.start();
                track=new AudioTrack.Builder().setAudioFormat(new AudioFormat.Builder().setSampleRate(48000)
                    .setChannelMask(AudioFormat.CHANNEL_OUT_STEREO).setEncoding(AudioFormat.ENCODING_PCM_16BIT).build())
                    .setPerformanceMode(AudioTrack.PERFORMANCE_MODE_LOW_LATENCY).setBufferSizeInBytes(Math.max(15360,AudioTrack.getMinBufferSize(48000,12,2))).build();
                track.play();
            }catch(Exception e){close();throw e;}
        }
        void feed(ByteBuffer data){
            int i=codec.dequeueInputBuffer(1000);
            if(i>=0){
                int len=data.remaining();
                codec.getInputBuffer(i).put(data);
                codec.queueInputBuffer(i,0,len,System.nanoTime()/1000,0);
            }
            while((i=codec.dequeueOutputBuffer(info,0))>=0){
                track.write(codec.getOutputBuffer(i),info.size,AudioTrack.WRITE_NON_BLOCKING);
                codec.releaseOutputBuffer(i,false);
            }
        }
        void close(){if(track!=null)track.release();codec.release();}
    }
}