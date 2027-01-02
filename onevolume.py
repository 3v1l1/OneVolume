#!/usr/bin/env python3
"""OneVolume 1.0.1 installer, launcher, report and uninstaller."""
import argparse, collections, fcntl, hashlib, json, os, re, shutil, subprocess, sys, tempfile, time
from pathlib import Path
home=Path.home()
data=Path(os.environ.get('XDG_DATA_HOME') or home/'.local/share')
state=Path(os.environ.get('XDG_STATE_HOME') or home/'.local/state')/'onevolume-beta'
base=home/'.local/lib/onevolume-beta'
launch=base/'onevolume.py'
binary=base/'onevolume'
shortcut=data/'applications/onevolume-beta.desktop'
command=home/'.local/bin/onevolume-beta'
manifest=base/'installed.json'
files=[binary,launch,shortcut,command]
runtime=['pw-dump','pw-metadata','wpctl','python3']

def check_tools(names):
    missing=[x for x in names if not shutil.which(x)]
    if missing: raise RuntimeError('Missing commands: '+', '.join(missing))
def guard():
    state.mkdir(mode=0o700,parents=True,exist_ok=True)
    fd=(state/'running.lock').open('a')
    try: fcntl.flock(fd,fcntl.LOCK_EX|fcntl.LOCK_NB)
    except BlockingIOError: raise RuntimeError('Close the open OneVolume first.')
    return fd
def preflight():
    check_tools(runtime)
    subprocess.run(['wpctl','status'],stdout=subprocess.DEVNULL,check=True,timeout=8)
    for _ in range(5):
        try:
            graph=json.loads(subprocess.check_output(['pw-dump'],timeout=6))
            break
        except ValueError: time.sleep(.15)
    else: raise RuntimeError('Could not read a consistent PipeWire snapshot.')
    for obj in graph:
        p=(obj.get('info') or {}).get('props') or {}
        if p.get('node.name') in ('onevolume-input','onevolume-output'):
            raise RuntimeError('Close other OneVolume instances first.')
    return graph

def cookie(graph):
    for obj in graph:
        if obj.get("type","").endswith(":Core"):
            c=(obj.get("info") or {}).get("cookie")
            if str(c).isdecimal():return int(c)
    return None

def replacement_ready(old,graph):
    current=cookie(graph)
    if old is None or current is None or old==current:return False
    props=[(o.get("info") or {}).get("props") or {} for o in graph]
    return (any(p.get("media.class")=="Audio/Sink" and
                str(p.get("node.name","")).startswith(("alsa_output.","bluez_output.","bluez_sink.")) for p in props)
            and any(p.get("application.name")=="WirePlumber" for p in props))

def wait_for_server(old):
    deadline=time.monotonic()+15
    while time.monotonic()<deadline:
        try:
            graph=json.loads(subprocess.check_output(["pw-dump"],timeout=2,stderr=subprocess.DEVNULL))
            # A healthy, unchanged server means ordinary worker loss.
            # Keep the fail-safe exit instead of masking a worker crash.
            if cookie(graph)==old:return False
            if replacement_ready(old,graph):return True
        except (OSError,ValueError,subprocess.SubprocessError):pass
        time.sleep(.4)
    return False

def atomic(p,content,mode):
    p.parent.mkdir(parents=True,exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=p.parent,delete=False) as f:
        f.write(content)
    try:
        os.chmod(f.name,mode)
        os.replace(f.name,p)
    finally: Path(f.name).unlink(missing_ok=True)
def digest(content):return hashlib.sha256(content).hexdigest()
def prior():
    old=json.loads(manifest.read_text()) if manifest.exists() else {}
    for p in files:
        if p.is_symlink() or (p.exists() and (not p.is_file() or old.get(str(p))!=digest(p.read_bytes()))):
            raise RuntimeError('Refusing to replace or delete unrelated/modified file '+str(p))
    return old
def remove():
    lock=guard()
    if not manifest.is_file(): raise RuntimeError('No installation found.')
    prior()
    for p in files: p.unlink(missing_ok=True)
    manifest.unlink()
    try: base.rmdir()
    except OSError: pass
    print('Removed OneVolume. Local reports retained in',state)
