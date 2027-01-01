"""Selective routing worker. stdout is reserved for verified UI state."""
import json
import os
import select
import signal
import subprocess
import sys
import time

def log(*args):
    try:
        print("OV-ROUTE", *args, file=sys.stderr, flush=True)
    except OSError:
        pass

# Exact application names plus corroborating identity. No window or media titles.
APPS = [
    ("Brave", ("brave", "brave browser"), ("brave","brave-browser","brave-browser-stable"), "com.brave.browser"),
    ("Firefox", ("firefox","mozilla firefox"), ("firefox","firefox-bin"), "org.mozilla.firefox"),
    ("Chromium", ("chromium",), ("chromium","chromium-browser"), "org.chromium.chromium"),
    ("Google Chrome", ("google chrome",), ("google-chrome","google-chrome-stable"), "com.google.chrome"),
    ("VLC", ("vlc","vlc media player"), ("vlc","vlc.bin"), "org.videolan.vlc"),
    ("Videos", ("videos","totem"), ("totem",), "org.gnome.totem"),
    ("Showtime", ("showtime",), ("showtime",), "org.gnome.showtime"),
    ("mpv", ("mpv",), ("mpv",), "io.mpv.mpv"),
]
FLAGS = ("node.dont-move","node.dont-reconnect","node.dont-fallback","node.exclusive",
         "stream.capture.sink","stream.dont-remix","node.virtual","node.passive")
TARGETS = ("target.object","target.node","node.target")

def props(obj):
    return (obj.get("info") or {}).get("props") or obj.get("props") or {}

def identity(p, clients):
    client = clients.get(str(p.get("client.id")), {})
    def values(*keys):
        return {str(q[k]).lower() for q in (p,client) for k in keys if q.get(k)}
    names = values("application.name")
    bins = values("application.process.binary")
    bins = {"brave" if b == "brave (deleted)" else b for b in bins}
    ids = values("application.id","pipewire.access.portal.app_id","flatpak.app-id")
    roles = values("media.role")
    tokens = {(n,x) for n,g in enumerate((names,bins,ids)) for x in g}
    if p.get("client.id") is not None:
        tokens.add(("client",str(p["client.id"])))
    return names,bins,ids,roles,tokens

def classify(identity_data, recording):
    names,bins,ids,roles,tokens = identity_data
    if tokens & recording:
        return None,"capture"
    if roles - {"movie","music","video","multimedia"}:
        return None,"role"
    if len(names)!=1:
        return None,"name"
    name = next(iter(names))
    if name.startswith("vlc media player (libvlc ") and name.endswith(")"):
        name = "vlc"
    for label,aliases,binaries,app_id in APPS:
        if name not in aliases:
            continue
        allowed = set(binaries)
        if app_id in ids and label in ("Brave","Chromium","Google Chrome"):
            allowed.add("chrome")
        if (ids - {app_id}) or (bins - allowed) or not (ids or bins):
            return None,"identity"
        if os.getenv("OV_PLAYERS_ONLY")=="1" and label in ("Firefox","Brave","Chromium","Google Chrome"):
            return None,"browser"
        return label,"ok"
    return None,"unlisted"

