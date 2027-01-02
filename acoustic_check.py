#!/usr/bin/env python3
"""OneVolume relative device monitor and built-in mic comparison (v3). No audio files retained."""
import csv, os, re, shutil, signal, subprocess as sp, sys, tempfile, threading, time, wave
from pathlib import Path
import numpy as np
ROOT=Path.cwd()
HOME=Path.home()
RATE=48000
BANDS=['quiet','medium','loud']
# Fixed before any v3 recording. Do not tune these on a failed run.
SEC=14; GUARD=2; PERIODS=10; SETTLE=8; LEAD=3
MARKER_AT=LEAD+SETTLE+3*SEC+1
TOTAL=MARKER_AT+2
OFFSETS=[i for i in range(-16,17) if abs(i)>=6]

sys.dont_write_bytecode=True
sys.path.insert(0,str(ROOT/'src/backend/pipewire'))
SUMMARY=None
def say(*a):
    print(*a,flush=True)
    if SUMMARY:
        with SUMMARY.open('a') as f:print(*a,file=f)
def need(ok,msg):
    if not ok:raise RuntimeError(msg)
def pactl(*args):
    # Only read queries. No automatic mute or gain writes.
    if not args[0].startswith("get-") and args[0]!="list":
        raise ValueError("Unsupported sound control")
    for attempt in range(2):
        try:return query(*args)
        except (sp.TimeoutExpired,sp.CalledProcessError) as exc:
            if attempt: raise
            say("Audio query failed, retrying once",args,exc)
            time.sleep(.5)

def query(*args):
    return sp.check_output(['pactl',*args],env=dict(os.environ,LC_ALL='C'),timeout=8).decode(errors='replace').strip()
def config(sink):
    active='?'
    for chunk in re.split(r'(?m)^Sink #\d+',pactl('list','sinks')):
        if re.search(r'(?m)^\s*Name:\s*'+re.escape(sink)+r'\s*$',chunk):
            port=re.search(r'(?m)^\s*Active Port:\s*(\S+)',chunk)
            if port:active=port[1]
    return (pactl('get-default-sink'),pactl('get-sink-volume',sink),pactl('get-sink-mute',sink),active)
def monitor(sink):
    name=sink+'.monitor'
    for line in pactl('list','short','sources').splitlines():
        fields=line.split()
        if len(fields)>1 and fields[1]==name:return name
    raise RuntimeError('No named hardware monitor. No microphone fallback.')
def stop(proc):
    if proc and proc.poll() is None:
        proc.terminate()
        try:proc.wait(timeout=4)
        except sp.TimeoutExpired:proc.kill();proc.wait(timeout=3)
def mic_config(name):
    for part in re.split(r'(?m)^Source #\d+',pactl('list','sources')):
        if re.search(r'(?m)^\s*Name:\s*'+re.escape(name)+r'\s*$',part):
            port=re.search(r'(?m)^\s*Active Port:\s*(\S+)',part)
            need(port and 'mic' in port[1].lower() and not any(k in port[1].lower() for k in ['headset','external','front','rear']),'Select the laptop internal microphone in Sound settings.')
            need(pactl('get-source-mute',name).endswith('no'),'Internal mic is muted. Unmute it yourself if you want the room test.')
            return port[1],pactl('get-source-volume',name)
    raise RuntimeError('No matching laptop microphone. Select the built-in microphone in Sound settings.')
def verify_recorders(names):
    ids={x[1]:x[0] for x in (l.split() for l in pactl('list','short','sources').splitlines()) if len(x)>=2}
    items=re.split(r'(?m)^Source Output #\d+',pactl('list','source-outputs'))
    for tag,name in names.items():
        matches=[s for s in items if tag in s]
        need(len(matches)==1 and name in ids and re.search(r'(?m)^\s*Source:\s*'+ids[name]+r'\s*$',matches[0]),'Cannot verify capture device for '+tag+'. No result claimed.')
def capture(name,tag,log):
    raw=bytearray()
    rec=sp.Popen(['parec','--raw','--format=s16le','--rate=48000','--channels=2','--latency-msec=100','--device='+name,'--client-name='+tag,'--stream-name='+tag,'--property=node.dont-reconnect=true'],stdout=sp.PIPE,stderr=log,start_new_session=True)
    def read():
        while len(raw)<80*RATE*4:
            b=rec.stdout.read(16384)
            if not b:break
            raw.extend(b)
    thread=threading.Thread(target=read,daemon=True);thread.start()
    return rec,thread,raw

