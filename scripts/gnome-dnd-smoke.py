#!/usr/bin/env python3
"""Verify a moving half-opacity tab preview on a private headless GNOME desktop.

Run with /usr/bin/python3 (PyGObject), gnome-shell and dbus-run-session installed.
No connection is made to the user's compositor. The test enables Looking Glass only inside
its own compositor, inspects its native windows, and saves two screenshots before release.
"""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import runpy

if '--private-session' not in sys.argv:
    with tempfile.TemporaryDirectory(prefix='drin-dnd-bus-') as bus_profile:
        bus_profile = Path(bus_profile)
        bus_runtime = bus_profile / 'runtime'
        bus_runtime.mkdir(mode=0o700)
        env = dict(os.environ, DRIN_DND_PARENT_BUS=os.environ.get('DBUS_SESSION_BUS_ADDRESS', ''),
                   XDG_CONFIG_HOME=str(bus_profile / 'config'), XDG_CACHE_HOME=str(bus_profile / 'cache'),
                   XDG_RUNTIME_DIR=str(bus_runtime))
        raise SystemExit(subprocess.call(['dbus-run-session', '--', sys.executable, __file__, '--private-session'], env=env))
if os.environ.get('DBUS_SESSION_BUS_ADDRESS') == os.environ.get('DRIN_DND_PARENT_BUS'):
    raise RuntimeError('A private D-Bus session is required')

from gi.repository import Gio, GLib, GdkPixbuf

repo = Path(__file__).resolve().parent.parent
binary = os.environ.get('DRIN_TEST_BINARY', str(repo / 'target/release/drin'))
root = Path(os.environ.get('DRIN_DND_RESULTS', tempfile.mkdtemp(prefix='drin-gnome-dnd-results-')))
root.mkdir(parents=True, exist_ok=True)
connection = Gio.bus_get_sync(Gio.BusType.SESSION, None)


def call(path, interface, method, args=None, dest='org.gnome.Mutter.RemoteDesktop'):
    return connection.call_sync(dest, path, interface, method, args, None,
                                Gio.DBusCallFlags.NONE, 10000, None).unpack()


def wait(predicate, message, timeout=12):
    until = time.monotonic() + timeout
    while time.monotonic() < until:
        result = predicate()
        if result:
            return result
        time.sleep(.1)
    raise AssertionError(message)


def evaljs(script):
    ok, value = call('/org/gnome/Shell', 'org.gnome.Shell', 'Eval', GLib.Variant('(s)', (script,)), dest='org.gnome.Shell')
    assert ok, value
    value = json.loads(value)
    return json.loads(value) if isinstance(value, str) else value


