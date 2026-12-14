#!/usr/bin/env python3
"""Real Wayland fallback + external-file DND. Requires Sway, wtype, grim, Gtk4 and the pointer example.
All windows, compositor state and documents use private temporary directories.
"""
import json
import shutil
import os
from pathlib import Path
import subprocess
import tempfile
import time
import runpy

def tool(name):
    found = shutil.which(name)
    if not found: raise RuntimeError(f'{name} is required on PATH')
    return found

repo = Path(__file__).resolve().parent.parent
pointer_binary = os.environ.get('DRIN_TEST_POINTER', str(repo/'target/debug/examples/wayland-pointer'))
binary = os.environ.get('DRIN_TEST_BINARY', str(repo/'target/release/drin'))
root = Path(os.environ.get('DRIN_DND_RESULTS', tempfile.mkdtemp(prefix='drin-dnd-results-')))
root.mkdir(parents=True,exist_ok=True)

def wait_for(predicate, message):
    until = time.monotonic() + 10
    while time.monotonic() < until:
        result = predicate()
        if result:
            return result
        time.sleep(0.1)
    raise AssertionError(message)

with tempfile.TemporaryDirectory(prefix='drin-dnd-wayland-') as temp:
    temp = Path(temp)
    runtime = temp / 'runtime'
    runtime.mkdir(mode=0o700)
    config = temp / 'profile'
    config.mkdir()
    sway_config = temp / 'sway.conf'
    sway_config.write_text('output HEADLESS-1 mode 1800x1000\nseat seat0 fallback true\ndefault_border pixel 1\nfor_window [app_id="drin"] floating enable\n')
    env = dict(os.environ, XDG_RUNTIME_DIR=str(runtime), XDG_CONFIG_HOME=str(config),
               WLR_BACKENDS='headless',
               WLR_RENDERER='pixman', WLR_LIBINPUT_NO_DEVICES='1')
    env.pop('DISPLAY', None)
    env.pop('WAYLAND_DISPLAY', None)
    with (root / 'wayland-compositor.log').open('w') as output:
        compositor = subprocess.Popen([tool('sway'), '--unsupported-gpu', '-c', str(sway_config)], env=env, stdout=output, stderr=output)
        app = None
        try:
            socket = wait_for(lambda: next(runtime.glob('sway-ipc*.sock'), None), 'compositor did not start')
            display = wait_for(lambda: next((p for p in runtime.glob('wayland-*') if not p.name.endswith('.lock')), None), 'Wayland display missing')
            env.update(SWAYSOCK=str(socket), WAYLAND_DISPLAY=display.name)
            def msg(command):
                result = json.loads(subprocess.check_output([tool('swaymsg'), '-r', command], env=env))
                assert all(item.get('success') for item in result), result
            def windows():
                tree = json.loads(subprocess.check_output([tool('swaymsg'), '-r', '-t', 'get_tree'], env=env))
                result = []
                def walk(node):
                    if node.get('app_id') == 'drin':
                        result.append(node)
                    for child in node.get('nodes', []) + node.get('floating_nodes', []):
                        walk(child)
                walk(tree)
                return result
            def shortcut(key, shift=False):
                args = ['-s', '300', '-M', 'ctrl']
                if shift:
                    args += ['-M', 'shift']
                args += ['-s', '100', '-k', key, '-s', '100']
                if shift:
                    args += ['-m', 'shift']
                args += ['-m', 'ctrl', '-s', '150']
                subprocess.run([tool('wtype'), *args], env=env, check=True)
            pointer = subprocess.Popen([pointer_binary], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
            assert pointer.stdout.readline().strip() == 'ready'
            def point(command):
                pointer.stdin.write(command+'\n'); pointer.stdin.flush()
                assert pointer.stdout.readline().strip() == 'ok'
                time.sleep(0.15)
            files = [config / 'alpha.txt', config / 'beta.txt']
            for file in files: file.write_text('saved document\n')
            with (root / 'wayland-app.log').open('w') as log:
                app = subprocess.Popen([binary, *map(str, files)], env=env, stdout=log, stderr=log)
                original = wait_for(windows, 'editor did not open')[0]['id']
                msg(f'[con_id={original}] resize set width 850 px height 700 px')
                msg(f'[con_id={original}] move absolute position 0 px 0 px')
                time.sleep(1)
                n = windows()[0]; ox=n['rect']['x']+n['window_rect']['x']; oy=n['rect']['y']+n['window_rect']['y']
                # Drag the active second tab, past the activity rail and the first tab.
                point(f'move {ox+205} {oy+50}'); point('press')
                point(f'move {ox+230} {oy+50}')
                point('move 1500 850'); time.sleep(0.6)
                assert len(windows()) == 1, 'fallback created real window before release'
                verify = runpy.run_path(str(Path(__file__).with_name('dnd-preview-check.py')))['verify_preview']
                def pixels(include_cursor):
                    ppm=subprocess.check_output([tool('grim'), *(['-c'] if include_cursor else []), '-t','ppm','-'],env=env)
                    magic,dimensions,maximum,data=ppm.split(b'\n',3)
                    assert (magic,dimensions,maximum)==(b'P6',b'1800 1000',b'255')
                    return lambda x,y:tuple(data[(y*1800+x)*3:(y*1800+x)*3+3])
                background=pixels(False)
                tab_colour=background(ox+300,oy+300)
                one=verify(pixels(True),background,(1500,850),tab_colour,(1800,1000))
                point('move 1200 750'); time.sleep(0.6)
                subprocess.run([tool('grim'), '-c', str(root/'second-held.png')], env=env, check=True)
                two=verify(pixels(True),background,(1200,750),tab_colour,(1800,1000))
                assert pixels(True)(1503,853)==background(1503,853), 'preview must leave its old position'
                (root/'tab-preview-pixels.json').write_text(json.dumps([one,two],indent=2))
                subprocess.run([tool('grim'), '-c', str(root/'wayland-held.png')], env=env, check=True)
                point('release')
                wait_for(lambda: len(windows()) == 2, 'fallback did not detach on release')
                for n in windows():
                    msg(f"[con_id={n['id']}] resize set width 850 px height 700 px")
                    msg(f"[con_id={n['id']}] move absolute position {900 if 'beta' in n['name'] else 0} px 0 px")
                time.sleep(0.5)
                beta = next(n for n in windows() if 'beta' in n['name'])
                ox=beta['rect']['x']+beta['window_rect']['x']; oy=beta['rect']['y']+beta['window_rect']['y']
                point(f'move {ox+75} {oy+50}'); point('press'); point(f'move {ox+180} {oy+50}'); point('move 1500 850')
                subprocess.run([tool('wtype'), '-s','300','-k','Escape','-s','200'], env=env, check=True)
                point('release'); time.sleep(0.5)
                assert {n['id'] for n in windows()} == {original,beta['id']}, 'Escape must preserve the original native windows'
                point(f'move {ox+75} {oy+50}'); point('press'); point(f'move {ox+180} {oy+50}'); point('move 300 50'); point('release')
                wait_for(lambda: len(windows()) == 1, 'native fallback drop did not merge windows')
                source_payload = config/'uri-list'
                new_files=[config/'drop ë.txt',config/'drop2.txt']
                for file in new_files: file.write_text('new dropped text')
                source_payload.write_text('\n'.join(file.as_uri() for file in [files[1],*new_files]))
                source = subprocess.Popen(['/usr/bin/python3',str(Path(__file__).with_name('dnd-file-source.py')),str(source_payload)],env=dict(env,GSK_RENDERER='cairo'),stdout=log,stderr=log)
                time.sleep(1)
                msg('[app_id="org.drin.DndFixture"] floating enable')
                msg('[app_id="org.drin.DndFixture"] resize set width 300 px height 200 px')
                msg('[app_id="org.drin.DndFixture"] move absolute position 1100 px 700 px')
                def file_drag():
                    point('move 1200 750');point('press');point('move 1250 750');point('move 300 120');point('release');time.sleep(0.8)
                file_drag()
                session=config/'drin/session.json'
                wait_for(lambda: session.exists() and all(str(f) in session.read_text() for f in new_files),'dropped files were not opened in the target')
                source_payload.write_text('https://remote.example/notes.txt')
                file_drag()
                assert all(str(f) in session.read_text() for f in new_files)
                assert 'remote.example' not in session.read_text()
                print('PASS Wayland external file drop: multiple files, Unicode, deduplication, remote URI rejected',flush=True)
                source.terminate();source.wait(timeout=5)
                print('PASS Wayland fallback: tab-only 50%-opacity native cursor while held, detach on release, Escape and merge', flush=True)
                pointer.terminate(); pointer.wait(timeout=5)
        finally:
            if app is not None:
                app.terminate()
                app.wait(timeout=5)
            compositor.terminate()
            compositor.wait(timeout=5)