class Graph:
    def __init__(self, data, token, previous=None):
        self.nodes, self.links, self.targets = {}, {}, {}
        clients, ports, infos = {}, {}, {}
        port_props = {}
        self.cookie = None
        default = None
        for obj in data:
            kind = obj["type"].split(":")[-1]
            i = str(obj["id"])
            f = obj.get("info") or {}
            p = props(obj)
            if kind=="Core":
                value=f.get("cookie")
                if str(value).isdecimal():
                    self.cookie=int(value)
            elif kind=="Client":
                clients[i] = p
            elif kind=="Port":
                port_props[i] = p
                ports[i] = p.get("audio.channel") or str(p.get("port.name","")).split("_")[-1]
            elif kind=="Node":
                self.nodes[i],infos[i] = p,f
            elif kind=="Link":
                def ref(k):
                    return str(f.get(k.replace(".","-")+"-id",p.get("link."+k)))
                self.links.setdefault(ref("output.node"),[]).append(
                    (ref("input.node"),ref("output.port"),ref("input.port"),f.get("state")))
            elif kind=="Metadata" and p.get("metadata.name")=="default":
                for m in obj.get("metadata") or []:
                    k,v = m.get("key"),m.get("value")
                    if k=="default.audio.sink":
                        if isinstance(v,str):
                            try:
                                v = json.loads(v)
                            except ValueError:
                                pass
                        default = v.get("name") if isinstance(v,dict) else v
                    if k in TARGETS and v is not None:
                        self.targets.setdefault(str(m.get("subject")),{})[k] = str(v)
        self.ports = ports
        def unique(predicate):
            ids = [i for i,p in self.nodes.items() if predicate(p)]
            return ids[0] if len(ids)==1 else None
        hardware=("alsa_output.","bluez_output.","bluez_sink.")
        self.virtual_default = default=="onevolume-input"
        if self.virtual_default:
            names=[p["node.name"] for p in self.nodes.values()
                   if p.get("media.class")=="Audio/Sink"
                   and str(p.get("node.name","")).startswith(hardware)]
            if previous is not None:
                default=previous if previous in names else None
            else:
                default=names[0] if len(names)==1 else None
        self.sink = unique(lambda p: p.get("node.name")==default and p.get("media.class")=="Audio/Sink"
                           and str(default).startswith(hardware))
        def own(name):
            return unique(lambda p: p.get("node.name")==name and p.get("onevolume.instance")==token)
        self.source = own("onevolume-output")
        self.dest = own("onevolume-input")
        self.serial = str(self.nodes.get(self.dest,{}).get("object.serial",""))
        self.ready = bool(self.serial.isdecimal() and self.sink and self.source
                          and self.stereo(self.source,self.sink))
        self.plan = ""
        if self.source and self.sink and self.dest and self.serial.isdecimal():
            self.plan = self.output_plan(port_props)
        captures = set()
        for i,p in self.nodes.items():
            if p.get("media.class")=="Stream/Input/Audio":
                captures.update(identity(p,clients)[-1])
        self.streams = {}
        for i,p in self.nodes.items():
            if p.get("media.class")!="Stream/Output/Audio" or str(p.get("node.name","")).startswith("onevolume"):
                continue
            serial = str(p.get("object.serial",""))
            if not (i.isdecimal() and serial.isdecimal()):
                continue
            label,reason = classify(identity(p,clients),captures)
            formats = (infos[i].get("params") or {}).get("Format") or []
            pcm = any(isinstance(x,dict) and x.get("mediaType")=="audio" and x.get("mediaSubtype")=="raw"
                      and str(x.get("channels"))=="2" for x in formats)
            running = infos[i].get("state")=="running"
            if any(k in p for k in TARGETS) or any(str(p.get(k,"false")).lower() not in ("0","false","off","no") for k in FLAGS):
                label,reason = None,"protected"
            elif label and running and not pcm:
                label,reason = None,"format"
            self.streams[i,serial] = label,reason,running

        # Mixed audio cannot be separated at the sink. Pass it through
        # whenever an excluded source is still attached, even on one channel.
        eligible={key[0] for key,(label,_,_) in self.streams.items() if label}
        self.bypass=self.virtual_default or bool(self.dest and any(
            node not in eligible and any(dest==self.dest and state=="active"
                                        for dest,_,_,state in links)
            for node,links in self.links.items()))

    def output_plan(self, port_props):
        # Only request a pair on our own output. Never repair someone else's wiring.
        if self.source in self.targets or any(k in self.nodes[self.source] for k in TARGETS):
            return ""
        endpoints = [self.source,self.sink]
        for node,direction in ((self.source,"out"),(self.sink,"in")):
            for channel in ("FL","FR"):
                matches = [i for i,p in port_props.items() if str(p.get("node.id"))==node
                           and p.get("port.direction")==direction and self.ports[i]==channel]
                if len(matches)!=1:
                    return ""
                endpoints.extend(matches)
        if not all(x.isdecimal() for x in endpoints):
            return ""
        links = self.links.get(self.source,[])
        expected = {(self.sink,endpoints[2],endpoints[4]),(self.sink,endpoints[3],endpoints[5])}
        if links and (len(links)!=2 or {(j,a,b) for j,a,b,_ in links}!=expected):
            return ""
        # A complete external pair is observed, never duplicated.
        return ("keep" if links else "make")+":"+ ",".join(endpoints)

    def stereo(self,i,dest):
        links = self.links.get(i,[])
        return (len(links)==2 and all(j==dest and state=="active" for j,a,b,state in links)
                and {(self.ports.get(a),self.ports.get(b)) for j,a,b,state in links}=={("FL","FL"),("FR","FR")})

