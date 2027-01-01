import tempfile, unittest
from pathlib import Path
import test_selective
from selective import History,Router
class Restart(unittest.TestCase):
    def setUp(self):
        d=tempfile.TemporaryDirectory()
        self.addCleanup(d.cleanup)
        self.path=str(Path(d.name)/"history")
        self.f=test_selective.Routes()
        self.f.setUp()
        self.f.meta.append(dict(subject=63,key='target.node',value=53))
        self.f.link(63,53)
        self.removed=[]
    def make(self,session=1,record=True):
        f=self.f
        if record:History(self.path,1).update(f.read())
        old=f.data.pop(53)
        f.add('Node',67,dict(old['info']['props'],**{'object.serial':600}))
        f.link(63,51)
        def clear(k,t):
            self.removed.append(t)
            f.meta.pop()
        def move(key,serial,remove):
            f.change(key,serial,remove)
            if not remove:f.link(63,67)
        f.r=Router(f.read,move,History(self.path,session),clear)
    def untouched(self):
        self.f.tick()
        self.assertEqual((self.removed,self.f.ops),([],[]))
    def test_node(self):
        self.make()
        self.f.tick()
        self.assertEqual(self.removed,['target.node'])
        self.assertEqual(self.f.tick(),['VLC'])
    def test_object(self):
        self.f.meta[-1].update(key='target.object',value=500)
        self.make()
        self.f.tick()
        self.assertEqual(self.removed,['target.object'])
        self.assertEqual(self.f.tick(),['VLC'])
    def test_unobserved(self):
        self.make(record=False)
        self.untouched()
    def test_session(self):
        self.make(2)
        self.untouched()
    def test_reused_stream(self):
        self.make()
        self.f.data[63]['info']['props']['object.serial']=999
        self.untouched()
    def test_reused_target(self):
        self.make()
        self.f.add('Node',53,{'object.serial':754})
        self.untouched()
    def test_manual(self):
        self.make()
        self.f.meta[-1]['value']=51
        self.untouched()
    def test_capture(self):
        self.make()
        self.f.add('Node',80,{'media.class':'Stream/Input/Audio','client.id':163},state='running')
        self.untouched()
    def test_disabled(self):
        self.make()
        self.f.tick(False)
        self.f.tick(live=False)
        self.assertFalse(self.removed)
    def test_race(self):
        self.make()
        def changed():
            self.f.meta[-1]['value']=51
            return self.f.read()
        self.f.r.read=changed
        self.untouched()
    def test_failed_clear(self):
        self.make()
        def failed(*args):raise OSError('simulated')
        self.f.r.clear=failed
        self.untouched()
    def test_format_returns(self):
        self.make()
        info=self.f.data[63]['info']
        params=info.pop("params")
        self.untouched()
        info["params"]=params
        self.f.tick()
        self.assertEqual(self.removed,['target.node'])
    def test_format_changed_target(self):
        self.make()
        info=self.f.data[63]['info']
        params=info.pop("params")
        self.f.meta[-1]["value"]=51
        self.untouched()
        info["params"]=params
        self.f.meta[-1]["value"]=53
        self.untouched()
    def test_retry_timeout(self):
        import subprocess
        self.make()
        clear=self.f.r.clear
        def transient(*args):
            self.f.r.clear=clear
            raise subprocess.TimeoutExpired("pw-metadata",2)
        self.f.r.clear=transient
        self.untouched()
        self.f.tick()
        self.assertEqual(self.removed,['target.node'])
        self.assertEqual(self.f.tick(),['VLC'])
    def test_three_only(self):
        self.make()
        attempts=[]
        def broken(*args):
            attempts.append(1)
            raise OSError("fake")
        self.f.r.clear=broken
        for _ in range(8):self.untouched()
        self.assertEqual(len(attempts),3)
    def test_retry_rechecks_choice(self):
        self.make()
        def transient(*args):
            self.f.meta[-1]['value']=51
            raise OSError("fake")
        self.f.r.clear=transient
        self.untouched()
        self.untouched()
        self.assertEqual(self.f.meta[-1]['value'],51)
    def test_cookie(self):
        from selective import CheckedReader,SessionChanged
        self.f.add('Core',0,{},cookie=293383895)
        reader=CheckedReader(self.f.read)
        self.assertEqual(reader().cookie,293383895)
        self.f.data[0]['info']['cookie']=293383896
        with self.assertRaises(SessionChanged):reader()
    def test_cookie_disk(self):
        self.make()
        self.assertTrue(History(self.path,1).records)
        self.assertFalse(History(self.path,2).records)
    def test_false_success(self):
        self.make()
        attempts=[]
        self.f.r.clear=lambda *a:attempts.append(1)
        for _ in range(8):self.untouched()
        self.assertEqual(len(attempts),3)
    def test_set_timeout_no_effect(self):
        import subprocess
        self.make()
        move=self.f.r.change
        def once(*a):
            self.f.r.change=move
            raise subprocess.TimeoutExpired("pw-metadata",2)
        self.f.r.change=once
        self.f.tick()
        self.assertFalse(self.f.r.owned)
        self.f.tick()
        self.assertEqual(self.f.tick(),['VLC'])
    def test_set_timeout_after_success(self):
        import subprocess
        self.make()
        move=self.f.r.change
        def once(*a):
            move(*a)
            raise subprocess.TimeoutExpired("pw-metadata",2)
        self.f.r.change=once
        self.f.tick()
        self.assertEqual(self.f.tick(),['VLC'])
        self.assertEqual(len(self.f.ops),1)

