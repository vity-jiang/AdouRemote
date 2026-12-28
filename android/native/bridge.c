#include <jni.h>
#include <pthread.h>
#include <stdint.h>
static JavaVM *vm;
static jclass core;
static jmethodID callback;
static pthread_key_t attached;
static void detach(void *p){ (*vm)->DetachCurrentThread(vm); }
JNIEXPORT jint JNICALL JNI_OnLoad(JavaVM *v,void *unused){
    JNIEnv *e;
    vm=v;
    if((*v)->GetEnv(v,(void**)&e,JNI_VERSION_1_6)!=JNI_OK)return JNI_ERR;
    jclass cls=(*e)->FindClass(e,"cn/adou/remote/Core");
    if(!cls)return JNI_ERR;
    core=(*e)->NewGlobalRef(e,cls);
    callback=(*e)->GetStaticMethodID(e,core,"receive","(IIIIILjava/nio/ByteBuffer;Ljava/lang/String;)I");
    if(!callback||pthread_key_create(&attached,detach))return JNI_ERR;
    return JNI_VERSION_1_6;
}
int java_call(int op,int a,int b,int c,int d,void *p,int n,const char *s){
    JNIEnv *e;
    if((*vm)->GetEnv(vm,(void**)&e,JNI_VERSION_1_6)!=JNI_OK){
        if((*vm)->AttachCurrentThread(vm,&e,NULL)!=JNI_OK)return -1;
        pthread_setspecific(attached,vm);
    }
    if((*e)->PushLocalFrame(e,4)!=0)return -1;
    jobject buf=p?(*e)->NewDirectByteBuffer(e,p,n):NULL;
    jstring t=s&&*s?(*e)->NewStringUTF(e,s):NULL;
    int result=(*e)->CallStaticIntMethod(e,core,callback,op,a,b,c,d,buf,t);
    if((*e)->ExceptionCheck(e)){(*e)->ExceptionClear(e);result=-1;}
    (*e)->PopLocalFrame(e,NULL);
    return result;
}
extern char *ad_action(int,int,int,int,const char*);
extern void ad_free(char*);
extern void ad_input(int,int,int,int);
JNIEXPORT jstring JNICALL Java_cn_adou_remote_Core_action(JNIEnv *e,jclass cls,jint op,jint a,jint b,jstring s){
    const char *in=(*e)->GetStringUTFChars(e,s,NULL);
    if(!in)return NULL;
    char *r=ad_action(op,a,b,0,in);
    (*e)->ReleaseStringUTFChars(e,s,in);
    jstring result=(*e)->NewStringUTF(e,r);
    ad_free(r);
    return result;
}
JNIEXPORT void JNICALL Java_cn_adou_remote_Core_input(JNIEnv *e,jclass cls,jint id,jint k,jint x,jint y){ad_input(id,k,x,y);}