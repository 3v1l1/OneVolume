"""Offline matched speech test for OneVolume. No playback or project changes."""
from pathlib import Path
import subprocess as sp, tempfile, shutil, sys
import numpy as np
RATE=48000
src=Path.cwd()/'src/backend'
folder=Path.home()/'onevolume-model-lab/test-audio'
driver="""
mod multiband;
mod audio_processor;
use std::io::{Read,Write};
fn main(){
    let block:usize=std::env::args().nth(1).unwrap().parse().unwrap();
    let mut b=Vec::new();
    std::io::stdin().read_to_end(&mut b).unwrap();
    let mut left:Vec<f32>=b.chunks_exact(4).map(|x|f32::from_le_bytes(x.try_into().unwrap())).collect();
    let mut right=left.clone();
    let mut ap=audio_processor::AudioProcessor::new(48000.0);
    let mut p=ap;
    for i in (0..left.len()).step_by(block) {
        let j=(i+block).min(left.len());
        let preview: Vec<[f32;2]> = left[j..].iter().take(120).map(|&v| [v,v]).collect();
        let (l,r)=(&mut left[i..j],&mut right[i..j]);
        p.process_preview(l,r,&preview);
    }
    let mut out=Vec::with_capacity(b.len());
    for x in left {out.extend_from_slice(&x.to_le_bytes());}
    std::io::stdout().write_all(&out).unwrap();
}
"""
def decode(path):
    raw=sp.check_output(['ffmpeg','-v','error','-nostdin','-i',str(path),'-t','25','-ar','48000','-ac','1','-f','f32le','pipe:1'])
    return np.frombuffer(raw,'<f4').astype(float)
def db(x):
    return float(10*np.log10(max(1e-16,np.mean(x*x))))
def level(x,target):
    return x*min(10**((target-db(x))/20),.98/max(1e-9,np.max(np.abs(x))))
def speech(x):
    # Find a 2s excerpt starting with audible speech and energy in every measurement window.
    candidates=[]
    for start in range(0,len(x)-2*RATE+1,480):
        s=x[start:start+2*RATE]
        scores=[db(s[:960]),db(s[:4800]),db(s[4800:24000]),db(s[24000:48000]),db(s[48000:])]
        candidates.append((min(scores),start))
    if not candidates or max(candidates)[0]<-75:raise ValueError('Need 2 seconds of non-silent speech.')
    i=max(candidates)[1]
    return x[i:i+2*RATE]
def replay(exe,block,x):
    y=np.frombuffer(sp.check_output([str(exe),str(block)],input=x.astype('<f4').tobytes()),'<f4').astype(float)
    if len(y)!=len(x) or not np.isfinite(y).all():raise ValueError('Invalid DSP result')
    if max(abs(y))>.89127:raise ValueError('Sample ceiling exceeded')
    return y
import csv, os, hashlib

def frames(x):
    # Nonoverlapping 20 ms RMS windows.
    return 10*np.log10(np.maximum(1e-16,np.mean(x.reshape(-1,960)**2,axis=1)))

def recovery(delta,active,matched=False):
    # Earliest onset of 100 uninterrupted ms of qualifying active speech.
    passed=active & ((abs(delta)<=2) if matched else (delta>=-2))
    ix=np.flatnonzero(np.convolve(passed.astype(int),np.ones(5,int),'valid')==5)
    return int(ix[0])*20 if len(ix) else None

def metrics(s,q,l):
    base,quiet,loud=map(frames,(s,q,l))
    active=base>=max(-65,db(s)-25)
    return (db(l[:4800])-db(s[:4800]),recovery(loud-base,active),
            recovery(loud-quiet,active,True),int(np.sum(active[:25] & (loud[:25]-base[:25]<-2)))*20)

def summary(values):
    good=[v for v in values if v is not None]
    if not good:return '0/%d confirmed'%len(values)
    return '%d/%d confirmed, median %.0f ms, worst %d ms'%(len(good),len(values),np.median(good),max(good))