def snapshot():
    # A second JSON document may be a delta. Reacquire an unambiguous full graph.
    for attempt in range(2):
        try:
            data = json.loads(subprocess.check_output(["pw-dump"],timeout=2))
            if isinstance(data,list):
                return data
        except (json.JSONDecodeError,subprocess.SubprocessError,OSError):
            pass
        time.sleep(.04*(attempt+1))
    raise RuntimeError("No consistent PipeWire snapshot after two attempts")

def read_graph(token):
    return Graph(snapshot(),token)

def report(g,active,connect):
    detected = sorted({label for label,_,running in g.streams.values() if label and running})
    fields=[str(int(g.ready)),str(0 if g.bypass else len(active)),", ".join(detected),g.plan if connect else ""]
    if g.bypass:
        fields.append("bypass")
    return ";".join(fields)

def write(key, serial, remove=False):
    cmd = ["pw-metadata","-n","default"]
    if remove:
        cmd.append("-d")
    cmd.extend([key[0],"target.object"])
    if not remove:
        cmd.extend([serial,"Spa:Id"])
    subprocess.run(cmd,check=True,timeout=2,stdout=subprocess.DEVNULL)

# Remember only verified stereo paths in this user's PipeWire session.
# A matching old target by itself is insufficient evidence for a move.
class History:
    def __init__(self, path, session):
        self.path, self.session = path, session
        self.records = {}
        try:
            with open(path) as f:
                data = json.load(f)
            if isinstance(data, dict) and data.get("session")==session and isinstance(data.get("routes"),dict):
                self.records = data["routes"]
        except (OSError, ValueError):
            pass

    def save(self, records):
        if records == self.records:
            return
        import tempfile
        try:
            with tempfile.NamedTemporaryFile(mode="w",dir=os.path.dirname(self.path),delete=False) as f:
                try:
                    json.dump(dict(session=self.session,routes=records),f)
                    f.flush()
                    os.replace(f.name,self.path)
                finally:
                    if os.path.exists(f.name):
                        os.unlink(f.name)
            self.records = records
        except OSError as exc:
            log("history unavailable",str(exc))

    def update(self,g):
        records = {}
        for key,(label,reason,running) in g.streams.items():
            name = "/".join(key)
            target = g.targets.get(key[0],{})
            if reason=="format":
                old=self.records.get(name)
                if isinstance(old,list) and len(old)==4 and old[3]==target:
                    records[name]=old
                continue
            if not label or reason!="ok" or len(target)!=1:
                continue
            if running and g.ready and g.dest and g.stereo(key[0],g.dest) and (
                target=={"target.node":g.dest} or target=={"target.object":g.serial}):
                records[name]=[label,g.dest,g.serial,target]
            else:
                old=self.records.get(name)
                if isinstance(old,list) and len(old)==4 and old[0]==label and old[3]==target:
                    records[name]=old
        self.save(records)

    def stale(self,g,key):
        label,reason,running=g.streams.get(key,(None,None,False))
        old=self.records.get("/".join(key))
        if not (g.ready and g.dest and label and reason=="ok" and running and
                g.stereo(key[0],g.sink) and isinstance(old,list) and len(old)==4):
            return None
        app,node,serial,target=old
        if (app!=label or not all(isinstance(v,str) and v.isdecimal() for v in (node,serial))
            or serial==g.serial or target!=g.targets.get(key[0]) or
            any(str(p.get("object.serial"))==serial for p in g.nodes.values())):
            return None
        if target=={"target.node":node} and node not in g.nodes:
            return "target.node"
        if target=={"target.object":serial}:
            return "target.object"
        return None

