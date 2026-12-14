import os, pathlib, subprocess, time, json, tempfile, hashlib, sys
sys.path.insert(0, "/tmp/drin-engineering-review/x11-tools/root/usr/lib/python3/dist-packages")
from Xlib import display, protocol, X
root=pathlib.Path('/home/et/Desktop/drin'); out=pathlib.Path('/tmp/drin-engineering-review')
base=pathlib.Path(tempfile.mkdtemp(prefix='native-probes-',dir=out))
small=base/'small.txt'; small.write_text('hello κόσμος\r\n'*300)
large=base/'large.txt'; large.write_bytes(b'alpha beta gamma\n'*2500000)
long=base/'long.txt'; long.write_bytes(b'x'*(20*1024*1024))
inputs={p.name:{'bytes':p.stat().st_size,'sha256':hashlib.sha256(p.read_bytes()).hexdigest()} for p in [small,large,long]}
xroot=out/'x11-tools/root'; xdo=str(xroot/'usr/bin/xdotool')
xe=os.environ.copy(); xe['LD_LIBRARY_PATH']=str(xroot/'usr/lib/x86_64-linux-gnu')
def x(*args):return subprocess.run([xdo,*map(str,args)],env=xe,stdout=subprocess.PIPE,stderr=subprocess.PIPE,timeout=3)
discovery=display.Display()
protocols_atom=discovery.intern_atom('WM_PROTOCOLS');delete_atom=discovery.intern_atom('WM_DELETE_WINDOW')
def client_windows(pid):
 found=x('search','--onlyvisible','--pid',pid)
 result=[]
 for wid in dict.fromkeys(found.stdout.decode().split()):
  try:
   prop=discovery.create_resource_object('window',int(wid)).get_full_property(protocols_atom,X.AnyPropertyType)
   if prop is not None and delete_atom in prop.value:result.append(wid)
  except Exception:pass
 return result
def usage(pid):
 text=pathlib.Path(f'/proc/{pid}/stat').read_text().rsplit(')',1)[1].split(); ticks=int(text[11])+int(text[12])
 rss=next(int(line.split()[1])*1024 for line in pathlib.Path(f'/proc/{pid}/status').read_text().splitlines() if line.startswith('VmRSS:'))
 return ticks,rss
