import unittest
from selective import Graph, Router

class Routes(unittest.TestCase):
    def add(self, kind, i, p, **info):
        self.data[i] = dict(type=kind,id=i,info=dict(props=p,**info))
    def link(self,i,target):
        for n in range(2):
            self.add("Link",i*100+n,{"link.output.node":i,"link.input.node":target,
                     "link.output.port":10+n,"link.input.port":20+n},state="active")
    def stream(self,i,name,binary,role="",app_id=""):
        self.add("Node",i,{"application.name":name,"application.id":app_id,
            "application.process.binary":binary,"media.role":role,"client.id":i+100,
            "media.class":"Stream/Output/Audio","object.serial":i+384},
            state="running",params={"Format":[dict(mediaType="audio",mediaSubtype="raw",channels=2)]})
        self.link(i,51)
    def setUp(self):
        self.data = {}
        self.meta = [dict(key="default.audio.sink",value={"name":"alsa_output.a"},subject=0)]
        self.data[4] = dict(type="Metadata",id=4,props={"metadata.name":"default"},metadata=self.meta)
        self.add("Node",51,{"node.name":"alsa_output.a","media.class":"Audio/Sink"})
        self.add("Node",52,{"node.name":"onevolume-output","onevolume.instance":"ov"})
        self.add("Node",53,{"node.name":"onevolume-input","onevolume.instance":"ov","object.serial":500})
        for n,ch in enumerate(("FL","FR")):
            for i in (10,20):
                self.add("Port",i+n,{"audio.channel":ch})
        self.link(52,51)
        self.stream(63,"VLC media player (LibVLC 3.0.24)","vlc.bin","Movie","org.VideoLAN.VLC")
        self.add("Client",163,{"pipewire.access.portal.app_id":"org.videolan.VLC"})
        self.ops = []
        self.r = Router(self.read,self.change)
    def read(self):
        return Graph(self.data.values(),"ov")
    def change(self,key,serial,remove):
        i = int(key[0])
        self.ops.append((i,remove))
        self.meta[:] = [m for m in self.meta if m["subject"]!=i]
        if not remove:
            self.meta.append(dict(key="target.object",subject=i,value=int(serial)))
        self.link(i,51 if remove else 53)
    def tick(self,enabled=True,live=True,t=0):
        return self.r.tick(self.read(),enabled,live,t)
    def test_simultaneous_and_disable(self):
        self.stream(60,"Brave","brave")
        self.assertEqual(self.tick(),[])
        self.assertEqual(self.tick(),["Brave","VLC"])
        self.tick(False)
        self.assertEqual(sorted(self.ops),[(60,False),(60,True),(63,False),(63,True)])
        self.assertTrue(self.read().stereo("63","51"))
    def test_audit(self):
        self.tick(live=False)
        self.assertFalse(self.ops)
    def test_manual_override(self):
        self.tick()
        self.meta[-1]["value"]=777
        self.tick()
        self.tick(False)
        self.assertEqual(self.ops,[(63,False)])
        self.assertEqual(self.meta[-1]["value"],777)
    def test_recycled(self):
        self.tick()
        self.data[63]["info"]["props"]["object.serial"]=999
        self.tick(False)
        self.assertEqual(self.ops,[(63,False)])
    def test_capture(self):
        self.tick()
        self.add("Node",70,{"media.class":"Stream/Input/Audio","client.id":163},state="running")
        self.tick()
        self.assertEqual(self.ops,[(63,False),(63,True)])
    def test_pinned_and_unrelated(self):
        self.meta.append(dict(key="target.node",value=51,subject=63))
        self.stream(65,"Discord","discord")
        self.stream(66,"Brave","brave","Communication")
        self.stream(67,"Chromium","discord")
        self.stream(68,"Videos","")
        self.tick()
        self.assertFalse(self.ops)
    def test_output_loss(self):
        self.tick()
        del self.data[5200]
        self.tick()
        self.assertEqual(self.ops,[(63,False),(63,True)])
    def test_no_output(self):
        self.meta[0]["value"]["name"]="bluez_output.headset"
        self.tick()
        self.assertFalse(self.ops)
    def test_timeout(self):
        self.tick()
        self.link(63,51)
        self.tick(t=3)
        self.tick(t=4)
        self.assertEqual(self.ops,[(63,False),(63,True)])
    def test_flags(self):
        self.data[63]["info"]["props"]["node.dont-move"]=True
        self.tick()
        self.assertFalse(self.ops)
    def test_conflict(self):
        self.data[163]["info"]["props"]["pipewire.access.portal.app_id"]="com.discordapp.Discord"
        self.tick()
        self.assertFalse(self.ops)
    def test_extra_link(self):
        self.data[99]=dict(self.data[6301],id=99)
        self.tick()
        self.assertFalse(self.ops)
    def test_preflight_recheck(self):
        g=self.read()
        self.meta.append(dict(key="target.object",subject=63,value="manual"))
        self.r.tick(g,True,True,0)
        self.assertFalse(self.ops)
    def test_gone(self):
        self.tick()
        del self.data[63]
        self.tick(False)
        self.assertEqual(self.ops,[(63,False)])
        self.assertFalse(self.r.owned)

if __name__=="__main__":
    unittest.main()
