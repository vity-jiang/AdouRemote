package cn.adou.remote;
import android.graphics.*;
import android.view.*;
import android.hardware.*;
import java.util.*;
import com.google.zxing.*;
import com.google.zxing.common.*;
import com.google.zxing.qrcode.*;

@SuppressWarnings("deprecation")
final class ScannerUI implements TextureView.SurfaceTextureListener {
    private android.hardware.Camera camera;
    private final Main main;
    private boolean busy;
    ScannerUI(Main m,TextureView v){main=m;v.setSurfaceTextureListener(this);if(v.isAvailable())onSurfaceTextureAvailable(v.getSurfaceTexture(),v.getWidth(),v.getHeight());}
    static Bitmap qr(String invitation){
        try{
            BitMatrix bits=new QRCodeWriter().encode(invitation,BarcodeFormat.QR_CODE,600,600);
            Bitmap b=Bitmap.createBitmap(600,600,Bitmap.Config.ARGB_8888);
            int[] row=new int[600];
            for(int y=0;y<600;y++){for(int x=0;x<600;x++)row[x]=bits.get(x,y)?Color.BLACK:Color.WHITE;b.setPixels(row,0,600,0,y,600,1);}
            return b;
        }catch(Exception ex){return null;}
    }
    public void onSurfaceTextureAvailable(SurfaceTexture t,int w,int h){
        try{
            camera=android.hardware.Camera.open();
            android.hardware.Camera.Parameters p=camera.getParameters();
            if(p.getSupportedFocusModes().contains("continuous-picture"))p.setFocusMode("continuous-picture");
            p.setPreviewFormat(ImageFormat.NV21);camera.setParameters(p);
            camera.setDisplayOrientation(main.landscape()?0:90);camera.setPreviewTexture(t);
            android.hardware.Camera.Size s=camera.getParameters().getPreviewSize();
            camera.setPreviewCallback((data,cam)->{
                if(busy||data==null)return;busy=true;
                Core.send.execute(()->{
                    String result=null;
                    try{
                        LuminanceSource src=new PlanarYUVLuminanceSource(data,s.width,s.height,0,0,s.width,s.height,false);
                        result=new QRCodeReader().decode(new BinaryBitmap(new HybridBinarizer(src))).getText();
                    }catch(Exception ignore){}
                    final String code=result;
                    Core.ui.post(()->{busy=false;if(code!=null&&camera==cam){close();main.dismiss();main.connect(code);}});
                });
            });camera.startPreview();
        }catch(Exception e){close();main.toast("无法打开摄像头，请输入设备码");}
    }
    public void onSurfaceTextureSizeChanged(SurfaceTexture t,int w,int h){}
    public void onSurfaceTextureUpdated(SurfaceTexture t){}
    public boolean onSurfaceTextureDestroyed(SurfaceTexture t){close();return true;}
    void close(){if(camera!=null){camera.setPreviewCallback(null);camera.release();camera=null;}}
}