class Exclusions(unittest.TestCase):
    def setUp(self):
        self.f=f=test_selective.Routes()
        f.setUp()
        f.stream(60,"Brave","brave")
        self.cleared=[]
        def clear(key,field):
            self.cleared.append((key,field))
            f.meta[:]=[m for m in f.meta if m.get("subject")!=int(key[0]) or m.get("key")!=field]
            f.link(int(key[0]),51)
        f.r.clear=clear
    def mic(self,state="idle"):
        self.f.add("Node",70,{"media.class":"Stream/Input/Audio","application.process.binary":"brave"},state=state)
    def external(self,field="target.node",value=53):
        self.f.meta.append(dict(subject=60,key=field,value=value))
        self.f.link(60,53)
    def test_idle(self):
        self.mic()
        self.f.tick()
        self.assertEqual(self.f.ops,[(63,False)])
    def test_suspended(self):
        self.f.tick()
        self.mic("suspended")
        self.f.tick()
        self.assertTrue(self.f.read().stereo("60","51"))
        del self.f.data[70]
        self.f.tick()
        self.assertTrue(self.f.read().stereo("60","53"))
    def test_external(self):
        self.external()
        self.mic()
        self.f.tick()
        self.assertEqual(len(self.cleared),1)
        self.assertTrue(self.f.read().stereo("60","51"))
    def test_mono_capture(self):
        self.mic()
        del self.f.data[60]["info"]["params"]
        self.assertEqual(self.f.read().streams["60","444"][1],"capture")
    def test_notification(self):
        self.external("target.object",500)
        self.f.data[60]["info"]["props"]["media.role"]="Notification"
        self.f.tick()
        self.assertEqual(len(self.cleared),1)
    def test_discord(self):
        self.f.stream(60,"Discord","discord")
        self.external()
        self.f.tick()
        self.assertTrue(self.f.read().stereo("60","51"))
    def test_default(self):
        from selective import report
        self.f.meta[0]["value"]["name"]="onevolume-input"
        g=self.f.read()
        self.assertTrue(g.ready and g.bypass)
        self.assertEqual(self.f.tick(),[])
        self.assertFalse(self.f.ops)
        self.assertTrue(report(g,["VLC"],True).endswith(";bypass"))
    def test_default_ambiguous(self):
        from selective import Graph,SessionChanged
        self.f.meta[0]["value"]["name"]="onevolume-input"
        self.f.add("Node",95,{"media.class":"Audio/Sink","node.name":"alsa_output.b","priority.session":"bad"})
        self.assertIsNone(self.f.read().sink)
        self.assertTrue(Graph(self.f.data.values(),"ov","alsa_output.a").ready)
        self.assertIsNone(Graph(self.f.data.values(),"ov","alsa_output.missing").sink)
        self.f.tick()
        with self.assertRaises(SessionChanged):self.f.tick(t=3)
    def test_stranded(self):
        self.external()
        self.f.meta[0]["value"]["name"]="other"
        self.f.tick()
        self.assertFalse(self.cleared)
        self.f.tick(t=2.1)
        self.assertEqual(len(self.cleared),1)
    def test_manual(self):
        self.external()
        self.mic()
        self.f.meta.append(dict(subject=60,key="target.object",value=300))
        self.f.tick()
        self.assertFalse(self.cleared)
    def test_device_change(self):
        self.external()
        self.mic()
        def new():
            self.f.meta[1]["value"]=51
            return self.f.read()
        self.f.r.read=new
        self.f.tick()
        self.assertFalse(self.cleared)
    def test_recycled(self):
        self.external()
        self.mic()
        def new():
            self.f.data[60]["info"]["props"]["object.serial"]=901
            return self.f.read()
        self.f.r.read=new
        self.f.tick()
        self.assertFalse(self.cleared)
    def test_unpinned(self):
        from selective import report
        self.f.link(60,53)
        self.mic()
        g=self.f.read()
        self.assertTrue(g.bypass)
        self.assertEqual(report(g,["VLC"],True).split(";")[1],"0")
    def test_audit(self):
        self.external()
        self.mic()
        self.f.tick(live=False)
        self.assertFalse(self.cleared)

