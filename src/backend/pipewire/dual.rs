// Both streams use the same main loop, without RT_PROCESS. No locks or allocation
// in the PCM queue. Queue depth measures only our buffering, not device latency.
use std::{cell::RefCell, collections::VecDeque, rc::Rc, sync::{Arc,atomic::{AtomicBool,AtomicU32,Ordering}}};
use pipewire::{core::CoreRc,main_loop::MainLoopRc,stream::{StreamFlags,StreamRc}};
use libspa::{param::{ParamType,audio::{AudioFormat,AudioInfoRaw}},pod::{Object,Pod,Value,serialize::PodSerializer},utils::Direction};
use crate::backend::{audio_processor::AudioProcessor,loudness_meter::InputObserver};

const MAX:usize=8192;
struct Queue {
    frames:VecDeque<[f32;2]>,
    peak:usize, dropped:u64, short:u64, input:u64, output:u64, quantum:usize,
    waiting:Option<std::time::Instant>, fast_refills:u64, slow_refills:u64, missing:u64,
    primed:bool, last:Option<std::time::Instant>,
}
impl Queue {
    fn new()->Self {
        Self{frames:VecDeque::with_capacity(MAX), peak:0,dropped:0,short:0,input:0,output:0,
            waiting:None,fast_refills:0,slow_refills:0,missing:0,quantum:0,primed:false,last:None}
    }
    fn push(&mut self, pcm:&[u8]){
        let now=std::time::Instant::now();
        if pcm.len() >= 8 {
            if let Some(start) = self.waiting.take() {
                if now.duration_since(start) <= std::time::Duration::from_millis(100) {
                    self.fast_refills += 1;
                } else {
                    self.slow_refills += 1;
                }
            }
        }
        if self.last.is_some_and(|t|now.duration_since(t).as_millis()>250) {
            self.frames.clear();
            self.primed=false;
        }
        self.last=Some(now);
        for f in pcm.chunks_exact(8){
            if self.frames.len()>=MAX {
                self.frames.pop_front();
                self.dropped+=1;
            }
            self.frames.push_back([f32::from_le_bytes([f[0],f[1],f[2],f[3]]),
                f32::from_le_bytes([f[4],f[5],f[6],f[7]])]);
            self.input+=1;
        }
        self.peak=self.peak.max(self.frames.len());
    }
    // Copy a short preview only when already buffered. Never delay
    // playback or consume the next callback's samples to fill it.
    fn preview(&self) -> Option<[[f32; 2]; 120]> {
        if !self.primed || self.frames.len() < 120 { return None; }
        let mut next = [[0.0; 2]; 120];
        for (dst, frame) in next.iter_mut().zip(&self.frames) {
            if frame.iter().any(|v| !v.is_finite() || v.abs() > 16.0) { return None; }
            *dst = *frame;
        }
        Some(next)
    }

    fn pull(&mut self,l:&mut [f32],r:&mut [f32]){
        let n=l.len();
        self.quantum=n;
        self.output+=n as u64;
        l.fill(0.0); r.fill(0.0);
        if self.last.is_some_and(|t|t.elapsed().as_millis()>250) {
            self.frames.clear(); self.primed=false; self.last=None;
        }
        let target=(n*2).min(MAX);
        if !self.primed && self.frames.len()<target {return;}
        self.primed=true;
        if self.frames.len()>(3*n).max(2048) {
            let discard=self.frames.len()-target;
            self.frames.drain(..discard);
            self.dropped+=discard as u64;
        }
        let available = self.frames.len();
        for (left,right) in l.iter_mut().zip(r.iter_mut()) {
            let Some([a,b])=self.frames.pop_front() else {
                self.waiting=Some(std::time::Instant::now());
                self.missing+=(n-available) as u64;
                self.short+=1; self.primed=false;break
            };
            *left=a; *right=b;
        }
    }
}
type Shared=Rc<RefCell<Queue>>;
struct Stream {
    _listener:Box<dyn std::any::Any>,
    _stream:StreamRc,
}
pub struct PrototypeFilter {
    _input:Stream,
    _output:Stream,
    queue:Shared,
}
fn open(core:&CoreRc,input:bool)->anyhow::Result<StreamRc>{
    let name=if input {"onevolume-input"} else {"onevolume-output"};
    let mut props=pipewire::properties::properties! {
        "node.name" => name,
        "onevolume.instance" => super::selective::instance(),
        "node.group" => super::selective::instance(),
        "node.autoconnect" => "false",
        "node.latency" => "512/48000",
        "media.type" => "Audio",
        "media.category" => "Playback",
        "audio.channels" => "2",
        "audio.position" => "[ FL FR ]",
    };
    if input {
        props.insert("media.class","Audio/Sink");
        props.insert("node.description","OneVolume Input");
        props.insert("node.virtual","true");
        props.insert("priority.session","1");
    } else {
        props.insert("media.class","Stream/Output/Audio");
        props.insert("node.description","OneVolume Output");
        props.insert("media.name","OneVolume processed stereo");
        props.insert("node.passive","false");
    }
    Ok(StreamRc::new(core.clone(),name,props)?)
}
fn connect(s:&StreamRc,dir:Direction)->anyhow::Result<()> {
    let mut info=AudioInfoRaw::new();
    info.set_channels(2); info.set_format(AudioFormat::F32LE); info.set_rate(48000);
    let obj=Object{type_:libspa::utils::SpaTypes::ObjectParamFormat.as_raw(),
        id:ParamType::EnumFormat.as_raw(),properties:info.into()};
    let bytes=PodSerializer::serialize(std::io::Cursor::new(Vec::new()),&Value::Object(obj))
        .map_err(|_| anyhow::anyhow!("stereo format serialization failed"))?.0.into_inner();
    let pod=Pod::from_bytes(&bytes).ok_or_else(||anyhow::anyhow!("invalid format"))?;
    s.connect(dir,None,StreamFlags::MAP_BUFFERS,&mut [pod])?;
    Ok(())
}
fn rms(l:&[f32],r:&[f32])->f32{
    let power=|x:&[f32]| x.iter().map(|v|v*v).sum::<f32>()/x.len().max(1) as f32;
    10.0*power(l).max(power(r)).max(1e-18).log10()
}
fn process_enabled(p:&mut AudioProcessor,was_on:&mut bool,on:bool,l:&mut [f32],r:&mut [f32], queue: &Queue) {
    if *was_on && !on { *p=AudioProcessor::new(48000.0); }
    *was_on=on;
    if on {
        if let Some(next) = queue.preview() {
            p.process_preview(l,r,&next);
        } else {
            p.process_stereo(l,r);
        }
    }
}