def desktop():
    path=str(command)
    if any(c in path for c in '\n\r%"$\\`'):raise RuntimeError('Unsupported character in home path')
    return f"""[Desktop Entry]
Type=Application
Name=OneVolume
Comment=Level browser and VLC audio
Exec="{path}"
Icon=audio-volume-high
Terminal=false
Categories=AudioVideo;Audio;
StartupNotify=false
"""
def install():
    lock=guard()
    prior()
    src=Path.cwd()
    pw=src/'src/backend/pipewire'
    if not (pw/'dual.rs').is_file() or not all((src / f).is_file() for f in ('Cargo.toml','Cargo.lock','src/backend/pipewire/test_restart.py')):
        raise RuntimeError('Run inside the OneVolume 1.0.1 project directory.')
    check_tools(['cargo','rustc','pkg-config'])
    preflight()
    needed=[x for x in ('gtk4','libpipewire-0.3','libspa-0.2') if subprocess.call(['pkg-config','--exists',x])!=0]
    if needed: raise RuntimeError('Missing development packages for '+', '.join(needed))
    env=dict(os.environ,CARGO_TARGET_DIR=str(src/'target'),PYTHONDONTWRITEBYTECODE='1')
    for k in ('OV_VLC_PROBE','OV_DUAL_PROBE','ONEVOLUME_ROUTING','OV_PLAYERS_ONLY'):env.pop(k,None)
    with (state/'build.log').open('w') as f:
        for cmd,cwd in [(['python3','-m','unittest','test_selective','test_worker','test_output','test_restart'],pw),
                        (['cargo','test','--locked','--release'],src),
                        (['cargo','build','--locked','--release'],src)]:
            print('Running',' '.join(cmd),flush=True)
            if subprocess.call(cmd,cwd=cwd,stdout=f,stderr=subprocess.STDOUT,env=env):
                raise RuntimeError('Build failed. See '+str(state/'build.log'))
    content=[(src/'target/release/onevolume').read_bytes(),Path(__file__).read_bytes(),desktop().encode(),
             b'#!/bin/sh\nexec python3 "$HOME/.local/lib/onevolume-beta/onevolume.py" "$@"\n']
    if shutil.which('desktop-file-validate'):
        with tempfile.TemporaryDirectory() as d:
            tmp=Path(d)/'onevolume-beta.desktop';tmp.write_bytes(content[2])
            subprocess.run(['desktop-file-validate',str(tmp)],check=True)
    prior()
    backup={p:(p.read_bytes(),p.stat().st_mode&0o777) if p.exists() else None for p in files+[manifest]}
    try:
        for p,b in zip(files,content):atomic(p,b,0o644 if p==shortcut else 0o755)
        atomic(manifest,json.dumps({str(p):digest(b) for p,b in zip(files,content)}).encode(),0o600)
    except BaseException:
        for p,old in backup.items():
            if old is None:p.unlink(missing_ok=True)
            else:atomic(p,*old)
        raise
    print('Installed OneVolume in the applications menu.')
    print('Launch:',command,'\nUninstall:',command,'--uninstall',flush=True)

class Stats:
    def __init__(self):
        self.start=time.monotonic()
        self.active=False
        self.labels=set()
        self.queue=collections.deque(maxlen=1800)
        self.short=self.drop=self.steadys=self.steadyd=self.peak=0
        self.previous=False
        self.maxcount=0
        self.failures=0
        self.refills=""
        self.live=0
    def feed(self,line):
        m=re.search(r'UI detected=(.*?) processing=(\d+) output_ready=(\w+)',line)
        if m:
            n=int(m[2]);self.active=n>0 and m[3]=='true'
            if not self.active:self.previous=False
            if self.active:
                self.maxcount=max(self.maxcount,n)
                self.labels.update(re.findall(r'"([^"]+)"',m[1]))
        if 'route lost or unconfirmed' in line:self.failures+=1
        q=re.search(r'queued_ms=([0-9.]+) peak_ms=([0-9.]+).*short_reads=(\d+) dropped_frames=(\d+)',line)
        if q:
            if "refill_le100ms=" in line:self.refills=line[line.index("refill_le100ms="):].strip()
            s,d=int(q[3]),int(q[4])
            if self.active:
                self.queue.append(float(q[1])); self.peak=max(self.peak,float(q[2]));self.live+=1
                if self.previous:
                    self.steadys+=max(0,s-self.short);self.steadyd+=max(0,d-self.drop)
            self.previous=self.active;self.short=s;self.drop=d
    def report(self,code):
        q=list(self.queue)
        return '\n'.join(['OneVolume | session summary',
            f'Duration {time.monotonic()-self.start:.0f}s | exit {code} | active samples {self.live}',
            'Detected during processing: '+(' / '.join(sorted(self.labels)) or 'none'),
            f'Max simultaneous streams {self.maxcount} | unconfirmed routes {self.failures}',
            f'Queue only (ms): first/last {q[0]:.2f}/{q[-1]:.2f}, peak {self.peak:.2f}' if q else 'No active queue samples',
            f'Short reads {self.short} | dropped frames {self.drop}',
            self.refills or 'No refill timing reported',
            f'Between consecutive active samples: short reads {self.steadys} | dropped frames {self.steadyd}',
            'Queue depth excludes device latency. Counts around transitions may include normal stops.',''])
