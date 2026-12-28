"""Exercise the standard Win32 Edit control privately, without global keyboard input."""
import ctypes as C
from ctypes import wintypes as W


u=C.WinDLL('user32',use_last_error=True)
def api(name,result,*args):
    fn=getattr(u,name)
    fn.argtypes=args
    fn.restype=result
    return fn

create=api('CreateWindowExW',W.HWND,W.DWORD,W.LPCWSTR,W.LPCWSTR,W.DWORD,
           C.c_int,C.c_int,C.c_int,C.c_int,W.HWND,W.HMENU,W.HINSTANCE,W.LPVOID)
destroy=api('DestroyWindow',W.BOOL,W.HWND)
post=api('PostMessageW',W.BOOL,W.HWND,W.UINT,W.WPARAM,W.LPARAM)
send=api('SendMessageW',W.LPARAM,W.HWND,W.UINT,W.WPARAM,W.LPARAM)
peek=api('PeekMessageW',W.BOOL,C.POINTER(W.MSG),W.HWND,W.UINT,W.UINT,W.UINT)
translate=api('TranslateMessage',W.BOOL,C.POINTER(W.MSG))
dispatch=api('DispatchMessageW',W.LPARAM,C.POINTER(W.MSG))
read=api('GetWindowTextW',C.c_int,W.HWND,W.LPWSTR,C.c_int)
scan=api('MapVirtualKeyW',W.UINT,W.UINT,W.UINT)
def check():
    # Window is created by this process and never shown or given desktop focus.
    edit=create(0,'EDIT','',0,0,0,300,100,None,None,None,None)
    assert edit
    def key(vk):
        flags=(scan(vk,0)<<16)|1
        assert post(edit,0x100,vk,flags)
        assert post(edit,0x101,vk,flags|0xc0000000)
        msg=W.MSG()
        while peek(C.byref(msg),edit,0,0,1):
            translate(C.byref(msg))
            dispatch(C.byref(msg))
    def value():
        out=C.create_unicode_buffer(64)
        read(edit,out,len(out))
        return out.value
    try:
        for ch in 'a中文b':send(edit,0x102,ord(ch),1)
        assert value()=='a中文b'
        key(8)
        assert value()=='a中文'
        key(8)
        assert value()=='a中'
        key(37)
        key(46)
        assert value()=='a'
        send(edit,0xb1,0,-1)
        key(8)
        assert value()==''
        print('Win32 EDIT: backspace, Chinese, forward delete and selection passed')
    finally:destroy(edit)
if __name__=='__main__':check()
