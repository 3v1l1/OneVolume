"""Private local release verification. Does not publish or upgrade the desktop install."""
import sys, os, tempfile, subprocess as sp, shutil, time, hashlib, signal, json, wave, re
from pathlib import Path
root=Path(__file__).resolve().parent
home=Path.home()
pw=Path('src/backend/pipewire')
def need(ok,msg):
    if not ok:raise RuntimeError(msg)
def sha(p):return hashlib.sha256(p.read_bytes()).hexdigest()
def stop(p):
    if p and p.poll() is None:
        p.terminate()
        try:p.wait(4)
        except sp.TimeoutExpired:p.kill();p.wait()
def live(clone,env,cmd,report):
    sys.path.insert(0,str(clone/pw))
    from selective import Graph,snapshot
    def graph():return Graph(snapshot(),'check')
    g=graph()
    need(g.sink and not g.virtual_default and not any(v[2] or v[0]=='VLC' for v in g.streams.values()),'Close VLC and pause all playback')
    app=player=None
    path=None
    try:
        with tempfile.NamedTemporaryFile(dir=home/'Downloads',suffix='.wav',delete=False) as f:
            path=Path(f.name)
            with wave.open(f,'wb') as w:
                w.setparams((2,2,48000,0,'NONE',''))
                for _ in range(18):w.writeframesraw(bytes(192000))
        log=report/'launcher.log'
        with log.open('w') as f:
            app=sp.Popen([cmd],cwd=clone,env=env,stdout=f,stderr=sp.STDOUT,start_new_session=True)
        start=time.monotonic()
        while 'output_ready=true' not in log.read_text(errors='replace'):
            need(app.poll() is None and time.monotonic()-start<18,'Launcher did not reach ready state. See launcher.log')
            time.sleep(.25)
        with (report/'vlc.log').open('w') as f:
            player=sp.Popen(['flatpak','run','org.videolan.VLC','-I','dummy','--no-one-instance','--no-repeat','--no-loop','--play-and-exit',str(path)],stdout=f,stderr=sp.STDOUT)
        start=time.monotonic();started=None;key=None;count=0
        while time.monotonic()-start<13:
            need(app.poll() is None and player.poll() is None,'Early process exit')
            g=graph()
            def unique(name):
                ids=[i for i,p in g.nodes.items() if p.get('node.name')==name]
                return ids[0] if len(ids)==1 else None
            dest,out=unique('onevolume-input'),unique('onevolume-output')
            keys=[k for k,v in g.streams.items() if v[0]=='VLC' and v[2]]
            valid=len(keys)==1 and dest and out and g.sink and not g.virtual_default and g.stereo(keys[0][0],dest) and g.stereo(out,g.sink)
            if valid:
                if key is None:key=keys[0];started=time.monotonic()
                need(key==keys[0],'Changed VLC stream')
                count+=1
                if time.monotonic()-started>=6 and count>=10:break
            elif key is not None:raise RuntimeError('Lost VLC stereo route')
            time.sleep(.32)
        else:raise RuntimeError('No sustained VLC route')
        need('processing=1 output_ready=true' in log.read_text(errors='replace'),'Missing processing status')
        app.send_signal(signal.SIGINT)
        need(app.wait(9)==0,'Launcher stop failed')
        direct=0
        for _ in range(15):
            g=graph()
            direct=direct+1 if g.sink and not g.virtual_default and key in g.streams and g.streams[key][2] and g.stereo(key[0],g.sink) else 0
            if direct>=3:break
            time.sleep(.2)
        need(direct>=3,'Direct stereo not verified after exit')
        need(player.wait(25)==0,'VLC exit failed')
        print('PASS temporary launcher,',count,'stereo route samples, processing status and direct return')
    finally:
        if app and app.poll() is None:
            app.send_signal(signal.SIGINT)
            try:app.wait(9)
            except sp.TimeoutExpired:stop(app)
        stop(player)
        if path:path.unlink(missing_ok=True)