import signal, threading
def say(*args): print(*args,flush=True)
def stop(p):
    if p.poll() is None:
        p.terminate()
        try:p.wait(timeout=4)
        except subprocess.TimeoutExpired:
            p.kill()
            p.wait(timeout=3)


def bluetooth_output():
    """Identify the effective default by address, independent of recycled IDs."""
    def pulse(*args):
        return subprocess.check_output(['pactl', *args], text=True, timeout=3,
                                       stderr=subprocess.DEVNULL, env=dict(os.environ, LC_ALL='C'))
    name = pulse('get-default-sink').strip()
    match = re.fullmatch(r'bluez_(?:output|sink)\.([0-9A-Fa-f]{2}(?:_[0-9A-Fa-f]{2}){5})(?:\.\d+)?', name)
    if not match:
        return None
    for row in pulse('list', 'short', 'sinks').splitlines():
        fields = row.split()
        if len(fields) >= 5 and fields[1] == name and fields[4] in ('1ch', '2ch'):
            return match[1].replace('_', ':').upper(), int(fields[4][0])
    return None


def stereo_address():
    if not all(shutil.which(x) for x in ('pactl', 'bluetoothctl')):
        return None
    try:
        out = bluetooth_output()
        return out[0] if out and out[1] == 2 else None
    except (OSError, subprocess.SubprocessError):
        return None


def idle_mono(address, expected):
    if expected is None or bluetooth_output() != (address, 1):
        return False
    if subprocess.check_output(['pactl', 'list', 'short', 'source-outputs'],
                               timeout=3, stderr=subprocess.DEVNULL).strip():
        return False
    graph = json.loads(subprocess.check_output(['pw-dump'], timeout=3, stderr=subprocess.DEVNULL))
    if cookie(graph) != expected:
        return False
    for obj in graph:
        info = obj.get('info') or {}
        props = info.get('props') or {}
        kind = str(props.get('media.class', ''))
        if kind == 'Stream/Input/Audio':
            return False
        if kind == 'Stream/Output/Audio' and props.get('node.name') != 'onevolume-output':
            if info.get('state') != 'idle' and info.get('state') != 'suspended':
                return False
            if str(props.get('media.role', '')).lower() in ('phone', 'communication'):
                return False
    return True