with tempfile.TemporaryDirectory(prefix='drin-gnome-dnd-') as temp:
    temp = Path(temp)
    runtime = temp / 'runtime'
    runtime.mkdir(mode=0o700)
    profile = temp / 'profile'
    profile.mkdir()
    env = dict(os.environ, XDG_RUNTIME_DIR=str(runtime), XDG_CONFIG_HOME=str(profile),
               XDG_CACHE_HOME=str(temp / 'cache'), LIBGL_ALWAYS_SOFTWARE='1', WAYLAND_DISPLAY='drin-dnd-test')
    env.pop('DISPLAY', None)
    with (root / 'gnome-compositor.log').open('w') as output:
        compositor = subprocess.Popen(['gnome-shell', '--headless', '--no-x11', '--virtual-monitor', '1800x1000',
                                       '--wayland-display', 'drin-dnd-test'], env=env, stdout=output, stderr=output)
        app = None
        try:
            wait(lambda: (runtime / 'drin-dnd-test').exists(), 'private compositor did not start')
            wait(lambda: call('/org/freedesktop/DBus', 'org.freedesktop.DBus', 'NameHasOwner',
                              GLib.Variant('(s)', ('org.gnome.Shell',)), dest='org.freedesktop.DBus')[0], 'Shell D-Bus missing')
            time.sleep(3)
            session = call('/org/gnome/Mutter/RemoteDesktop', 'org.gnome.Mutter.RemoteDesktop', 'CreateSession')[0]
            call(session, 'org.gnome.Mutter.RemoteDesktop.Session', 'Start')

            def remote(method, signature, args):
                call(session, 'org.gnome.Mutter.RemoteDesktop.Session', method, GLib.Variant(signature, args))
                time.sleep(.2)

            def key(symbol, down):
                call(session, 'org.gnome.Mutter.RemoteDesktop.Session', 'NotifyKeyboardKeysym', GLib.Variant('(ub)', (symbol, down)))
                time.sleep(.05)

            def tap(symbol):
                key(symbol, True)
                key(symbol, False)

            call('/org/gnome/Shell', 'org.freedesktop.DBus.Properties', 'Set',
                 GLib.Variant('(ssv)', ('org.gnome.Shell', 'OverviewActive', GLib.Variant('b', False))), dest='org.gnome.Shell')
            key(65513, True)
            tap(65471)  # Alt+F2, then Looking Glass on this private compositor.
            key(65513, False)
            time.sleep(1)
            for ch in 'lg':
                tap(ord(ch))
            tap(65293)
            time.sleep(1.5)
            for ch in 'global.context.unsafe_mode = true':
                tap(ord(ch))
            tap(65293)
            time.sleep(.5)
            tap(65307)
            time.sleep(.5)
            evaljs('true')
            remote('NotifyPointerMotionRelative', '(dd)', (-5000., -5000.))
            pointer = [0, 0]

            def move(x, y):
                remote('NotifyPointerMotionRelative', '(dd)', (float(x - pointer[0]), float(y - pointer[1])))
                pointer[:] = [x, y]
                time.sleep(.25)

            def button(down):
                remote('NotifyPointerButton', '(ib)', (272, down))
                time.sleep(.25)

            def shot(name, cursor=True):
                call('/org/gnome/Shell/Screenshot', 'org.gnome.Shell.Screenshot', 'Screenshot',
                     GLib.Variant('(bbs)', (cursor, False, str(root / (name + '.png')))), dest='org.gnome.Shell.Screenshot')

            files = [profile / 'alpha.txt', profile / 'beta.txt']
            for file in files:
                file.write_text(file.stem + ' document\n')
            with (root / 'gnome-app.log').open('w') as log:
                app = subprocess.Popen([binary, *map(str, files)], env=dict(env, WAYLAND_DEBUG='client'), stdout=log, stderr=log)

                def windows():
                    return evaljs('JSON.stringify(global.get_window_actors().map(a=>a.meta_window).filter(w=>w.get_pid()==' + str(app.pid) +
                                  ').map(w=>({id:w.get_id(),title:w.get_title(),r:(()=>{let r=w.get_frame_rect();return {x:r.x,y:r.y,width:r.width,height:r.height}})()})))')

                def arrange(identifier, x):
                    evaljs('JSON.stringify(global.get_window_actors().map(a=>a.meta_window).filter(w=>w.get_id()==' + str(identifier) +
                           ').map(w=>{w.move_resize_frame(true,' + str(x) + ',100,850,700);w.activate(global.get_current_time());return true}))')
                    time.sleep(.4)

                original = wait(windows, 'Drin window did not open')[0]
                time.sleep(1)
                arrange(original['id'], 0)
                r = windows()[0]['r']
                shot('gnome-background',False)
                move(r['x'] + 205, r['y'] + 78)  # Includes winit's 28px Wayland title decoration.
                button(True)
                move(r['x'] + 230, r['y'] + 78)
                move(1400, 850)
                assert len(windows()) == 1, 'only the tab proxy may be visible before release'
                verify=runpy.run_path(str(Path(__file__).with_name('dnd-preview-check.py')))['verify_preview']
                def image_pixel(name):
                    image=GdkPixbuf.Pixbuf.new_from_file(str(root/(name+'.png')))
                    data=image.get_pixels();stride=image.get_rowstride();channels=image.get_n_channels()
                    return lambda x,y:tuple(data[y*stride+x*channels:y*stride+x*channels+3])
                tab_colour=image_pixel('gnome-background')(r['x']+300,r['y']+300)
                shot('gnome-held-one')
                before=verify(image_pixel('gnome-held-one'),image_pixel('gnome-background'),(1400,850),tab_colour,(1800,1000))
                move(1100,650)
                shot('gnome-held-two')
                after=verify(image_pixel('gnome-held-two'),image_pixel('gnome-background'),(1100,650),tab_colour,(1800,1000))
                assert len(windows()) == 1
                print('PASS Wayland: only a 50%-opacity tab follows the pointer while held',before,after,flush=True)
                button(False)
                time.sleep(.5)
                assert len(windows()) == 2
                identifiers = {w['id'] for w in windows()}
                for w in windows():
                    arrange(w['id'], 900 if 'beta' in w['title'] else 0)
                r = next(w for w in windows() if 'beta' in w['title'])['r']
                move(r['x'] + 75, r['y'] + 78)
                button(True)
                move(r['x'] + 180, r['y'] + 78)
                move(1400, 850)
                tap(65307)
                button(False)
                time.sleep(.5)
                assert {w['id'] for w in windows()} == identifiers, 'Escape must keep the native windows and document'
                shot('gnome-after-escape')
                wait(lambda: any('beta' in w['title'] and w['r']['height'] == r['height'] for w in windows()),
                     'Escape must restore the original window controls')
                for w in windows():
                    arrange(w['id'], 900 if 'beta' in w['title'] else 0)
                r = next(w for w in windows() if 'beta' in w['title'])['r']
                move(r['x'] + 75, r['y'] + 78)
                button(True)
                move(r['x'] + 180, r['y'] + 78)
                move(300, 178)
                button(False)
                wait(lambda: len(windows()) == 1, 'native merge did not retire the source')
                print('PASS Wayland: tab-only proxy cancellation and cross-window merge', flush=True)
                (root / 'gnome-result.json').write_text(json.dumps(dict(held_before=before, held_after=after, passed=True), indent=2))
        finally:
            if app is not None:
                app.terminate()
                app.wait(timeout=5)
            compositor.terminate()
            compositor.wait(timeout=5)