rows=[]
for case in ['empty','large']:
 for run in range(10):
  runroot=base/f'{case}-{run}'; cfg=runroot/'config/drin';cfg.mkdir(parents=True)
  (cfg/'settings.json').write_text(json.dumps({'word_wrap':False,'enabled_builtins':['drin.json']}))
  env=os.environ.copy()
  for key in list(env):
   if key.startswith('DRIN_'):env.pop(key)
  env.pop('WAYLAND_DISPLAY',None);env['WINIT_UNIX_BACKEND']='x11'
  for name,folder in [('XDG_CONFIG_HOME','config'),('XDG_CACHE_HOME','cache'),('XDG_DATA_HOME','data'),('XDG_STATE_HOME','state')]:env[name]=str(runroot/folder)
  expected_windows=1;args=[str(root/'target/review-before-clear/drin') if run%2==0 else str(root/'target/release/drin')]
  if case!='extension-enabled':args+=['--safe-mode']
  else:
   install=subprocess.run([str(root/'target/release/extkit'),'install',str(out/'matrix-base64.dpx')],env=env,capture_output=True)
   if install.returncode:raise RuntimeError(install.stderr.decode())
  if case in ['small','large','long-line','background-large','extension-enabled']:
   args+=[str({'small':small,'large':large,'long-line':long,'extension-enabled':large,'background-large':large}[case])]
  if case in ['lazy-session','multi-window']:
   windows=[{'files':list(map(str,[small,large,long])),'active':0,'size':[900,650]}]
   if case=='multi-window':windows=[{'files':[str(p)],'active':0,'size':[900,650]} for p in [small,large,long]];expected_windows=3
   (cfg/'session.json').write_text(json.dumps({'windows':windows}))
  log=(runroot/'stderr.log').open('w');start=time.perf_counter();proc=subprocess.Popen(args,env=env,stdout=log,stderr=log)
  row={'phase':'before' if run%2==0 else 'after','loadavg_before':pathlib.Path('/proc/loadavg').read_text().strip(),'case':case,'run':run,'pid':proc.pid,'backend':'X11 via Xwayland','expected_windows':expected_windows}
  try:
   deadline=start+20;ids=[]
   while time.perf_counter()<deadline and proc.poll() is None:
    ids=client_windows(proc.pid)
    if len(ids)>=expected_windows:break
    time.sleep(.01)
   row['mapped_windows']=len(ids);row['window_map_ms']=(time.perf_counter()-start)*1000
   if len(ids)!=expected_windows:raise RuntimeError('expected mapped windows unavailable')
   for wid in ids:
    if x('getwindowpid',wid).stdout.decode().strip()!=str(proc.pid):raise RuntimeError('window ownership mismatch')
   row['geometry']=x('getwindowgeometry','--shell',ids[0]).stdout.decode()
   if case=='background-large':
    for wid in ids:x('windowminimize',wid)
   time.sleep(3)
   row['active_window_is_probe']=x('getactivewindow').stdout.decode().strip() in ids
   before,_=usage(proc.pid);t0=time.perf_counter();rss=[]
   while time.perf_counter()-t0<5:
    _,resident=usage(proc.pid);rss.append(resident);time.sleep(.1)
   after,_=usage(proc.pid);elapsed=time.perf_counter()-t0
   row['process_peak_rss_bytes']=next(int(line.split()[1])*1024 for line in pathlib.Path(f'/proc/{proc.pid}/status').read_text().splitlines() if line.startswith('VmHWM:'))
   row.update(cpu_one_core_percent=(after-before)/os.sysconf('SC_CLK_TCK')/elapsed*100,cpu_total_percent=(after-before)/os.sysconf('SC_CLK_TCK')/elapsed*100/os.cpu_count(),rss_min_bytes=min(rss),rss_max_bytes=max(rss),sample_seconds=elapsed)
   if run==0 and case in ['empty','large','extension-enabled']:
    try:
     from PIL import Image
     client=discovery.create_resource_object('window',int(ids[0]));geo=client.get_geometry()
     pixels=client.get_image(0,0,geo.width,geo.height,X.ZPixmap,0xffffffff)
     screenshot=out/('native-'+case+'.png')
     Image.frombytes('RGB',(geo.width,geo.height),pixels.data,'raw','BGRX').save(screenshot)
     row['screenshot']=str(screenshot)
    except Exception as error:row['screenshot_error']=str(error)
   row['smaps_rollup']=pathlib.Path(f'/proc/{proc.pid}/smaps_rollup').read_text()
   # Send WM_DELETE_WINDOW only to verified probe windows; never change global focus.
   close=time.perf_counter()
   connection=display.Display()
   protocols=connection.intern_atom('WM_PROTOCOLS');delete=connection.intern_atom('WM_DELETE_WINDOW')
   for wid in reversed(ids):
    window=connection.create_resource_object('window',int(wid))
    window.send_event(protocol.event.ClientMessage(window=int(wid),client_type=protocols,data=(32,[delete,X.CurrentTime,0,0,0])))
   connection.sync()
   time.sleep(.3)
   if proc.poll() is None:
    try:
     from PIL import Image
     window=connection.create_resource_object('window',int(ids[0]));geo=window.get_geometry()
     pixels=window.get_image(0,0,geo.width,geo.height,X.ZPixmap,0xffffffff)
     Image.frombytes('RGB',(geo.width,geo.height),pixels.data,'raw','BGRX').save(out/'native-shutdown-debug.png')
    except Exception:pass
   connection.close()
   row['exit']=proc.wait(timeout=15);row['close_to_exit_ms']=(time.perf_counter()-close)*1000
   row['session_saved']=(cfg/'session.json').is_file()
   row['loadavg_after']=pathlib.Path('/proc/loadavg').read_text().strip()
  except Exception as error:
   row['probe_error']=str(error)
   if proc.poll() is None:proc.terminate();proc.wait(timeout=10)
  finally:log.close()
  rows.append(row);(out/'native-clear-paired-ssd.json').write_text(json.dumps({'inputs':inputs,'rows':rows,'method':'5 alternating before/after process pairs per case; OS window map, not first paint; 3 s settle then 5 s /proc sample; X11 via Xwayland; no DRIN_SCRIPT; current build only'},indent=2)+'\n')
  print(case,run,'exit',row.get('exit'),'error',row.get('probe_error'),flush=True)
  if row.get('probe_error'):raise RuntimeError(row['probe_error'])
result=json.loads((out/'native-clear-paired-ssd.json').read_text())
result['inputs_unchanged']=all(hashlib.sha256((base/name).read_bytes()).hexdigest()==info['sha256'] for name,info in inputs.items())
result['cache_note']='Fresh processes; filesystem caches were not cleared.'
result['build']={'binary_sha256':hashlib.sha256((root/'target/release/drin').read_bytes()).hexdigest(),'lockfile_sha256':hashlib.sha256((root/'Cargo.lock').read_bytes()).hexdigest(),'profile':'ordinary release; opt-level=s, lto=true, codegen-units=1, strip=true; softrender/editor-core/formats/workspace opt-level=3; dev-tools disabled','logical_cpus':os.cpu_count(),'clock_ticks_per_second':os.sysconf('SC_CLK_TCK'),'harness_sha256':hashlib.sha256(pathlib.Path(__file__).read_bytes()).hexdigest()}
(out/'native-clear-paired-ssd.json').write_text(json.dumps(result,indent=2)+'\n')
assert result['inputs_unchanged']
print('NATIVE PROBES FINISHED',base,flush=True)
