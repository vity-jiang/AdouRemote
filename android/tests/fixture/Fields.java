package test.adou.editor;
import android.app.Activity;
import android.os.Bundle;
import android.text.InputType;
import android.widget.*;

public class Fields extends Activity {
    @Override public void onCreate(Bundle state){
        super.onCreate(state);
        LinearLayout l=new LinearLayout(this);
        l.setOrientation(LinearLayout.VERTICAL);
        for(boolean password:new boolean[]{false,true}){
            EditText field=new EditText(this);
            field.setInputType(InputType.TYPE_CLASS_TEXT |
                (password?InputType.TYPE_TEXT_VARIATION_PASSWORD:InputType.TYPE_TEXT_FLAG_MULTI_LINE));
            field.setContentDescription(password?"protected":"plain");
            l.addView(field,-1,160);
        }
        setContentView(l);
    }
}