impl PrototypeFilter {
    pub fn report(&self) -> String {
        let mut q=self.queue.borrow_mut();
        let line=format!("OV-Q frames={} queued_ms={:.2} peak_ms={:.2} block={} in={} out={} short_reads={} dropped_frames={} refill_le100ms={} refill_gt100ms={} pending_refill={} missing_at_short={}",
            q.frames.len(), q.frames.len() as f32/48.0,q.peak as f32/48.0,q.quantum,q.input,q.output,q.short,q.dropped,q.fast_refills,q.slow_refills,q.waiting.is_some(),q.missing);
        q.peak=q.frames.len();
        line
    }
    pub fn new(_mainloop:&MainLoopRc,core:&CoreRc,
        loudness:Arc<AtomicU32>,gain:Arc<AtomicU32>,limiter:Arc<AtomicU32>,out_db:Arc<AtomicU32>,
        enabled:Arc<AtomicBool>,
        #[cfg(all(feature="deep-filter-rt",feature="ndarray",feature="rtrb"))]
        _neural:Arc<[std::sync::atomic::AtomicU64;12]>,
    )->anyhow::Result<Self>{
        let queue=Rc::new(RefCell::new(Queue::new()));
        let writer=queue.clone();
        let reader=queue.clone();
        let playback=open(core,false)?;
        let mut was_on=false;
        let mut processor=AudioProcessor::new(48000.0);
        let mut meter=InputObserver::new(48000.0);
        let mut left=vec![0.0f32;MAX];
        let mut right=vec![0.0f32;MAX];
        let out_listener=playback.add_local_listener_with_user_data(())
            .param_changed(|_,_,id,pod|{
                if id==ParamType::Format.as_raw() {
                    if let Some(p)=pod {
                        let mut a=AudioInfoRaw::new();
                        if a.parse(p).is_ok(){ eprintln!("OV-ROUTE output {:?} {}ch {} Hz",a.format(),a.channels(),a.rate()); }
                    }
                }
            })
            .process(move |s,_|{
                let Some(mut buf)=s.dequeue_buffer() else{return};
                let requested=buf.requested() as usize;
                let Some(data)=buf.datas_mut().first_mut() else{return};
                let Some(bytes)=data.data() else{return};
                let n=MAX.min(bytes.len()/8).min(if requested==0 {512} else {requested});
                let l=&mut left[..n]; let r=&mut right[..n];
                if n>0 {
                    reader.borrow_mut().pull(l,r);
                    AudioProcessor::clean_samples(l,r);
                    loudness.store(rms(l,r).to_bits(),Ordering::Relaxed);
                    meter.observe(l,r);
                    let on=enabled.load(Ordering::Relaxed) && !super::selective::route_bypass();
                    process_enabled(&mut processor,&mut was_on,on,l,r,&reader.borrow());
                    gain.store(if on {processor.current_gain_db().to_bits()} else {0},Ordering::Relaxed);
                    limiter.store(if on {processor.limiter_gain_db().to_bits()} else {0},Ordering::Relaxed);
                    out_db.store(rms(l,r).to_bits(),Ordering::Relaxed);
                    for (i,f) in bytes[..n*8].chunks_exact_mut(8).enumerate(){
                        f[..4].copy_from_slice(&l[i].to_le_bytes());
                        f[4..].copy_from_slice(&r[i].to_le_bytes());
                    }
                }
                let c=data.chunk_mut();
                *c.offset_mut()=0;
                *c.size_mut()=(n*8) as u32;
                *c.stride_mut()=8;
            }).register();
        connect(&playback,Direction::Output)?;
        let output=Stream{_listener:Box::new(out_listener),_stream:playback};
        let capture=open(core,true)?;
        let in_listener=capture.add_local_listener_with_user_data(())
            .param_changed(|_,_,id,pod|{
                if id==ParamType::Format.as_raw() {
                    if let Some(p)=pod {
                        let mut a=AudioInfoRaw::new();
                        if a.parse(p).is_ok(){ eprintln!("OV-ROUTE input {:?} {}ch {} Hz",a.format(),a.channels(),a.rate()); }
                    }
                }
            })
            .process(move |s,_|{
                let Some(mut buf)=s.dequeue_buffer() else{return};
                let Some(data)=buf.datas_mut().first_mut() else{return};
                let off=data.chunk().offset() as usize;
                let size=data.chunk().size() as usize;
                let Some(bytes)=data.data() else{return};
                if let Some(pcm)=bytes.get(off..off.saturating_add(size)){
                    if !pcm.is_empty(){writer.borrow_mut().push(pcm);}
                }
            }).register();
        connect(&capture,Direction::Input)?;
        Ok(Self{_input:Stream{_listener:Box::new(in_listener),_stream:capture},_output:output,queue})
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test] fn stereo_and_prime(){
        let mut q=Queue::new();
        let f=[0.25f32.to_le_bytes(),(-0.5f32).to_le_bytes()].concat();
        let (mut l,mut r)=([9.0;2],[9.0;2]);
        q.push(&f.repeat(2));q.pull(&mut l,&mut r);assert_eq!(l,[0.0;2]);
        q.push(&f.repeat(2));q.pull(&mut l,&mut r);assert_eq!(l,[0.25;2]);assert_eq!(r,[-0.5;2]);
        q.pull(&mut l,&mut r);q.pull(&mut l,&mut r);assert_eq!(q.short,1);
    }
    #[test] fn bypass_discards_held_boost(){
        let empty = Queue::new();
        let mut p=AudioProcessor::new(48000.0);
        let mut was_on=false;
        for _ in 0..200 {
            process_enabled(&mut p,&mut was_on,true,&mut [0.005;480],&mut [0.005;480],&empty);
        }
        assert!(p.current_gain_db()>10.0);
        let mut l=[0.2;480];
        let mut r=l;
        process_enabled(&mut p,&mut was_on,false,&mut l,&mut r,&empty);
        assert_eq!(l,[0.2;480]);
        assert_eq!(p.current_gain_db(),0.0);
        let mut a=l;
        let mut b=r;
        AudioProcessor::new(48000.0).process_stereo(&mut a,&mut b);
        process_enabled(&mut p,&mut was_on,true,&mut l,&mut r,&empty);
        assert_eq!((l,r),(a,b));
    }
    #[test]
    fn preview_preserves_queue_and_requires_complete_valid_audio() {
        let mut q = Queue::new();
        let frame = [0.25f32.to_le_bytes(), (-0.5f32).to_le_bytes()].concat();
        q.push(&frame.repeat(240));
        assert!(q.preview().is_none());
        let (mut l, mut r) = ([0.0; 120], [0.0; 120]);
        q.pull(&mut l, &mut r);
        assert_eq!(q.preview().unwrap(), [[0.25, -0.5]; 120]);
        assert_eq!(q.frames.len(), 120);
        q.frames[0][1] = f32::NAN;
        assert!(q.preview().is_none());
        q.frames.pop_front();
        assert!(q.preview().is_none());
    }

    #[test] fn refill_accounting(){
        let mut q=Queue::new();
        q.push(&[0;40]);
        for _ in 0..3 {q.pull(&mut [0.;2],&mut [0.;2]);}
        assert_eq!((q.short,q.missing),(1,1));
        assert!(q.waiting.is_some());
        q.waiting=Some(std::time::Instant::now()-std::time::Duration::from_secs(1));
        q.push(&[0;32]);
        q.push(&[0;8]);
        assert_eq!((q.fast_refills,q.slow_refills),(0,1));
        assert!(q.waiting.is_none());
    }
    #[test] fn bounded(){
        let mut q=Queue::new();q.push(&vec![0;8*(MAX+10)]);
        assert_eq!(q.frames.len(),MAX);assert_eq!(q.dropped,10);
        q.pull(&mut [0.0;512],&mut [0.0;512]);assert_eq!(q.frames.len(),512);
    }
}
