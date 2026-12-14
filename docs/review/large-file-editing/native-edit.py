"""Isolated Xvfb native typing/history/atomic-save checks; never targets the desktop display."""
import os,sys,time,pathlib,subprocess,tempfile,json,hashlib
sys.path.insert(0,'/tmp/drin-engineering-review/x11-tools/root/usr/lib/python3/dist-packages')
from Xlib import display,X,protocol
from PIL import Image
assert os.environ.get('DISPLAY')==':190', 'dedicated test display required'
root=pathlib.Path('/home/et/Desktop/drin');out=pathlib.Path('/tmp/drin-editing-review');base=pathlib.Path(tempfile.mkdtemp(prefix='native-',dir=out));conn=display.Display();xd='/tmp/drin-engineering-review/x11-tools/root/usr/bin/xdotool';xe=os.environ.copy();xe['LD_LIBRARY_PATH']='/tmp/drin-engineering-review/x11-tools/root/usr/lib/x86_64-linux-gnu'
def x(*args):
 r=subprocess.run([xd,*map(str,args)],env=xe,capture_output=True,timeout=5)
 if r.returncode==1 and args[0]=='search':return ''
 if r.returncode:raise RuntimeError((args,r.stderr.decode()))
 return r.stdout.decode().strip()
def wait_bytes(path,expected):
 deadline=time.monotonic()+8
 while time.monotonic()<deadline:
  if path.read_bytes()==expected:return
  time.sleep(.02)
 raise AssertionError('saved bytes do not match expected complete document')
marker='DRIN_TYPED_MARKER';results=[]
cases=[('small',8192,'utf8'),('below-threshold',49151,'utf8'),('above-threshold',49153,'utf8'),('one-mib',1048576,'utf8'),('forty-mib',41943040,'utf8'),('long-line',20971520,'utf8'),('bom-crlf',65536,'bom'),('utf16-crlf',65536,'utf16')]
for name,size,encoding in cases:
 text=('x'*size if name=='long-line' else ('hello world\n'+'padding\n'*(size//8+1))[:size])
 if encoding!='utf8':text=text.replace('\n','\r\n')
 def encode(t):return (b'\xef\xbb\xbf'+t.encode()) if encoding=='bom' else (b'\xff\xfe'+t.encode('utf-16-le')) if encoding=='utf16' else t.encode()
 path=base/(name+'.txt');original=encode(text);path.write_bytes(original)
 env=os.environ.copy();env.pop('WAYLAND_DISPLAY',None)
 for k in list(env):
  if k.startswith('DRIN_'):env.pop(k)
 for k in ['CONFIG','CACHE','DATA','STATE']:env['XDG_'+k+'_HOME']=str(base/name/k)
 log=(base/(name+'.log')).open('w');proc=subprocess.Popen([str(root/'target/release/drin'),'--safe-mode',str(path)],env=env,stdout=log,stderr=log);row={'case':name,'input_bytes':len(original),'input_sha256':hashlib.sha256(original).hexdigest(),'encoding':encoding,'validated_steps':[]}
 try:
  deadline=time.monotonic()+15;wid=None
  while time.monotonic()<deadline and wid is None:
   ids=x('search','--onlyvisible','--pid',proc.pid).split() if time.monotonic()>deadline-14.5 else []
   for raw in ids:
    win=conn.create_resource_object('window',int(raw));pr=win.get_full_property(conn.intern_atom('WM_PROTOCOLS'),X.AnyPropertyType)
    if pr is not None and conn.intern_atom('WM_DELETE_WINDOW') in pr.value:wid=int(raw);break
   time.sleep(.05)
  assert wid is not None
  assert x('getwindowpid',wid)==str(proc.pid)
  time.sleep(1);win=conn.create_resource_object('window',wid);win.set_input_focus(X.RevertToParent,X.CurrentTime);conn.sync()
  x('mousemove','--window',wid,180,220);x('click',1);time.sleep(.1)
  assert conn.get_input_focus().focus.id==wid
  x('key','ctrl+Home');x('type','--clearmodifiers',marker);x('key','ctrl+s');wait_bytes(path,encode(marker+text));row['validated_steps'].append('type/save')
  if name=='one-mib':
   geo=win.get_geometry();pixels=win.get_image(0,0,geo.width,geo.height,X.ZPixmap,0xffffffff);Image.frombytes('RGB',(geo.width,geo.height),pixels.data,'raw','BGRX').save(out/'editable-large.png')
  for keys,expected,step in [('ctrl+z',original,'undo/save'),('ctrl+shift+z',encode(marker+text),'redo/save'),('BackSpace',encode(marker[:-1]+text),'delete/save'),('ctrl+z',encode(marker+text),'undo-delete/save')]:
   assert conn.get_input_focus().focus.id==wid
   x('key',keys);x('key','ctrl+s');wait_bytes(path,expected);row['validated_steps'].append(step)
  delete=conn.intern_atom('WM_DELETE_WINDOW');win.send_event(protocol.event.ClientMessage(window=wid,client_type=conn.intern_atom('WM_PROTOCOLS'),data=(32,[delete,X.CurrentTime,0,0,0])));conn.sync();row['exit']=proc.wait(timeout=15);assert row['exit']==0
 except Exception as e:
  row['error']=str(e)
  if proc.poll() is None:proc.terminate();proc.wait(timeout=10)
 finally:log.close()
 results.append(row);(out/'native-edit.json').write_text(json.dumps({'rows':results,'binary_sha256':hashlib.sha256((root/'target/release/drin').read_bytes()).hexdigest(),'method':'Xvfb :190, XTEST input, real ordinary release and explicit saves; scratch XDG roots; no DRIN_SCRIPT; native IME composition and Wayland unverified'},indent=2)+'\n');print(name,row.get('exit'),row.get('error'),flush=True)
 if row.get('error'):raise RuntimeError(row['error'])
