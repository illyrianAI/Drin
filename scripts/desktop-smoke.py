#!/usr/bin/env python3
"""Run Drin's desktop shell on an isolated profile and record footprint samples."""

import argparse
from contextlib import contextmanager
import ctypes
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time


SOURCE = '{"items":[2,1],"name":"café"}'
READY = 'drin first frame presented'


def wait_for(process, log, predicate, reason):
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        if predicate():
            return
        if process.poll() is not None:
            break
        time.sleep(0.025)
    raise RuntimeError(f'{reason}\n{log.read_text(encoding="utf-8", errors="replace")}')


def rss_bytes(process):
    if sys.platform != 'win32':
        value = subprocess.check_output(['ps', '-o', 'rss=', '-p', str(process.pid)], text=True)
        return int(value.strip()) * 1024

    class Counters(ctypes.Structure):
        _fields_ = [('size', ctypes.c_uint32), ('page_faults', ctypes.c_uint32)] + [
            (key, ctypes.c_size_t) for key in ('peak_working_set', 'working_set', 'peak_paged',
                                               'paged', 'peak_nonpaged', 'nonpaged', 'pagefile', 'peak_pagefile')
        ]

    query = ctypes.WinDLL('psapi', use_last_error=True).GetProcessMemoryInfo
    query.argtypes = (ctypes.c_void_p, ctypes.POINTER(Counters), ctypes.c_uint32)
    query.restype = ctypes.c_int
    counters = Counters()
    counters.size = ctypes.sizeof(counters)
    if not query(int(process._handle), ctypes.byref(counters), counters.size):
        raise ctypes.WinError(ctypes.get_last_error())
    return counters.working_set


@contextmanager
def launch(binary, root, name, document=None, commands=None):
    env = dict(os.environ, DRIN_DEV_CONFIG_HOME=str(root), DRIN_DEV_READY='1')
    for variable in ('DRIN_SCRIPT', 'DRIN_SCREENSHOT', 'DRIN_EXTENSION_DEV'):
        env.pop(variable, None)
    if commands:
        env['DRIN_SCRIPT'] = commands
    log = root / f'{name}.log'
    with log.open('wb') as stream:
        argv = [str(binary)] + ([str(document)] if document else [])
        process = subprocess.Popen(argv, env=env, stdout=stream, stderr=stream)
        try:
            yield process, log
        finally:
            if process.poll() is None:
                process.kill()
            process.wait(timeout=10)


def smoke(binary, release, input_log, root):
    app = root / 'drin'
    app.mkdir()
    (app / 'settings.json').write_text(
        json.dumps({'version': 1, 'language': 'en', 'show_resource_usage': False, 'enabled_builtins': ['drin.json']}),
        encoding='utf-8',
    )
    document = root / 'café.json'
    document.write_bytes(SOURCE.encode('utf-8'))

    started = time.monotonic()
    with launch(binary, root, 'idle', document) as (process, log):
        wait_for(process, log, lambda: READY in log.read_text(encoding='utf-8', errors='replace'), 'first frame')
        first_frame_ms = (time.monotonic() - started) * 1000
        time.sleep(2)
        idle_rss = rss_bytes(process)
    assert document.read_bytes() == SOURCE.encode('utf-8')

    with launch(binary, root, 'save', document, 'format,save') as (process, log):
        if process.wait(timeout=30) != 0:
            raise RuntimeError(log.read_text(encoding='utf-8', errors='replace'))
    formatted = document.read_bytes()
    assert formatted != SOURCE.encode('utf-8') and json.loads(formatted) == json.loads(SOURCE)
    document.write_bytes(SOURCE.encode('utf-8'))

    with launch(binary, root, 'crash', document, 'format,wait,wait,wait,wait') as (process, log):
        def records():
            return (app / 'recovery').glob('run-*/*.rnr')

        wait_for(process, log, lambda: any(formatted in p.read_bytes() for p in records()), 'recovery journal')
    assert document.read_bytes() == SOURCE.encode('utf-8')
    # Exercise the journal recovery without a concurrent session-file open taking focus.
    (app / 'session.json').unlink(missing_ok=True)
    with launch(binary, root, 'restore', commands='wrap,wait,wait,wait,wait') as (process, log):
        def restored():
            return re.search(r'active="Untitled \d+" dirty=true', log.read_text(encoding='utf-8', errors='replace'))
        wait_for(process, log, restored, 'restored dirty document')
    assert document.read_bytes() == SOURCE.encode('utf-8')

    timings = {
        size: {'median_us': int(median), 'p95_us': int(p95)}
        for size, median, p95 in re.findall(
            r'editor_input bytes=(\d+) median_us=(\d+) p95_us=(\d+)', input_log.read_text(encoding='utf-8', errors='replace')
        )
    }
    assert timings.keys() == {'1024', '1048576'}, timings
    return {
        'platform': sys.platform,
        'release_bytes': release.stat().st_size,
        'first_frame_ms_dev_build': round(first_frame_ms, 2),
        'idle_rss_bytes_dev_build': idle_rss,
        'headless_editor_input': timings,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--release', type=Path, required=True)
    parser.add_argument('--input-log', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix='drin-desktop-') as temp:
        result = smoke(args.binary.resolve(), args.release, args.input_log, Path(temp))
    text = json.dumps(result, indent=2)
    args.output.write_text(text + '\n', encoding='utf-8')
    print(text)


if __name__ == '__main__':
    main()
