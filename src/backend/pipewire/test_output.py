import unittest
from unittest.mock import patch
from selective import report, snapshot
import test_selective

class OutputTests(unittest.TestCase):
    def setUp(self):
        self.o = test_selective.Routes()
        self.o.setUp()
        self.o.stream(62,"Brave","brave")
        for n in (0,1):
            del self.o.data[5200+n]
            for base,node,direction in [(10,52,"out"),(20,51,"in")]:
                self.o.data[base+n]["info"]["props"].update({"node.id":node,"port.direction":direction})

    def test_show_in_audit(self):
        self.assertEqual(report(self.o.read(),[],False),"0;0;Brave, VLC;")

    def test_output_check(self):
        g = self.o.read()
        self.assertFalse(g.ready)
        self.assertEqual(report(g,[],True),"0;0;Brave, VLC;make:52,51,10,11,20,21")
        self.o.link(52,51)
        self.assertEqual(report(self.o.read(),[],True),"1;0;Brave, VLC;keep:52,51,10,11,20,21")

    def test_wrong_sink(self):
        self.o.link(52,99)
        self.assertFalse(self.o.read().plan)

    def test_partial_link(self):
        self.o.link(52,51)
        del self.o.data[5200]
        self.assertFalse(self.o.read().plan)

    def test_pinned_output(self):
        self.o.meta.append(dict(subject=52,key="target.object",value=9))
        self.assertFalse(self.o.read().plan)

    def test_duplicate_port(self):
        self.o.add("Port",42,{"audio.channel":"FR","port.direction":"in","node.id":51})
        self.assertFalse(self.o.read().plan)

    def test_multiple_documents(self):
        with patch("selective.subprocess.check_output",side_effect=[b"[]\n[]",b'[{"id":51}]']):
            self.assertEqual(snapshot(),[{"id":51}])

    def test_vlc_probe(self):
        with patch.dict("os.environ", {"OV_VLC_PROBE":"1"}):
            self.o.link(52,51)
            self.o.tick()
            self.assertEqual(self.o.ops,[(63,False)])
            self.assertEqual(self.o.tick(),["VLC"])
            self.o.tick(False)
            self.assertEqual(self.o.ops,[(63,False),(63,True)])
            self.assertTrue(self.o.read().stereo("62","51"))

    def existing(self):
        self.o.link(52,51)
        self.o.link(63,53)
        self.o.meta.append(dict(subject=63,key="target.node",value=53))
        del self.o.data[62]

    def test_existing_vlc_toggle(self):
        self.existing()
        for enabled,count in [(True,1),(False,0),(True,1)]:
            active = self.o.tick(enabled)
            self.assertEqual(report(self.o.read(),active,True).split(";")[:3],["1",str(count),"VLC"])
            self.assertFalse(self.o.ops)
            self.assertFalse(self.o.r.owned)
            self.assertTrue(self.o.read().stereo("63","53"))

    def test_existing_target_direct(self):
        self.existing()
        self.o.link(63,51)
        self.assertEqual(self.o.tick(),[])
        self.assertFalse(self.o.ops)

    def test_existing_paused(self):
        self.existing()
        self.o.data[63]["info"]["state"]="idle"
        self.assertEqual(self.o.tick(),[])

    def test_existing_partial_or_paused_link(self):
        self.existing()
        self.o.data[6301]["info"]["state"]="paused"
        self.assertEqual(self.o.tick(),[])
        del self.o.data[6301]
        self.assertEqual(self.o.tick(),[])

    def test_existing_output_loss(self):
        self.existing()
        del self.o.data[5201]
        self.assertEqual(self.o.tick(),[])

    def test_existing_audit(self):
        self.existing()
        self.assertEqual(self.o.tick(live=False),[])
        self.assertFalse(self.o.ops)

    def test_dual_probe(self):
        self.o.link(52,51)
        self.o.stream(68,"Discord","discord")
        self.o.stream(69,"mpv","mpv")
        with patch.dict("os.environ",{"OV_DUAL_PROBE":"1","OV_VLC_PROBE":"0"}):
            self.o.tick()
            self.assertEqual(self.o.tick(),["Brave","VLC"])
            self.o.add("Node",90,{"media.class":"Stream/Input/Audio","client.id":162},state="running")
            self.assertEqual(self.o.tick(),["VLC"])
            self.assertTrue(self.o.read().stereo("62","51"))
            self.assertTrue(self.o.read().stereo("68","51"))
            self.assertTrue(self.o.read().stereo("69","51"))
