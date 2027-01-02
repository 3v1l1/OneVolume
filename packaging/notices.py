"""Copy licence files for the locked host build, including build dependencies."""
import json
from pathlib import Path
import shutil
import subprocess

def cargo(*args):
    return subprocess.check_output(['cargo', *args], text=True)

dest = Path("notices")
dest.mkdir()
used = set(cargo('tree','--locked','--offline','--prefix','none','--format','{p}',
                 '--edges','normal,build','--no-dedupe').splitlines())
# Cargo marks procedural macro crates in the rendered package name.
used = {entry.removesuffix(' (proc-macro)') for entry in used}
metadata = json.loads(cargo('metadata','--format-version','1','--locked',
                            '--filter-platform','x86_64-unknown-linux-gnu'))
absent = []
for item in metadata['packages']:
    key = item['name'] + ' v' + item['version']
    if key not in used or item['source'] is None:
        continue
    directory = dest / key.replace(' v','-')
    directory.mkdir(parents=True)
    root = Path(item['manifest_path']).parent
    for file in root.iterdir():
        if not file.is_symlink() and file.is_file() and file.name.upper().startswith(('LICENSE','LICENCE','COPYING','NOTICE','UNLICENSE')):
            shutil.copyfile(file, directory / file.name)
    # Upstream rust-bakery/cookie-factory ships LICENSES/MIT.txt outside the crate.
    if key == 'cookie-factory v0.3.3':
        shutil.copyfile(Path(__file__).with_name('cookie-factory-0.3.3-LICENSE'), directory / 'LICENSE')
    if not any(directory.iterdir()):
        absent.append(key)
    used.remove(key)
missing = absent + [s for s in used if not s.startswith('onevolume v')]
if missing:
    raise SystemExit('Unmatched crates: ' + str(missing))