class SessionChanged(Exception):
    pass

class CheckedReader:
    def __init__(self,read):
        self.read=read
        self.started=False
        self.cookie=None

    def __call__(self):
        g=self.read()
        if self.started and g.cookie!=self.cookie:
            raise SessionChanged("PipeWire server changed")
        self.started=True
        self.cookie=g.cookie
        return g

def history_for_session(cookie):
    if cookie is None:
        return None
    directory=os.getenv("XDG_RUNTIME_DIR")
    if not directory or os.getenv("PIPEWIRE_REMOTE","pipewire-0")!="pipewire-0":
        return None
    try:
        st=os.stat(os.path.join(os.getenv("PIPEWIRE_RUNTIME_DIR") or directory,"pipewire-0"))
        return History(os.path.join(directory,"onevolume-verified-v2.json"),
                       [st.st_dev,st.st_ino,st.st_ctime_ns,cookie])
    except OSError:
        return None

def clear_previous(key,field):
    subprocess.run(["pw-metadata","-n","default","-d",key[0],field],
                   check=True,timeout=2,stdout=subprocess.DEVNULL)

class Router:
    def __init__(self, read, change, history=None, clear=clear_previous):
        self.history,self.clear=history,clear
        self.read,self.change = read,change
        self.owned = {}
        self.set_attempts = {}
        self.clear_attempts = {}
        self.blocked = set()
        self.unready_since = None
        self.previous = None
        self.seen = {}

    def release(self,key,why):
        serial,_ = self.owned[key]
        g = self.read()
        # Never clear by recycled node number, or clear another user's replacement.
        if key in g.streams and g.targets.get(key[0],{}).get("target.object")==serial:
            self.change(key,serial,True)
            after = self.read()
            if key in after.streams and after.targets.get(key[0],{}).get("target.object")==serial:
                log("withdrawal pending",key)
                return
            log("withdrew target",key,why)
            if key in after.streams and after.streams[key][2]:
                for _ in range(4):
                    if after.stereo(key[0],after.sink) or key not in after.streams:
                        break
                    time.sleep(.08)
                    after = self.read()
                if key in after.streams:
                    log("DIRECT confirmed" if after.stereo(key[0],after.sink) else "DIRECT unconfirmed",key)
        del self.owned[key]

    def tick(self,g,enabled,live,now):
        if self.history and live and not g.virtual_default:
            self.history.update(g)
        state = (g.sink,g.source,g.dest,g.ready,enabled)
        if getattr(self,"last_bypass",False)!=g.bypass:
            log("shared input passthrough",g.bypass)
            self.last_bypass=g.bypass
        if self.previous!=state:
            log("default,output,input,ready,enabled",state)
            self.previous = state
        self.blocked.intersection_update(g.streams)
        self.set_attempts={k:n for k,n in self.set_attempts.items() if k in g.streams}
        self.clear_attempts={k:n for k,n in self.clear_attempts.items()
                             if k in g.streams and k[0] in g.targets}
        self.unready_since = None if g.ready else (now if self.unready_since is None else self.unready_since)
        stranded = self.unready_since is not None and now-self.unready_since>=2
        if live and stranded and g.virtual_default:
            # Do not leave an unusable default sink or guess between devices.
            raise SessionChanged("OneVolume default has no working hardware path")
        if live and g.dest and g.serial.isdecimal() and not g.virtual_default:
            for key,(_,reason,_) in g.streams.items():
                target=g.targets.get(key[0],{})
                ours={"target.node":g.dest,"target.object":g.serial,"node.target":g.dest}
                if (not target or key in self.owned or reason=="protected"
                    or not (stranded or reason in ("capture","role","unlisted","identity","browser"))
                    or not all(ours.get(k)==v for k,v in target.items())):
                    continue
                count=self.clear_attempts.get(key,0)
                if count>=3:
                    continue
                pending=dict(target)
                for field in target:
                    fresh=self.read()
                    if (fresh.cookie!=g.cookie or fresh.dest!=g.dest or fresh.serial!=g.serial
                        or fresh.virtual_default or fresh.sink!=g.sink
                        or fresh.streams.get(key)!=g.streams[key]
                        or fresh.targets.get(key[0])!=pending
                        or (fresh.ready and reason not in ("capture","role","unlisted","identity","browser"))):
                        break
                    self.clear_attempts[key]=count+1
                    try:
                        self.clear(key,field)
                        del pending[field]
                        log("requested release of OneVolume target",key,reason,field)
                    except (OSError,subprocess.SubprocessError) as exc:
                        log("release failed",key,str(exc))
                        break
        if g.virtual_default:
            enabled=False
        # Routing ownership only controls writes. Count actual stereo paths independently.
        observed = {key: label for key,(label,_,running) in g.streams.items()
                    if label and running and g.ready and g.stereo(key[0],g.dest)}
        for key,(serial,deadline) in list(self.owned.items()):
            i = key[0]
            if key not in g.streams:
                log("gone",key)
                del self.owned[key]
                continue
            target = g.targets.get(i,{})
            label,reason,running = g.streams[key]
            if deadline is not None:
                log("pending",key,"expected",g.dest,"serial",serial,
                    "metadata matches",target.get("target.object")==serial,"links",g.links.get(i,[]))
            if target.get("target.object")!=serial:
                log("target changed; yielding",key)
                self.blocked.add(key)
                del self.owned[key]
            elif not enabled or not live or not g.ready or serial!=g.serial or not label or len(target)!=1:
                self.release(key,"disabled, protected or output changed")
            elif not running and deadline is None:
                # Preserve a verified, paused link. A suspended negotiation must time out.
                continue
            elif not running and now < deadline:
                continue
            elif running and g.stereo(i,g.dest):
                if deadline is not None:
                    log("VERIFIED",label,key,"via",g.dest,"to",g.sink)
                self.owned[key] = serial,None
            elif deadline is None or now>=deadline:
                log("route lost or unconfirmed",key)
                self.blocked.add(key)
                self.release(key,"verification failed")
        seen = {}
        for key,(label,reason,running) in g.streams.items():
            i = key[0]
            if key in self.owned or key in self.blocked:
                continue
            if key in observed:
                reason = "already linked to OneVolume (external route)"
            elif i in g.targets:
                reason = "existing target"
            elif label and (not running or not g.stereo(i,g.sink)):
                reason = "waiting for direct stereo"
            seen[key] = (label,reason)
            if self.seen.get(key)!=seen[key]:
                log("policy",key,label or "bypass",reason)
            if os.getenv("OV_DUAL_PROBE")=="1" and label not in ("VLC","Brave","Firefox","Chromium","Google Chrome"):
                continue
            if os.getenv("OV_VLC_PROBE")=="1" and label!="VLC":
                continue
            if self.history and enabled and live and reason=="existing target":
                field=self.history.stale(g,key)
                if field:
                    fresh=self.read()
                    if (not fresh.virtual_default and fresh.serial==g.serial and fresh.sink==g.sink and
                        self.history.stale(fresh,key)==field):
                        count=self.clear_attempts.get(key,0)
                        if count>=3:
                            continue
                        self.clear_attempts[key]=count+1
                        try:
                            self.clear(key,field)
                        except (OSError,subprocess.SubprocessError) as exc:
                            log("previous target removal failed",key,str(exc))
                            if count==2:
                                log("stopping stale target retries",key)
                            continue
                        log("requested obsolete OneVolume target removal",key,field)
                        reason="ok"
            if not (enabled and live and g.ready and reason=="ok" and label):
                continue
            fresh = self.read()
            if (fresh.ready and not fresh.virtual_default and fresh.serial==g.serial and fresh.sink==g.sink and i not in fresh.targets
                and fresh.streams.get(key)==(label,"ok",True) and fresh.stereo(i,g.sink)):
                log("request",label,key,"target serial",g.serial)
                self.owned[key] = g.serial,now+2
                try:
                    self.change(key,g.serial,False)
                except (OSError,subprocess.SubprocessError) as exc:
                    log("route request failed",key,str(exc))
                    n=self.set_attempts.get(key,0)+1
                    self.set_attempts[key]=n
                    after=self.read()
                    if after.targets.get(i,{}).get("target.object")!=g.serial:
                        del self.owned[key]
                        if n>=3 or i in after.targets:
                            self.blocked.add(key)
                        continue
                self.set_attempts.pop(key,None)
        self.seen = seen
        return sorted(observed.values()) if live and enabled else []