def main():
    need(set(sys.argv[1:]) <= {'--speech','--room'},'Use python3 verify_release.py [--speech] [--room]')
    speech='--speech' in sys.argv
    room='--room' in sys.argv
    report=Path(tempfile.mkdtemp(prefix='onevolume-release-',dir=home))
    print('Logs',report,flush=True)
    for x in ('git','cargo','rustc','flatpak','wpctl','pw-dump'):need(shutil.which(x),'Missing '+x)
    original=home/'.local/lib/onevolume-beta/installed.json'
    saved=original.read_bytes() if original.exists() else None
    with tempfile.TemporaryDirectory(dir=home,prefix='.ov-verify-') as work:
        t=Path(work);repo=t/'offline';clone=t/'clone';h=t/'home';h.mkdir();repo.mkdir()
        env=dict(os.environ,HOME=str(h),XDG_STATE_HOME=str(h/'state'),XDG_DATA_HOME=str(h/'data'),XDG_CONFIG_HOME=str(h/'config'),XDG_CACHE_HOME=str(h/'cache'),CARGO_HOME=os.getenv('CARGO_HOME') or str(home/'.cargo'),RUSTUP_HOME=os.getenv('RUSTUP_HOME') or str(home/'.rustup'),PYTHONDONTWRITEBYTECODE='1',PYTHONUNBUFFERED='1',GIT_CONFIG_NOSYSTEM='1',GIT_CONFIG_GLOBAL=os.devnull)
        for k in list(env):
            if k.startswith('GIT_') and k not in ('GIT_CONFIG_NOSYSTEM','GIT_CONFIG_GLOBAL'):env.pop(k)
        def run(*args,cwd=repo):
            with (report/'verification.log').open('a') as f:sp.run(args,cwd=cwd,env=env,stdout=f,stderr=sp.STDOUT,check=True)
        for name in ('onevolume.py','README.md','LICENSE','Cargo.toml','Cargo.lock','.gitignore','verify_release.py','dialogue_check.py','acoustic_check.py'):shutil.copyfile(root/name,repo/name)
        for p in (root/'src').rglob('*'):
            if p.suffix in ('.rs','.py'):
                dst=repo/p.relative_to(root);dst.parent.mkdir(parents=True,exist_ok=True);shutil.copyfile(p,dst)
        run('git','init','-q')
        run('git','add','-f','.')
        run('git','-c','user.name=Local check','-c','user.email=check@localhost','commit','-qm','Isolated verification')
        run('git','clone','-q','--no-local',repo,clone,cwd=t)
        print('Testing clean local clone. First build may take several minutes.',flush=True)
        build=h/'state/onevolume-beta/build.log'
        try:run('python3','onevolume.py','--install',cwd=clone)
        finally:
            if build.exists():
                shutil.copyfile(build,report/'build.log')
                if sys.exc_info()[0]:
                    print(build.read_text(errors='replace')[-2000:])
        logs=build.read_text(errors='replace')
        need('Ran 72 tests' in logs and '84 passed; 0 failed; 1 ignored' in logs,'Unexpected test totals. See build.log')
        cmd=h/'.local/bin/onevolume-beta';base=h/'.local/lib/onevolume-beta'
        paths=[cmd,base/'onevolume.py',base/'onevolume',h/'data/applications/onevolume-beta.desktop']
        need(json.loads((base/'installed.json').read_text())=={str(p):sha(p) for p in paths},'Manifest mismatch')
        need(sha(base/'onevolume')==sha(clone/'target/release/onevolume'),'Binary mismatch')
        print('PASS 72 Python, 84 Rust, 1 ignored. Default release build installed in temporary home.',flush=True)
        try:
            if speech or room:
                interpreter=home/'onevolume-model-lab/bin/python'
                need(interpreter.is_file(),'Missing local speech test environment')
            if speech:
                dialogue=sp.run([str(interpreter),'dialogue_check.py'],cwd=clone)
            print('Starting silent VLC route check. Leave the window open.',flush=True)
            live(clone,env,cmd,report)
            if room:
                print('Optional room measurement on the temporary executable.',flush=True)
                acoustic=sp.run([str(interpreter),'acoustic_check.py',str(base/'onevolume')],cwd=clone)
                if acoustic.returncode:
                    print('ROOM incomplete. No acoustic match claimed.',flush=True)
        finally:run(cmd,'--uninstall',cwd=clone)
        need(not any(p.exists() for p in paths+[base/'installed.json']),'Removal incomplete')
        need((original.read_bytes() if original.exists() else None)==saved,'Desktop manifest changed')
        print('PASS removal and unchanged desktop manifest. No publication.')
        if speech and dialogue.returncode:sys.exit('Speech check needs review. See measurements above.')
        if room and acoustic.returncode:sys.exit('Room check incomplete. See measurements above.')
if __name__=='__main__':
    sys.dont_write_bytecode=True
    try:main()
    except Exception as exc:sys.exit('STOP '+str(exc))
