"""Run from android/ against a disposable, local-only AVD with the lab APK."""
import os,sys,subprocess as sp,time,re,xml.etree.ElementTree as ET
from pathlib import Path
adb=str(Path(os.environ['LOCALAPPDATA'])/'Android/Sdk/platform-tools/adb.exe')
def run(*args):
    r=sp.run([adb,'-s','emulator-5580',*map(str,args)],stdout=sp.PIPE,stderr=sp.PIPE,timeout=15)
    assert not r.returncode,'adb command failed'
    return r.stdout.decode('utf8','ignore')
def shell(*args):return run('shell',*args)
def dump():
    for _ in range(3):
        xml=run('exec-out','uiautomator','dump','/dev/tty')
        if '</hierarchy>' in xml:
            return list(ET.fromstring(xml.split('</hierarchy>')[0]+'</hierarchy>').iter('node'))
        time.sleep(.25)
    raise Exception('No UI')
def find(nodes,t):
    for v in nodes:
        if t in (v.get('text'),v.get('content-desc')) or t==v.get('class'):return v
    raise Exception('Missing '+t+' in '+str([v.get('text') for v in nodes if re.fullmatch('[一-龟 ·？]+',v.get('text',''))]))
def tap(node):
    a,b,c,d=map(int,re.findall('[0-9]+',node.get('bounds')))
    shell('input','tap',(a+c)//2,(b+d)//2)
    time.sleep(.22)
def start():
    pkg='cn.adou.remote' if sys.argv[1] in ('rotate','keyboard','readonly') else 'cn.adou.lab'
    shell('am','force-stop',pkg)
    shell('settings','put','system','accelerometer_rotation',0)
    shell('settings','put','system','user_rotation',0)
    shell('am','start','-W','-n',pkg+'/cn.adou.remote.Main')
    time.sleep(.6)
    assert any(x.get('package')==pkg for x in dump())
def keyboard(nodes,proc):
    """AOSP LatinIME, 720 x 1440 at 300 dpi. Verify packets, not just UI state."""
    tap(find(nodes,'键盘'))
    time.sleep(.8)
    keys=dump()
    tap(find(keys,'远端输入'))
    time.sleep(.6)
    keys=dump()
    # Local draft backspace must not send a remote delete.
    shell('input','text','abcd')
    shell('input','tap',670,1174)
    time.sleep(.3)
    tap(find(keys,'发送'))
    time.sleep(.4)
    shell('input','tap',670,1174)
    shell('input','keyevent',67)
    shell('input','keyevent',112)
    for k in ['退格','Delete','←','→','全选']:tap(find(keys,k))
    # Rotate with the keyboard open. The IME action should send the two letters once.
    run('emu','sensor','set','acceleration','9.77631:0:0.812349')
    time.sleep(1.4)
    keys=dump()
    find(keys,'工具  ·  断开')
    shell('input','text','xy')
    shell('input','tap',1250,680)
    time.sleep(.4)
    shell('input','tap',1250,598)
    a,b,c,d=map(int,re.findall('[0-9]+',find(keys,'退格').get('bounds')))
    x,y=(a+c)//2,(b+d)//2
    shell('input','swipe',x,y,x,y,950)
    tap(find(keys,'收起'))
    run('emu','sensor','set','acceleration','0:9.77631:0.812349')
    time.sleep(1.4)
    tap(find(dump(),'断开'))
    events=proc.communicate(timeout=6)[0].splitlines()
    def press(k):return [f'KeyDown {k} 0',f'KeyUp {k} 0']
    expected=['connected']+['Text']*3
    for key in [8,8,46,8,46,37,39]:expected+=press(key)
    expected+=['KeyDown 17 0']+press(65)+['KeyUp 17 0']+['Text']*2+press(8)
    assert events[:len(expected)]==expected,events
    tail=events[len(expected):]
    assert 2<=len(tail)//2<=12 and tail==press(8)*(len(tail)//2),tail
    print('draft, IME, hardware, shortcuts, rotation and balanced repeat OK',len(tail)//2)

def viewer(kind):
    # Free the default local listener before adb reserves the test port.
    tap(find(dump(),'共享本机'))
    tap(find(dump(),'关闭协助'))
    run('reverse','tcp:46371','tcp:46551')
    watch=kind in ('readonly','watch')
    proc=sp.Popen(['tests/peer/target/debug/peer.exe','watch' if watch else kind,'tests/fixture/test.h264'],stdout=sp.PIPE,text=True)
    try:
        invite=proc.stdout.readline().strip()
        pin=proc.stdout.readline().strip()
        assert len(pin)==8
        tap(find(dump(),'扫码或粘贴邀请'))
        tap(find(dump(),'android.widget.EditText'))
        shell('input','text',invite)
        tap(find(dump(),'继续连接'))
        tap(find(dump(),'android.widget.EditText'))
        shell('input','text',pin)
        tap(find(dump(),'请求远程协助'))
        time.sleep(1.8)
        nodes=dump()
        r=find(nodes,'远程画面')
        print('portrait',r.get('bounds'),flush=True)
        if kind=="directkeys":
            tap(find(nodes,"键盘"))
            time.sleep(.9)
            find(dump(),"远端输入")
            shell("input","text","abc")
            time.sleep(.4)
            tap(find(dump(),"收起"))
            time.sleep(.4)
            tap(find(dump(),"断开"))
            events=proc.communicate(timeout=8)[0].splitlines()
            expected=[f"Key{k} {vk} 0" for vk in [65,66,67] for k in ["Down","Up"]]
            assert [e for e in events if e.startswith("Key")]==expected
            assert "Text" not in events
            print("Direct remote keyboard: down/up pairs without duplicate text")
            return
        if kind=='keyboard':return keyboard(nodes,proc)
        if watch:
            assert not any(n.get('text')=='键盘' for n in nodes)
            shell('input','keyevent',67)
        tap(r)
        shell('input','tap',230,210)
        if kind=='rotate':run('emu','sensor','set','acceleration','9.77631:0:0.812349')
        else:tap(find(nodes,'横屏全屏'))
        time.sleep(.85)
        land=dump()
        find(land,'工具  ·  断开')
        assert find(land,'远程画面') is not None
        # The Android accessibility tree may exclude the hidden 90 px navigation bar.
        # Use the actual center of this 1440x720 immersive display.
        shell('input','tap',720,360)
        shell('input','swipe',720,360,720,360,800)
        shell('input','swipe',520,250,905,440,350)
        print('landscape ok',flush=True)
        if kind=='rotate':
            run('emu','sensor','set','acceleration','0:9.77631:0.812349')
            time.sleep(1.5)
        else:shell('input','keyevent','BACK')
        time.sleep(.4)
        tap(find(dump(),'断开'))
        out=proc.communicate(timeout=6)[0]
        print('input packet count', len(out.splitlines())-1, 'first moves',re.findall(r'Move (\d+) (\d+)',out)[:3])
        assert 'connected' in out
        if watch:assert out.strip()=='connected',out
        else:
            assert out.count('Press 0')==3 and out.count('Release 0')==3
            assert out.count('Press 1')==1 and out.count('Release 1')==1
            positions=re.findall('Move (\\d+) (\\d+)',out)
            assert len(positions)>5 and int(positions[-1][0])>41000
            for x,y in positions[:3]:
                assert abs(int(x)-32768)<500 and abs(int(y)-32768)<500
        home=dump()
        find(home,'设备壁纸')
        find(home,'进入桌面')
        tap(find(home,'设备管理'))
        details=dump()
        find(details,'完成')
        assert not any('桌面预览' in n.get('text','') for n in details)
        print('wallpaper, entry and per-device management ok')
    finally:
        if proc.poll() is None:proc.terminate()
        run('reverse','--remove','tcp:46371')
        if kind in ('rotate','keyboard'):run('emu','sensor','set','acceleration','0:9.77631:0.812349')
def host(kind):
    run('forward','tcp:46550','tcp:46371')
    tap(find(dump(),'共享本机'))
    tap(find(dump(),'显示密码'))
    nodes=dump()
    code=next(x.get('text').replace(' ','') for x in nodes if re.fullmatch(r'\d{3} \d{3} \d{3}',x.get('text')))
    pin=next(x.get('text') for x in nodes if re.fullmatch(r'\d{8}',x.get('text')))
    proc=sp.Popen(['tests/peer/target/debug/peer.exe','receive'],stdin=sp.PIPE,stdout=sp.PIPE,text=True)
    try:
        if kind in ('deny','share'):pin='REQUEST1'
        proc.stdin.write(code+'\n'+pin+'\n');proc.stdin.flush()
        time.sleep(.8)
        if kind!='password':tap(find(dump(),'拒绝' if kind=='deny' else '仅查看'))
        if kind!='deny':
            time.sleep(.8)
            nodes=dump()
            btn=next((v for v in nodes if v.get('resource-id')=='android:id/button1' and v.get('package')=='com.android.systemui'),None)
            assert btn is not None,'No AVD projection consent'
            tap(btn)
        out=proc.communicate(timeout=15)[0];print(out)
        assert ('grant=0' in out if kind=='deny' else 'grant=1' in out and 'video ok' in out)
    finally:
        if proc.poll() is None:proc.terminate()
        run('forward','--remove','tcp:46550')
def host_typing(control):
    run('forward','tcp:46550','tcp:46371')
    proc=sp.Popen(['tests/peer/target/debug/peer.exe','typing'],stdin=sp.PIPE,stdout=sp.PIPE,text=True)
    def send(action):
        proc.stdin.write(action+'\n');proc.stdin.flush()
        assert proc.stdout.readline().strip()=='sent'
        time.sleep(.6)
    try:
        tap(find(dump(),'共享本机'))
        code=next(x.get('text').replace(' ','') for x in dump() if re.fullmatch(r'\d{3} \d{3} \d{3}',x.get('text')))
        proc.stdin.write(code+'\nREQUEST1\n');proc.stdin.flush()
        time.sleep(.8)
        tap(find(dump(),'允许控制' if control else '仅查看'))
        time.sleep(.8)
        tap(next(v for v in dump() if v.get('resource-id')=='android:id/button1' and v.get('package')=='com.android.systemui'))
        assert proc.stdout.readline().strip()==('grant=2' if control else 'grant=1')
        assert proc.stdout.readline().startswith('size=')
        assert proc.stdout.readline().strip()=='IDR ok'
        assert proc.stdout.readline().strip()=='video ok'
        time.sleep(.8)
        assert any(v.get('package')=='com.android.launcher3' for v in dump())
        print('home ok',flush=True)
        shell('am','start','-W','-S','-n','test.adou.editor/.Fields')
        tap(find(dump(),'plain'))
        send('sample')
        assert find(dump(),'plain').get('text')==('a中😀b' if control else '')
        print('typing ok' if control else 'read only ok',flush=True)
        if control:
            send('edit')
            assert find(dump(),'plain').get('text')=='a中'
            send('replace')
            assert find(dump(),'plain').get('text')=='Z'
            tap(find(dump(),'protected'))
            send('sample')
            p=find(dump(),'protected')
            assert p.get('focused')=='true' and p.get('password')=='true' and not p.get('text')
            print('editing and protected field ok',flush=True)
    finally:
        if proc.poll() is None:proc.terminate()
        run('forward','--remove','tcp:46550')
def binding():
    run('forward','tcp:46550','tcp:46371')
    proc=sp.Popen(['tests/peer/target/debug/peer.exe','binding'],stdin=sp.PIPE,stdout=sp.PIPE,text=True)
    try:
        for i in range(3):
            # No tap on the host card. Incoming requests must reach the home screen.
            nodes=dump()
            label=next(x.get('text') for x in nodes if x.get('text').startswith('等待协助'))
            code=re.sub(r'\D','',label)
            assert len(code)==9
            proc.stdin.write(code+'\nREQUEST1\n');proc.stdin.flush()
            time.sleep(1)
            if i==2:
                tap(find(dump(),'拒绝'))
                assert 'grant=0' in proc.communicate(timeout=8)[0]
                print('revoked peer requires fresh consent')
                return
            if i==0:tap(find(dump(),'仅查看'))
            time.sleep(.8)
            btn=next(v for v in dump() if v.get('resource-id')=='android:id/button1' and v.get('package')=='com.android.systemui')
            tap(btn)
            assert proc.stdout.readline().strip()=='grant=1'
            assert proc.stdout.readline().startswith('size=')
            assert proc.stdout.readline().strip()=='IDR ok'
            assert proc.stdout.readline().strip()=='video ok'
            print('manual watch' if i==0 else 'bound watch',flush=True)
            shell('am','start','-W','-n','cn.adou.lab/cn.adou.remote.Main')
            if i==1:
                tap(find(dump(),'解绑并断开'))
                assert proc.stdout.readline().strip()=='revoked'
            time.sleep(1)
    finally:
        if proc.poll() is None:proc.terminate()
        run('forward','--remove','tcp:46550')
if __name__=='__main__':
    if sys.argv[1] in ('typing','viewonly'):
        assert run('emu','avd','name').splitlines()[0]=='adou30'
        service='cn.adou.lab/cn.adou.remote.Touch'
        previous=shell('settings','get','secure','enabled_accessibility_services').strip()
        assert previous in ('null','',service)
        try:
            shell('settings','put','secure','enabled_accessibility_services','null')
            time.sleep(.6)
            start()
            shell('settings','put','secure','enabled_accessibility_services',service)
            time.sleep(1)
            host_typing(sys.argv[1]=='typing')
        finally:
            shell('settings','put','secure','enabled_accessibility_services',previous or 'null')
        sys.exit(0)
    start()
    if sys.argv[1]=='binding':binding()
    elif sys.argv[1] in ('deny','share','password'):host(sys.argv[1])
    else:viewer(sys.argv[1])