def main():
    fixture=Path.home()/'Downloads/OneVolume-resume-check.wav'
    paths=[folder/(name+'.ogg') for name in ('male','female')]
    sources=[src/f for f in ('audio_processor.rs','multiband.rs')]
    for p in [fixture,*paths,*sources]:
        if not p.is_file():sys.exit('Missing '+str(p))
    for tool in ('ffmpeg','rustc'):
        if not shutil.which(tool):sys.exit('Missing '+tool)
    with tempfile.TemporaryDirectory() as tmp:
        d=Path(tmp)
        for f in sources:shutil.copy2(f,d/f.name)
        (d/'main.rs').write_text(driver)
        sp.run(['rustc','--edition=2024','-O','-Awarnings','main.rs','-o','probe'],cwd=d,check=True)
        baseline=os.environ.get("OV_COMPARE_ROOT")
        if baseline:
            prior_src=Path(baseline)/'src/backend'
            hashes=['113cad08226ca1f60a9b7216934cb7ad62600a59cfe2021e73fd77ebd52841c9',
                    'a33d99eae31f15a1df5e61027dbf2c23ce680cd796ae2d443ed45fd5b4d8f61d']
            for source,h in zip(sources,hashes):
                data=(prior_src/source.name).read_bytes()
                if hashlib.sha256(data).hexdigest()!=h:sys.exit('Reference DSP differs from 1.0.0')
                (d/source.name).write_bytes(data)
            (d/'main.rs').write_text(driver.replace('p.process_preview(l,r,&preview);','p.process_stereo(l,r);'))
            sp.run(['rustc','--edition=2024','-O','-Awarnings','main.rs','-o','reference'],cwd=d,check=True)
        tone=decode(fixture)
        i=max(range(0,len(tone)-2*RATE+1,4800),key=lambda j:db(tone[j:j+2*RATE]))
        lead=tone[i:i+2*RATE]
        if db(lead)<-70:sys.exit('Fixture too quiet')
        results=[]
        if baseline:
            checks=[]
            loud=level(lead,-10)
            quiet=level(lead,-40)
            for block in [128,480,512,1024]:
                for shift in [0,block//2,block-1]:
                    for before in [quiet,np.r_[quiet,np.zeros(14400)],np.r_[loud,quiet[:3840]],loud]:
                        x=np.r_[np.zeros(shift),before,loud[:9600]]
                        a,b=[replay(d/name,block,x)[-9600:] for name in ['reference','probe']]
                        checks.append((db(b[:960]),db(b[:960])-db(a[:960]),
                                       db(np.max(abs(b[:2400])))-db(np.max(abs(a[:2400])))))
            worst,rise,peak=np.max(checks,axis=0)
            print('48 loud returns | worst first 20 ms %.2f dBFS | max RMS rise %+.2f dB | max peak rise %+.2f dB'%(worst,rise,peak))
        else:print('SKIPPED direct comparison with 1.0.0. Set OV_COMPARE_ROOT to the reference tree.')
        print('Offline DSP, 48 kHz. First 100 ms change relative to input after loud audio.')
        for path in paths:
            excerpt=speech(decode(path))
            for target in [-36,-28]:
                s=level(excerpt,target)
                for gap in [0,300,2000]:
                    for block in [128,480,1024]:
                        def render(prior):
                            x=np.concatenate([level(lead,prior),np.zeros(gap*48),s])
                            return replay(d/'probe',block,x)[-len(s):]
                        vals=metrics(s,render(-36),render(-10))
                        change=None
                        if baseline:
                            x=np.r_[level(lead,-10),np.zeros(gap*48),s]
                            old=replay(d/'reference',block,x)[-len(s):]
                            change=vals[0]-(db(old[:4800])-db(s[:4800]))
                        results.append([path.stem,round(db(s),2),gap,block,*vals,change])
                    print('%-6s %3d dBFS gap %4d ms | opening %+.2f dB | input recovery: %s'%
                          (path.stem,target,gap,np.median([r[4] for r in results[-3:]]),summary([r[5] for r in results[-3:]])),flush=True)
    with tempfile.NamedTemporaryFile(mode='w',newline='',prefix='onevolume-dialogue-',suffix='.csv',dir=Path.home(),delete=False) as f:
        w=csv.writer(f)
        w.writerow('voice speech_dbfs gap_ms block opening_db input_recovery_ms matched_recovery_ms suppressed_ms_in_first_500 opening_improvement_db'.split())
        w.writerows(results)
    print('Recovery requires 100 consecutive ms of active speech. Blank CSV times mean unconfirmed within 2 s.')
    print('At least input minus 2 dB:',summary([r[5] for r in results]))
    print('Within 2 dB of the same speech after quiet:',summary([r[6] for r in results]))
    print('Active time over 2 dB below input in first 500 ms: median %.0f ms, worst %d ms'%(np.median([r[7] for r in results]),max(r[7] for r in results)))
    print('36 matched pairs. No playback. CSV:',f.name)
    if baseline:
        delta=np.array([r[8] for r in results])
        print('First 100 ms improvement vs 1.0.0 | median %+.2f dB | worst %+.2f dB'%(np.median(delta),delta.min()))
        print('Openings more than 1 dB below input:',sum(r[4]<-1 for r in results),'/ 36')
        if worst>-9 or rise>1 or peak>1 or np.median(delta)<3 or delta.min()<-0.5:
            sys.exit('REVIEW loud returns or speech improvement outside proposed limits')
        print('PASS offline transition comparison')
if __name__=='__main__':main()
