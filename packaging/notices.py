"""Copy licence files for the locked host build, including build dependencies."""
import json
from pathlib import Path
import shutil
import subprocess
import sys

def cargo(*args):
    return subprocess.check_output(['cargo', *args], text=True)

dest = Path(sys.argv[1])
used = set(cargo('tree','--locked','--offline','--prefix','none','--format','{p}',
                 '--edges','normal,build','--no-dedupe').splitlines())
metadata = json.loads(cargo('metadata','--format-version','1','--locked',
                            '--filter-platform','x86_64-unknown-linux-gnu'))
for item in metadata['packages']:
    key = item['name'] + ' v' + item['version']
    if key not in used or item['source'] is None:
        continue
    directory = dest / key.replace(' v','-')
    directory.mkdir(parents=True)
    root = Path(item['manifest_path']).parent
    for file in root.iterdir():
        if file.is_file() and file.name.upper().startswith(('LICENSE','LICENCE','COPYING','NOTICE','UNLICENSE')):
            shutil.copyfile(file, directory / file.name)
    if not any(directory.iterdir()):
        sys.exit('Missing licence text for ' + key)
    used.remove(key)
missing = [s for s in used if not s.startswith('onevolume v')]
if missing:
    sys.exit('Unmatched crates: ' + str(missing))