import fcntl
F=np.array([1283,1511,1747,1913,2081,2239,2401,2539,2707,2851,2999,3119])
rng=np.random.default_rng(727)
t=np.arange(RATE)/RATE
tone=sum(np.sin(2*np.pi*f*t+rng.uniform(0,6.28)) for f in F)
tone/=np.std(tone)
def section(level,seconds):
    x=np.tile(tone,seconds)*10**(level/20)
    ramp=np.linspace(0,1,960)
    x[:960]*=ramp;x[-960:]*=ramp[::-1]
    return x
# A long non-periodic tail gives a single precise timing reference after VLC settles.
z=np.fft.rfft(rng.normal(size=RATE))
z[:700]=0;z[5000:]=0
marker=np.fft.irfft(z)
marker=marker/np.std(marker)*.033
marker[:960]*=np.linspace(0,1,960);marker[-960:]*=np.linspace(1,0,960)
program=np.concatenate([np.zeros(LEAD*RATE),section(-40,SETTLE)]+[section(v,SEC) for v in [-40,-29,-19]]+[np.zeros(RATE),marker,np.zeros(RATE)])
control=np.r_[np.zeros(RATE//2),section(-24,3),np.zeros(RATE//2)]
def pcm(x):
    need(abs(x).max()<1,'Generated test signal clipped')
    return np.repeat(np.rint(x*32767).astype('<i2'),2).tobytes()
def decode(raw):
    return np.frombuffer(raw,'<i2',count=len(raw)//4*2).reshape(-1,2).astype(float)/32768
def db(x):return 10*np.log10(np.maximum(x,1e-18))
def locate(data,template):
    n=1<<(len(data)+len(template)-1).bit_length()
    corr=np.fft.irfft(np.fft.rfft(data,n)*np.conj(np.fft.rfft(template,n)),n)[:len(data)-len(template)+1]
    k=int(np.argmax(abs(corr)))
    peak=abs(corr[k])
    rms=np.sqrt(np.mean(corr**2))
    return k,float(db(peak**2/(rms**2+1e-25)))
def spectrum(x):
    need(len(x)==RATE,'Short analysis window')
    p=abs(np.fft.rfft(x*np.hanning(RATE)))**2/(RATE**2*0.1875)
    a=sum(p[F+i] for i in range(-2,3))
    floor=np.mean([p[F+i] for i in list(range(-16,-5))+list(range(6,17))],axis=0)*5
    return db(np.maximum(0,a-floor)),db(a)-db(floor)
def pre(muted,openmic):
    need(np.max(abs(muted))>0,'Mic returned digital silence during mute control')
    def measure(x):
        need(len(x)>=RATE*4,'Short preflight')
        # Select the strongest sustained two-second span in the recording.
        windows=[spectrum(x[i:i+RATE]) for i in range(0,len(x)-RATE+1,RATE//4)]
        pw,snr=map(np.array,zip(*windows))
        return np.median(np.sort(pw,axis=0)[-5:],axis=0),np.median(np.sort(snr,axis=0)[-5:],axis=0)
    candidates=[]
    for c in (0,1):
        m,_=measure(muted[:,c]);u,s=measure(openmic[:,c])
        good=(s>=18)&(u-m>=15)
        peak=db(np.max(abs(openmic[:,c]))**2)
        say('Mic',c,'peak %.1f dBFS, median SNR %.1f dB, tones passing mute check %d/%d'%(peak,np.median(s),sum(good),len(F)))
        if sum(good)>=8 and -120<peak<-3:candidates.append((sum(good),np.median(s),c,good))
    need(candidates,'No reliable speaker-to-mic path at this setting. Check room noise, mic and speaker settings.')
    return max(candidates,key=lambda x:x[:2])[2:]
def periods(x,start):
    """Rectangular DFT of each 1 s period. The tones are exact integer Hz."""
    need(start>=0 and start+PERIODS*RATE<=len(x),'Short measurement window')
    return np.fft.rfft(x[start:start+PERIODS*RATE].reshape(PERIODS,RATE),axis=1)
def clock_slope(P):
    """Seconds of capture drift per second, from the loud section phases."""
    Z=P[:,F]
    step=np.angle(Z[1:]*np.conj(Z[:-1]))          # radians per 1 s period
    weight=np.abs(Z[1:]*Z[:-1])
    per_tone=np.angle(np.sum(weight*np.exp(1j*step),axis=0))/(2*np.pi*F)
    return float(np.median(per_tone))
def estimate(P,slope,rows):
    """Coherent average of the given periods; noise from nearby empty bins."""
    n=np.asarray(rows,float)[:,None]
    def coherent(bins,tone_hz):
        return np.mean(P[rows][:,bins]*np.exp(-2j*np.pi*tone_hz[None,:]*slope*n),axis=0)
    signal_=np.abs(coherent(F,F))**2
    noise=np.mean([np.abs(coherent(F+o,F))**2 for o in OFFSETS],axis=0)
    level=db(np.maximum(0,signal_-noise)*2/RATE**2)
    return level,db(signal_)-db(noise)
def match_mic(samples,reference,expected):
    """Compare normalized peaks only within the permitted arrival window."""
    radius=int(RATE*1.5)
    def search(offset,length):
        first=max(0,expected+offset-radius)
        last=min(len(samples)-length,expected+offset+radius)
        need(last>first,'Missing microphone tail')
        data=samples[first:last+length]
        template=reference[offset:offset+length]
        n=1<<(len(data)+length-1).bit_length()
        corr=np.fft.irfft(np.fft.rfft(data,n)*np.conj(np.fft.rfft(template,n)),n)[:last-first+1]
        power=np.r_[0.,np.cumsum(data.astype(float)**2)]
        norm=np.sqrt(np.maximum(power[length:]-power[:-length],0)*np.dot(template,template))
        values=np.abs(corr)/np.maximum(norm,1e-12)
        index=int(np.argmax(values))
        score=float(db(values[index]**2/(np.mean(values**2)+1e-25)))
        return first+index-offset,score,float(values[index])
    full,early,late=search(0,RATE),search(0,RATE//2),search(RATE//2,RATE//2)
    say('Mic marker offsets in ms (whole, first, last)',[round((r[0]-expected)*1000/RATE,2) for r in (full,early,late)])
    need(full[1]>=20 and min(early[1],late[1])>=15 and min(r[2] for r in (full,early,late))>=.04,
         'Weak local marker. No reliable microphone comparison.')
    need(max(abs(r[0]-full[0]) for r in (early,late))<=RATE*.012,
         'Mic marker halves disagree. No reliable microphone comparison.')
    return full[:2]

def analyze(mon,mic,c,tag):
    x=mon[:,0];y=mic[:,c]
    need(min(len(x),len(y))>=(MARKER_AT+1)*RATE,'Recording ended early')
    need(np.max(abs(y))<.708 and np.max(abs(mon))<.9999,'Mic or monitor too close to clipping')
    k,score=locate(x,marker)
    need(k>=MARKER_AT*RATE-12000 and k+RATE<=len(x) and score>=28,'Cannot locate end marker in actual digital playback')
    j,quality=match_mic(y,x[k:k+RATE],k)
    say(tag,'tail alignment monitor %.1f dB, mic %.1f dB, relative offset %+.1f ms'%(score,quality,(j-k)/48))
    need(quality>=20 and abs(j-k)<RATE*1.5,'Mic did not reliably match actual playback timing')
    def start(marker_at,i):return marker_at-(MARKER_AT-(LEAD+SETTLE+SEC*i+GUARD))*RATE
    loud=periods(y,start(j,2))
    slope=clock_slope(loud)
    need(abs(slope)<=200e-6,'Capture clock drift too large for coherent averaging')
    say(tag,'estimated capture drift %+.1f ppm'%(slope*1e6))
    halves=[list(range(PERIODS//2)),list(range(PERIODS//2,PERIODS))]
    everything=list(range(PERIODS))
    out=[[] for _ in range(8)]
    for i,name in enumerate(BANDS):
        d=periods(x,start(k,i));m=periods(y,start(j,i))
        D,Ds=estimate(d,0.0,everything);M,Ms=estimate(m,slope,everything)
        dh=np.array([estimate(d,0.0,h)[0] for h in halves])
        mh=np.array([estimate(m,slope,h)[0] for h in halves])
        # Digital frequencies must sit on the generated bins (no resampling).
        bins=np.array([[f-3+int(np.argmax(np.abs(d[rows][:,f-3:f+4]).mean(axis=0))) for f in F]
                       for rows in (everything,halves[0],halves[1])])
        for q,v in enumerate([D,Ds,M,Ms,np.ptp(dh,axis=0),np.ptp(mh,axis=0),bins,(bins==F).all(axis=0)]):
            out[q].append(v)
    D,ds,M,ms,dv,mv,_,stable=[np.array(v) for v in out]
    bins=np.array(out[6])                       # sections x 3 x tones
    digital=stable.astype(bool)&(ds>=25)&(dv<=1)
    good=digital&(ms>=15)&(mv<=2)               # same numbers as v2
    for i,name in enumerate(BANDS):
        say(tag,name,'digital stable %d/%d, mic usable on those %d, median mic SNR %.1f dB'%(
            digital[i].sum(),len(F),good[i].sum(),np.median(ms[i])))
    return D,M,good,ms,ds,dv,mv,bins,digital
def evaluate(runs,allowed):
    centers=np.stack([np.median(r[7],axis=1) for r in runs])
    consistent=(np.ptp(centers,axis=0)<=1).all(axis=0)
    valid=allowed & consistent & np.logical_and.reduce([x[2].all(axis=0) for x in runs])
    need(sum(valid)>=8,'Fewer than eight common reliable tones. No acoustic conclusion.')
    D,M=[np.array([r[i][:,valid] for r in runs]) for i in (0,1)]
    need(np.max(np.abs(np.diff(np.median(D[[0,2]],axis=2),axis=1)-[11,10]))<=.6,'Unexpected direct digital steps')
    linear=np.diff(M[[0,2]]-D[[0,2]],axis=1)
    repeat=np.abs((M[2]-M[0])-(D[2]-D[0]))
    say('Shared tones',F[valid].tolist(),'| closed linearity error p90 %.2f dB | repeat error p90 %.2f dB'%(np.percentile(abs(linear),90),np.percentile(repeat,90)))
    need(np.percentile(abs(linear),90)<=1.5 and np.percentile(repeat,90)<=1.5,'Mic or playback response varied too much')
    d=D[1]-(D[0]+D[2])/2;m=M[1]-(M[0]+M[2])/2
    say('ON minus CLOSED in dB, median across tones')
    say('Section   Digital    Room mic   Error p90')
    for i,name in enumerate(BANDS):
        say('%-7s %8.2f %10.2f %10.2f'%(name,np.median(d[i]),np.median(m[i]),np.percentile(abs(m[i]-d[i]),90)))
    need(np.median(d[0])>3 and np.median(d[0]-d[2])>5,'Insufficient digital levelling to test')
    if np.max(np.percentile(abs(m-d),90,axis=1))<=1.5:
        say('MATCH relative changes within 1.5 dB at the 90th percentile in all sections.')
    else:
        say('REVIEW microphone and monitor changes differ. Cause unconfirmed.')
        sys.exit(2)
def confirm(sink,muted):
    for _ in range(3):
        need(pactl('get-default-sink')==sink,'Output changed. Check mute manually.')
        status=pactl('get-sink-mute',sink)
        say(sink,status)
        if status==('Mute: yes' if muted else 'Mute: no'):return
        action='MUTE' if muted else 'UNMUTE'
        input('Please '+action+' built-in speakers with the speaker mute key or Sound settings. Keep volume fixed. Press Enter when done. ')
    need(pactl('get-default-sink')==sink and pactl('get-sink-mute',sink)==('Mute: yes' if muted else 'Mute: no'),'Check speaker mute manually.')

def verify_path(samples,marker_frame,tag):
    # Use the captured tail marker to locate the analyzed audio, even if VLC starts late.
    # Include a one-second guard before and after, and all intervening transitions.
    lo=marker_frame-(MARKER_AT-LEAD-SETTLE-GUARD+1)*RATE
    hi=lo+(2*SEC+PERIODS+2)*RATE
    span=[row for row in samples if lo<=row[0]<=hi]
    need(len(span)>=50,'Too few route observations in measured interval: '+str(len(span)))
    points=[lo]+[row[0] for row in span]+[hi]
    need(max(b-a for a,b in zip(points,points[1:]))<=1.5*RATE,'Monitoring gap above 1.5 s')
    for frame,key,detail in span:
        need(key is not None and key==span[0][1],f'{tag} unverified route at {(frame-marker_frame)/RATE:.2f}s relative to marker: {detail}')
    say(tag,'verified stereo route samples',len(span),'stream',span[0][1])

def main():
    global SUMMARY
    from selective import Graph,snapshot
    for tool in ('pactl','pacat','parec','flatpak','pw-dump'):need(shutil.which(tool),'Missing '+tool)
    need((ROOT/'Cargo.toml').is_file() and 'name = "onevolume"\nversion = "1.0.2"' in (ROOT/'Cargo.toml').read_text(),'Run inside OneVolume-1.0.2.')
    import hashlib
    state=Path(os.getenv('XDG_STATE_HOME') or HOME/'.local/state')/'onevolume-beta'
    state.mkdir(parents=True,exist_ok=True,mode=0o700)
    lock=(state/'running.lock').open('a')
    fcntl.flock(lock,fcntl.LOCK_EX|fcntl.LOCK_NB)
    sink=pactl('get-default-sink')
    need(sink.startswith('alsa_output.') and 'speaker' in config(sink)[3],'Select built-in speakers first.')
    confirm(sink,False)
    settings=config(sink);source=monitor(sink)
    mic=pactl('get-default-source');micset=mic_config(mic)
    need(sink.startswith('alsa_output.') and 'speaker' in settings[3] and settings[2].endswith('no'),'Select unmuted built-in speakers. Disconnect headphones.')
    need(mic.startswith('alsa_input.') and 'internal-mic' in micset[0],'Select internal microphone')
    need(any(int(n)>0 for n in re.findall(r':\s*(\d+)\s*/',micset[1])),'Mic volume is zero. Set a modest nonzero input level first.')
    def graph(app=None):
        g=Graph(snapshot(),'ov-'+str(app.pid) if app else 'closed')
        need(g.sink and not g.virtual_default and g.nodes[g.sink]['node.name']==sink,'Output changed')
        if app:need(app.poll() is None,'Test OneVolume exited')
        else:need(not any(p.get('node.name') in ('onevolume-input','onevolume-output') for p in g.nodes.values()),'Close OneVolume first')
        return g
    def idle():need(not any(v[2] or v[0]=='VLC' for v in graph().streams.values()),'Close VLC and pause other audio')
    idle()
    report=Path(tempfile.mkdtemp(prefix='onevolume-acoustic-',dir=HOME));SUMMARY=report/'summary.txt'
    say('Report',report)
    say('v3.2. 12 tones, 1283–3119 Hz. Eight shared tones required. Three %d-second runs.'%TOTAL)
    say('Output',sink,'| microphone',mic)
    say('Mic and digital samples stay in memory. Only measurements and test status saved.')
    say('Manual mute check. Use the speaker mute key only when prompted. Keep the volume fixed.')
    need(input('Keep speakers at a comfortable fixed volume. Type ROOM to allow microphone capture and playback: ').strip()=='ROOM','Cancelled')
    def fixed(mute=False):
        now=config(sink)
        need(now[:2]==settings[:2] and now[3]==settings[3] and now[2].endswith('yes' if mute else 'no'),'Output level, mute or port changed')
        need(pactl('get-default-source')==mic and mic_config(mic)==micset,'Mic settings changed')
    samples=[]
    def take(tag,clip=None,app=None):
        samples.clear()
        muted=tag=='MUTED'
        fixed(muted)
        say(tag,'starting. Stay quiet.')
        names={'OVMic'+str(os.getpid()):mic,'OVDigital'+str(os.getpid()):source}
        recs=[];p=None
        try:
            for name,device in names.items():recs.append(capture(device,name,sp.DEVNULL))
            time.sleep(.8);verify_recorders(names)
            if clip is None:
                sp.run(['pacat','--playback','--raw','--format=s16le','--channels=2','--rate=48000','--device='+sink],input=pcm(control),timeout=9,check=True)
            else:
                p=sp.Popen(['flatpak','run','org.videolan.VLC','-I','dummy','--no-loop','--no-repeat','--no-one-instance','--play-and-exit',str(clip)],stdout=sp.DEVNULL,stderr=sp.DEVNULL)
                start=time.monotonic()
                previous=None
                while p.poll() is None:
                    age=time.monotonic()-start
                    need(age<TOTAL+15,'VLC timeout')
                    g=graph(app)
                    frame=len(recs[1][2])//4
                    live=[k for k,v in g.streams.items() if v[2]]
                    dest=g.dest if app else g.sink
                    key=None
                    if len(live)==1 and g.streams[live[0]][0]=='VLC' and dest and g.stereo(live[0][0],dest) and (not app or (g.ready and not g.bypass)):
                        key=live[0]
                    detail=[(k,v,g.nodes.get(k[0],{}).get('application.name','?'),g.links.get(k[0],[])) for k,v in g.streams.items()]
                    info=f'expected sink {dest}, streams {detail!a}'
                    if info!=previous:
                        say(tag,'%.1fs'%age,info)
                        previous=info
                    samples.append((frame,key,info))
                    if len(samples)%10==0:fixed();verify_recorders(names)
                    time.sleep(.42)
                need(p.returncode==0,'VLC exit code '+str(p.returncode))
                need(any(row[1] for row in samples),'No verified VLC stereo path. See stream history above.')
            time.sleep(.35);fixed(muted);verify_recorders(names)
            need(all(q.poll() is None for q,_,_ in recs),'Recording stopped early')
        finally:
            for q,_,_ in recs:stop(q)
            for _,thread,_ in recs:thread.join(2)
            stop(p)
        need(not any(t.is_alive() for _,t,_ in recs),'Recorder thread did not exit')
        return [decode(b) for _,_,b in recs]
    fixed()
    try:
        confirm(sink,True)
        time.sleep(.6)
        a,_=take('MUTED')
    except BaseException as exc:
        say('Muted control stopped:',repr(exc))
        raise
    finally:
        say('Check that speakers are UNMUTED before continuing.')
        confirm(sink,False)
    time.sleep(.6)
    b,digital=take('UNMUTED')
    need(np.max(abs(digital))>.001,'Missing digital control')
    c,allowed=pre(a,b)
    say('Using fixed microphone channel',c)
    del a,b,digital
    need(len(sys.argv)<=2,'Usage: python3 acoustic_check.py [path-to-built-onevolume]')
    appfile=Path(sys.argv[1]).resolve() if len(sys.argv)==2 else ROOT/'target/release/onevolume'
    need(appfile.is_file(),'Missing local build. Run cargo build --locked --release first.')
    digest=hashlib.sha256(appfile.read_bytes()).hexdigest()
    say('Testing executable',appfile,'SHA256',digest)
    fixed()
    runs=[]
    with tempfile.TemporaryDirectory(dir=HOME/'Downloads') as td:
        clip=Path(td)/'OV-room.wav'
        with wave.open(str(clip),'wb') as f:
            f.setparams((2,2,RATE,0,'NONE',''));f.writeframes(pcm(program))
        for tag in ['CLOSED1','ON','CLOSED2']:
            app=None
            idle()
            try:
                if tag=='ON':
                    env=dict(os.environ,OV_DUAL_PROBE='1',OV_VLC_PROBE='1',ONEVOLUME_ROUTING='live')
                    app=sp.Popen([str(appfile)],env=env,stdout=sp.DEVNULL,stderr=sp.DEVNULL)
                    start=time.monotonic()
                    while not graph(app).ready:
                        need(time.monotonic()-start<12,'OneVolume output unavailable')
                        time.sleep(.25)
                m,d=take(tag,clip,app)
            finally:stop(app)
            k,score=locate(d[:,0],marker)
            need(score>=28,'Digital timing marker missing or weak')
            verify_path(samples,k,tag)
            result=analyze(d,m,c,tag);runs.append(result)
            with (report/(tag+'.csv')).open('w') as f:
                w=csv.writer(f);w.writerow(['section','Hz','digital_dBFS','mic_dBFS','mic_SNR','usable','digital_SNR','digital_half_diff','mic_half_diff','Hz1','Hz2','Hz3','digital_ok'])
                for i,name in enumerate(BANDS):
                    for j,hz in enumerate(F):w.writerow([name,hz,result[0][i,j],result[1][i,j],result[3][i,j],bool(result[2][i,j] and allowed[j]),result[4][i,j],result[5][i,j],result[6][i,j],*result[7][i,:,j],result[8][i,j]])
            need(sum(result[8].all(axis=0))>=8,'Digital tones missing or unstable in '+tag+'; cannot judge microphone response.')
            need(sum(result[2].all(axis=0)&allowed)>=8,'Insufficient common tones after microphone stability and mute checks in '+tag)
            del m,d
            time.sleep(1)
    evaluate(runs,allowed)
    say('Relative tone measurements only. No calibrated SPL or perceived loudness claim.')
if __name__=='__main__':
    signal.signal(signal.SIGTERM,signal.default_int_handler)
    try:main()
    except (Exception,KeyboardInterrupt) as e:
        say('INCONCLUSIVE',str(e) or 'Interrupted');say('Check speaker mute in Sound settings.');sys.exit(1)