def recover_bluetooth(address, expected, cancel, startup=False):
    """One opt-in attempt. Never change the default output."""
    try:
        if startup:
            info = subprocess.check_output(['bluetoothctl', 'info', address], text=True,
                                           timeout=5, stderr=subprocess.DEVNULL)
            if '0000110b-0000-1000-8000-00805f9b34fb' not in info.lower():
                say('Skipped reconnect. Bluetooth Audio Sink support was not confirmed.')
                return
        for delay in ((1, 1) if startup else (15, 1)):
            if cancel.wait(delay):
                return
            if not idle_mono(address, expected):
                if startup:
                    say('Skipped reconnect. Check the output and close calls, recording and playback.')
                return
        if cancel.is_set():
            return
        def bluez(*args):
            subprocess.run(['bluetoothctl', *args], check=True, timeout=20,
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        say('Trying to restore Bluetooth stereo.')
        try:
            bluez('disconnect', address)
            time.sleep(3)
        finally:
            # If the window closes mid-disconnect, still try to restore playback.
            bluez('connect', address, 'a2dp-sink')
        say('Bluetooth stereo requested. Check the output in Sound settings.')
    except (OSError, ValueError, TypeError, AttributeError, subprocess.SubprocessError):
        say('Bluetooth recovery unavailable. Check the output in Sound settings.')


def startup_address():
    if not all(shutil.which(x) for x in ('pactl', 'bluetoothctl')):
        say('Stereo recovery needs pactl and bluetoothctl.')
        return None
    try:
        out = bluetooth_output()
        if out and out[1] == 1:
            return out[0]
        say('No mono Bluetooth default found. Keeping the current output.')
    except (OSError, subprocess.SubprocessError):
        say('Could not check the Bluetooth output. Keeping the current output.')
    return None


def run(players_only=False, recover=False, restore=False):
    reconnect = None
    lock=guard()
    restarts=collections.deque()
    while True:
        old=cookie(preflight())
        address = stereo_address() if recover else None
        options = {"reconnect": reconnect} if reconnect else {}
        if restore:
            restore = False
            initial = startup_address()
            if initial:
                options = {"reconnect": initial, "startup": True}
                if recover:
                    address = initial
        if not session(players_only,old,**options):return
        reconnect = address
        now=time.monotonic()
        while restarts and now-restarts[0]>=60:
            restarts.popleft()
        if len(restarts)>=3:
            raise RuntimeError('PipeWire keeps restarting. Reopen OneVolume when audio is stable.')
        restarts.append(now)
        say('New PipeWire session detected. Reopening OneVolume. Resume playback if needed.')

def session(players_only,old,reconnect=None,startup=False):
    env=dict(os.environ,OV_DUAL_PROBE='1',ONEVOLUME_ROUTING='live')
    env.pop('OV_VLC_PROBE',None)
    env['OV_PLAYERS_ONLY']='1' if players_only else '0'
    enabled=True
    stats=Stats()
    tail=collections.deque(maxlen=160)
    interrupted=False
    next_update=0
    say('Starting OneVolume. Close the window or press Ctrl+C to save the report.')
    app=subprocess.Popen([str(binary)],env=env,stdout=subprocess.PIPE,stderr=subprocess.STDOUT,
                         text=True,errors='replace',start_new_session=True)
    cancel = threading.Event()
    helper = None
    try:
        if reconnect:
            helper = threading.Thread(target=recover_bluetooth, args=(reconnect,old,cancel,startup))
            helper.start()
        say('App PID',app.pid)
        for line in app.stdout:
            if 'USER TOGGLE: enabled=false' in line:cancel.set()
            stats.feed(line)
            if "USER TOGGLE: enabled=" in line:enabled=line.strip().endswith("=true")
            if 'OV-' in line or 'error' in line.lower() or 'input=' in line:tail.append(line)
            if 'UI detected=' in line:say(line.strip())
            if 'OV-Q' in line and time.monotonic()>=next_update:
                say('Elapsed %.0fs | active samples %d | dropped frames %d'%(time.monotonic()-stats.start,stats.live,stats.drop))
                next_update=time.monotonic()+10
        app.wait(timeout=5)
    except KeyboardInterrupt:
        interrupted=True
        say('Ctrl+C received. Saving session.')
    finally:
        cancel.set()
        stop(app)
        if helper and helper.ident is not None:helper.join()
        app.stdout.close()
        code=app.returncode
        summary=stats.report('interrupted by Ctrl+C' if interrupted else code)
        atomic(state/'session.log',''.join(tail).encode(),0o600)
        atomic(state/'summary.txt',summary.encode(),0o600)
        say(summary)
    if code and not interrupted:
        # The worker may exit during an outage before seeing a new Core.
        # A different live cookie is required even if it logged a restart.
        if code==70 and enabled and old is not None:
            if wait_for_server(old):
                atomic(state/'previous-server.log',''.join(tail).encode(),0o600)
                return True
        reason={70:'Routing worker disconnected',72:'Routing worker timed out',73:'Audio loop stopped responding'}.get(code,'OneVolume exited with code '+str(code))
        raise RuntimeError(reason+'. Check your sound output and reopen OneVolume. See '+str(state/'session.log'))

def main():
    parser=argparse.ArgumentParser()
    group=parser.add_mutually_exclusive_group()
    for k in ('install','uninstall','report','install-and-run'):group.add_argument('--'+k,action='store_true')
    parser.add_argument('--players-only',action='store_true',help='Exclude all browser streams for this session')
    parser.add_argument('--recover-bluetooth',action='store_true',
                        help='After server replacement, reconnect an idle Bluetooth output that fell from stereo to mono once')
    parser.add_argument('--restore-stereo',action='store_true',
                        help='At startup only, try one reconnect for an idle mono Bluetooth speaker')
    args=parser.parse_args()
    if args.uninstall:return remove()
    if args.report:return print((state/'summary.txt').read_text())
    if args.install or args.install_and_run:
        install()
        if args.install:return
    if not manifest.exists():raise RuntimeError('Use --install from your project directory.')
    run(args.players_only,args.recover_bluetooth,args.restore_stereo)
if __name__=='__main__':
    try:main()
    except KeyboardInterrupt:sys.exit('Checks interrupted.')
    except (OSError,ValueError,RuntimeError,subprocess.SubprocessError,ImportError) as exc:
        if shutil.which('notify-send'):
            try:subprocess.run(['notify-send','--','OneVolume',str(exc)],timeout=3)
            except (OSError,subprocess.SubprocessError):pass
        sys.exit('OneVolume | '+str(exc))
