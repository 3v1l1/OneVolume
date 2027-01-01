"""Exercise the embedded command line with isolated fake PipeWire commands."""
import json
import os
from pathlib import Path
import select
import subprocess
import sys
import tempfile
import unittest
import test_selective

class Worker(unittest.TestCase):
    def test_parent_eof(self):
        obj = test_selective.Routes()
        obj.setUp()
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            (root/"graph").write_text(json.dumps(list(obj.data.values())))
            for name,code in (("pw-dump","print(json.dumps(data))"),("pw-metadata",'''
args = sys.argv[1:]
assert args in (["-n","default","63","target.object","500","Spa:Id"],
                ["-n","default","-d","63","target.object"])
delete = "-d" in args
for item in data:
    if item["id"]==4:
        meta=item["metadata"]
        if delete: meta.pop()
        else: meta.append(dict(subject=63,key="target.object",value=500))
    if item["id"] in (6300,6301):
        item["info"]["props"]["link.input.node"]=51 if delete else 53
open("graph","w").write(json.dumps(data))
open("actions","a").write("clear " if delete else "set ")
''')):
                f = root/name
                f.write_text("#!"+sys.executable+"\nimport sys,json\ndata=json.load(open('graph'))\n"+code)
                f.chmod(0o700)
            code = Path(__file__).with_name("selective.py").read_text()
            with subprocess.Popen([sys.executable,"-I","-u","-c",code,"ov"],
                    cwd=d,env=dict(PATH=d,ONEVOLUME_ROUTING="live"),
                    stdin=subprocess.PIPE,stdout=subprocess.PIPE,bufsize=0) as proc:
                try:
                    proc.stdin.write(b"1")
                    for expected in (b"1;0;VLC;\n",b"1;1;VLC;\n"):
                        self.assertTrue(select.select([proc.stdout],[],[],5)[0])
                        self.assertEqual(proc.stdout.readline(),expected)
                    proc.stdin.close()
                    self.assertEqual(proc.wait(timeout=5),0)
                    self.assertEqual((root/"actions").read_text(),"set clear ")
                finally:
                    if proc.poll() is None:
                        proc.kill()
if __name__=="__main__":
    unittest.main()