def main():
    token = sys.argv[1]
    live = os.getenv("ONEVOLUME_ROUTING")=="live"
    connect = live or os.getenv("ONEVOLUME_ROUTING")=="check"
    log("LIVE" if live else "OUTPUT CHECK" if connect else "AUDIT")
    previous = None
    last_device=None
    def current():
        nonlocal last_device
        g=Graph(snapshot(),token,last_device)
        if not g.virtual_default:
            last_device=g.nodes[g.sink]["node.name"] if g.sink else None
        return g
    checked=CheckedReader(current)
    router = Router(checked,write)
    initialized=False
    failure_start=None
    enabled = False
    signal.signal(signal.SIGINT,signal.SIG_IGN)
    signal.signal(signal.SIGTERM,lambda *_:sys.exit(0))
    try:
        while True:
            if select.select([0],[],[],0.5)[0]:
                buf = os.read(0,4096)
                if not buf or b"q" in buf:
                    break
                enabled = buf[-1:]==b"1"
            try:
                g = router.read()
                if not initialized:
                    if live:
                        router.history=history_for_session(g.cookie)
                    initialized=True
                active = router.tick(g,enabled,live,time.monotonic())
                failure_start=None
            except (OSError,subprocess.SubprocessError,RuntimeError) as exc:
                if failure_start is None:
                    failure_start=time.monotonic()
                log("routing operation failed",str(exc))
                if time.monotonic()-failure_start>=10:
                    raise
                continue
            if previous != (g.plan,g.ready):
                log("output",g.plan or "no matching pair","ready=",g.ready,
                    "links=",g.links.get(g.source,[]))
                previous = (g.plan,g.ready)
            print(report(g,active,connect),flush=True)
    except SessionChanged:
        log("PipeWire instance changed, dropping old route state")
        router.owned.clear()
        raise
    except (BrokenPipeError,KeyboardInterrupt):
        pass
    finally:
        for _ in range(3):
            if not router.owned:
                break
            for key in list(router.owned):
                try:
                    router.release(key,"shutdown")
                except Exception as exc:
                    log("cleanup error",key,str(exc))
            if router.owned:
                time.sleep(.15)
        if router.owned:
            log("CHECK routing manually",list(router.owned))

if __name__=="__main__":
    main()
