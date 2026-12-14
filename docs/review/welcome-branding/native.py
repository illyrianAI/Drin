import os,sys,time,pathlib,subprocess,tempfile,json
sys.path.insert(0,'/tmp/drin-engineering-review/x11-tools/root/usr/lib/python3/dist-packages')
from Xlib import X,display,protocol
from PIL import Image
root=pathlib.Path('/home/et/Desktop/drin');out=pathlib.Path('/tmp/drin-logo-checks');base=pathlib.Path(tempfile.mkdtemp(prefix='native-welcome-',dir=out));env=os.environ.copy();env['DISPLAY']=':191';env.pop('WAYLAND_DISPLAY',None)
for k in list(env):
 if k.startswith('DRIN_'):env.pop(k)
for k in ['CONFIG','CACHE','DATA','STATE']:env['XDG_'+k+'_HOME']=str(base/k)
cfg=base/'CONFIG/drin';cfg.mkdir(parents=True);(cfg/'settings.json').write_text(json.dumps({'font_size':14.0}))
server=subprocess.Popen(['/tmp/drin-typing-tools/root/usr/bin/Xvfb',':191','-screen','0','2560x1440x24','-nolisten','tcp','-ac'],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL);proc=None
try:
 time.sleep(.5);conn=display.Display(':191');xenv=env.copy();xenv['LD_LIBRARY_PATH']='/tmp/drin-engineering-review/x11-tools/root/usr/lib/x86_64-linux-gnu';xd='/tmp/drin-engineering-review/x11-tools/root/usr/bin/xdotool'
 def x(*args):
  p=subprocess.run([xd,*map(str,args)],env=xenv,capture_output=True,timeout=5)
  if p.returncode==1 and args[0]=='search':return ''
  if p.returncode:raise RuntimeError(p.stderr.decode())
  return p.stdout.decode().strip()
 log=(base/'stderr.log').open('w');proc=subprocess.Popen([str(root/'target/release/drin'),'--safe-mode'],env=env,stdout=log,stderr=log);wid=None;deadline=time.monotonic()+15
 while wid is None and time.monotonic()<deadline:
  for raw in x('search','--onlyvisible','--pid',proc.pid).split():
   w=conn.create_resource_object('window',int(raw));pr=w.get_full_property(conn.intern_atom('WM_PROTOCOLS'),X.AnyPropertyType)
   if pr is not None and conn.intern_atom('WM_DELETE_WINDOW') in pr.value:wid=int(raw);break
  time.sleep(.05)
 assert wid is not None and x('getwindowpid',wid)==str(proc.pid)
 w=conn.create_resource_object('window',wid);x('windowsize',wid,1900,900);w.set_input_focus(X.RevertToParent,X.CurrentTime);conn.sync();time.sleep(1)
 def capture(name):
  time.sleep(.25);geo=w.get_geometry();pixels=w.get_image(0,0,geo.width,geo.height,X.ZPixmap,0xffffffff);Image.frombytes('RGB',(geo.width,geo.height),pixels.data,'raw','BGRX').save(out/(name+'.png'))
 def key(keys):
  assert conn.get_input_focus().focus.id==wid
  x('key',keys);time.sleep(.1)
 capture('native-welcome-start');key('ctrl+w');capture('native-welcome-protected');x('mousemove','--window',wid,80,50);x('click',2);capture('native-welcome-middle-click');key('ctrl+n');key('ctrl+w');capture('native-welcome-after-close');key('ctrl+n');key('ctrl+f');x('type','zoom_probe');capture('native-find-default')
 for _ in range(8):key('ctrl+plus')
 capture('native-find-enlarged')
 for _ in range(8):key('ctrl+minus')
 capture('native-find-restored')
 key('ctrl+w');capture('native-welcome-after-find-close')
 w.send_event(protocol.event.ClientMessage(window=wid,client_type=conn.intern_atom('WM_PROTOCOLS'),data=(32,[conn.intern_atom('WM_DELETE_WINDOW'),X.CurrentTime,0,0,0])));conn.sync();code=proc.wait(timeout=15);assert code==0
 (out/'native.json').write_text(json.dumps({'exit':code,'backend':'isolated Xvfb X11, real ordinary release, XTEST keyboard','steps':['startup Welcome','Ctrl+W on sole Welcome','middle-click sole Welcome','Ctrl+N then Ctrl+W','Ctrl+N then Ctrl+F','eight Ctrl+Plus','eight Ctrl+Minus','Ctrl+W to Welcome'],'viewport':[1900,900],'user_documents_used':False,'config_root':str(cfg)},indent=2)+'\n')
finally:
 if proc is not None and proc.poll() is None:proc.terminate();proc.wait(timeout=10)
 server.terminate();server.wait(timeout=10)