import importlib.util
from unittest.mock import patch, MagicMock
import os
spec=importlib.util.spec_from_file_location("ov_launcher",Path(__file__).resolve().parents[3]/"onevolume.py")
launcher=importlib.util.module_from_spec(spec)
spec.loader.exec_module(launcher)

class RecoveryPolicy(unittest.TestCase):
    def test_browser_bypass(self):
        f=test_selective.Routes()
        f.setUp()
        for i,(name,binary) in enumerate([("Brave","brave"),("Firefox","firefox"),("Chromium","chromium"),("Google Chrome","google-chrome")],80):
            f.stream(i,name,binary)
        with patch.dict(os.environ,OV_PLAYERS_ONLY='1'):
            f.tick()
            self.assertEqual(f.tick(),["VLC"])
            self.assertEqual(f.ops,[(63,False)])

    def test_external_browser_release(self):
        f=test_selective.Routes()
        f.setUp()
        f.stream(80,"Brave","brave")
        f.link(80,53)
        f.r.clear=lambda key,field:f.change(key,None,True)
        f.meta.append(dict(subject=80,key="target.object",value=500))
        with patch.dict(os.environ,OV_PLAYERS_ONLY='1'):
            self.assertTrue(f.read().bypass)
            f.tick()
            self.assertIn((80,True),f.ops)

    def test_replacement(self):
        graph=[dict(type='PipeWire:Interface:Core',info=dict(cookie=24)),
               dict(info=dict(props={'application.name':'WirePlumber'})),
               dict(info=dict(props={'media.class':'Audio/Sink','node.name':'alsa_output.pch'}))]
        self.assertTrue(launcher.replacement_ready(23,graph))
        self.assertFalse(launcher.replacement_ready(24,graph))
        self.assertFalse(launcher.replacement_ready(None,graph))
        for i in range(3):
            self.assertFalse(launcher.replacement_ready(23,graph[:i]+graph[i+1:]))

    def test_only_restart_after_server_change(self):
        message="OV-ROUTE PipeWire instance changed, dropping old route state"
        for code,lines,ready,retry in [(70,[message],True,True),(70,[],True,True),
                (70,[message],False,False),(70,[],False,False),(0,[],True,False),
                (73,[message],True,False),(72,[message],True,False),
                (70,["USER TOGGLE: enabled=false",message],True,False)]:
            child=MagicMock(returncode=code)
            child.stdout.__iter__.return_value=iter(lines)
            with patch.object(launcher.subprocess,'Popen',return_value=child), patch.object(launcher,'atomic'), patch.object(launcher,'say'), patch.object(launcher,'wait_for_server',return_value=ready) as wait:
                if retry:self.assertTrue(launcher.session(True,1))
                elif code:self.assertRaises(RuntimeError,launcher.session,True,1)
                else:self.assertFalse(launcher.session(True,1))
                self.assertEqual(wait.called,code==70 and len(lines)<2)

    def test_server_outage(self):
        core=lambda n:dict(type='PipeWire:Interface:Core',info=dict(cookie=n))
        ready=[core(2),dict(info=dict(props={'application.name':'WirePlumber'})),
               dict(info=dict(props={'media.class':'Audio/Sink','node.name':'alsa_output.pch'}))]
        with patch.object(launcher.subprocess,'check_output',side_effect=[
                launcher.json.dumps([core(1)]),OSError(),'[',launcher.json.dumps([core(2)]),
                launcher.json.dumps(ready)]), patch.object(launcher.time,'sleep'):
            self.assertFalse(launcher.wait_for_server(1))
            self.assertTrue(launcher.wait_for_server(1))
        with patch.object(launcher.time,'monotonic',side_effect=[0,16]):
            self.assertFalse(launcher.wait_for_server(1))

    def test_repeated_replacements(self):
        with patch.object(launcher,'guard'), patch.object(launcher,'say'), patch.object(
                launcher,'preflight',return_value=[]), patch.object(launcher,'cookie',
                side_effect=range(1,10)), patch.object(launcher,'session',
                side_effect=[True,True,False]) as run:
            launcher.run(True)
            self.assertEqual([c.args for c in run.call_args_list],[(True,1),(True,2),(True,3)])
            run.side_effect=None
            run.return_value=True
            with self.assertRaisesRegex(RuntimeError,'keeps restarting'):
                launcher.run(True)
            self.assertEqual(run.call_count,7)

    def test_refill_report(self):
        stats=launcher.Stats()
        stats.feed('OV-Q frames=0 queued_ms=0.00 peak_ms=21.33 short_reads=2 dropped_frames=0 refill_le100ms=1 refill_gt100ms=0 pending_refill=true missing_at_short=800')
        self.assertEqual(stats.short,2)
        self.assertIn("refill_le100ms=1",stats.report(0))
