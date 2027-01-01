import dialogue_check as lab
import numpy as np
import subprocess as sp
from pathlib import Path
import tempfile
with tempfile.TemporaryDirectory() as tmp:
    d=Path(tmp)
    (d/'main.rs').write_text(lab.driver)
    for name,root in [('baseline',Path('baseline')),('candidate',Path('.'))]:
        if name=="baseline": (d/"main.rs").write_text(lab.driver.replace("p.process_preview(l,r,&preview);","p.process_stereo(l,r);"))
        else: (d/"main.rs").write_text(lab.driver)
        for f in ['audio_processor.rs','multiband.rs']:
            (d/f).write_bytes((root/'src/backend'/f).read_bytes())
        sp.run(['rustc','--edition=2024','-O','-Awarnings','main.rs','-o',name],cwd=d,check=True)
    def render(x,n):
        return np.stack([lab.replay(d/name,n,x) for name in ('baseline','candidate')])
    voices=[]
    for voice in ('en+m3','en+f3'):
        for text in ('Wait a moment. Can you hear me clearly from the back of the room?',
                     'After the storm ended, we walked quietly down the stairs.'):
            sp.run(['espeak','-v',voice,'-w',str(d/'speech.wav'),text],check=True)
            voices.append(lab.speech(lab.decode(d/'speech.wav')))
    lead=np.sin(np.arange(96000)*440*np.pi/24000)
    loud=lab.level(lead,-10)
    returns=[]; speech=[]; later=[]
    for n in (128,480,512,1024):
        for level in (-36,-28):
            for v in voices:
                s=lab.level(v,level)
                for gap in (0,300,2000):
                    y=render(np.r_[loud,np.zeros(48*gap),s],n)[:,-len(s):]
                    speech.append([lab.db(z[:4800])-lab.db(s[:4800]) for z in y])
                    later.append(lab.db(y[1,24000:])-lab.db(y[0,24000:]))
            quiet=lab.level(lead,level)
            for shift in (0,1,n//2,n-1):
                for dip in (20,80,100,200,500):
                    for ret in (-18,-14,-10,-6):
                        y=render(np.r_[np.zeros(shift),loud[-48000:],quiet[:48*dip],lab.level(lead,ret)[:4800]],n)[:,-4800:]
                        returns.append([lab.db(y[1,:960])-lab.db(y[0,:960]),lab.db(np.max(abs(y[1,:2400])))-lab.db(np.max(abs(y[0,:2400])))])
    a,b=np.array(speech).T
    print('Speech',len(a),'suppressed',sum(a<-1),sum(b<-1),'worst',a.min(),b.min(),'median improvement',np.median(b-a),'worst change',min(b-a),'later',max(abs(np.array(later))))
    print('Returns',len(returns),'maximum RMS and peak increase',np.max(returns,axis=0))
    assert min(b-a)>=-.5 and np.max(returns)<=1 and max(abs(np.array(later)))<=.5 and sum(b<-1)<sum(a<-1)
