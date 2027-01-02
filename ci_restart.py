"""Run only in the disposable Ubuntu CI container under dbus-run-session."""
import os
import signal
import subprocess as sp
import sys
import time
from pathlib import Path

from onevolume import command, cookie, replacement_ready
sys.path.insert(0, 'src/backend/pipewire')
from selective import Graph, snapshot


def wait_for(check, seconds=25):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if app and app.poll() is not None:
            raise RuntimeError(f'Launcher exited {app.returncode}')
        try:
            graph = snapshot()
        except RuntimeError:
            time.sleep(.2)
            continue
        if check(graph):
            return cookie(graph)
        time.sleep(.2)
    raise RuntimeError(f'Timed out waiting for {check.__name__}')


def linked(graph):
    nodes = [o['info']['props'] for o in graph if o['type'].endswith(':Node')
             and o['info']['props'].get('node.name') == 'onevolume-input']
    return len(nodes) == 1 and Graph(graph, nodes[0]['onevolume.instance']).ready


def stop(child):
    if child and child.poll() is None:
        child.terminate()
        child.wait(timeout=6)


if __name__ == '__main__':
    if os.environ.get('XDG_RUNTIME_DIR') != '/tmp/ov-runtime' or not Path('/.dockerenv').exists():
        sys.exit('Requires the isolated CI container.')
    if sys.argv[1:] == ["--portable"]:
        command = Path("squashfs-root/AppRun").resolve()
    app = None
    previous = -1
    try:
        for delay in (0, 1, 12):
            time.sleep(delay)
            pw = sp.Popen(['pipewire'])
            wp = None
            try:
                wait_for(lambda g: cookie(g) not in (None, previous))
                wp = sp.Popen(['wireplumber'])
                sp.run(['pw-cli','create-node','adapter',
                        '{ factory.name=support.null-audio-sink node.name=alsa_output.ci '
                        'media.class=Audio/Sink object.linger=true audio.position=[ FL FR ] }'],
                       check=True, timeout=5)
                current = wait_for(lambda g: replacement_ready(previous, g))
                if app is None:
                    app = sp.Popen([str(command),'--players-only'])
                if wait_for(linked) != current:
                    raise RuntimeError('Unexpected server change')
                print(f'PASS active stereo output on Core {current} after {delay}s outage',flush=True)
                previous = current
                if delay == 12:
                    app.send_signal(signal.SIGINT)
                    if app.wait(timeout=10):
                        raise RuntimeError('Launcher shutdown failed')
            finally:
                stop(wp)
                stop(pw)
    finally:
        stop(app)
