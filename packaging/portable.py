"""Run the bundled engine with the regular launcher's lock and recovery."""
import argparse
from pathlib import Path
import sys

here = Path(__file__).resolve().parent
sys.path.insert(0, str(here))
import onevolume as ov

parser = argparse.ArgumentParser(description="OneVolume portable stereo leveller")
parser.add_argument('--players-only', action='store_true', help='Exclude browsers')
parser.add_argument('--recover-bluetooth', action='store_true', help='Try stereo recovery after a server restart')
parser.add_argument('--restore-stereo', action='store_true', help='Try reconnecting an idle mono Bluetooth speaker once on startup')
args = parser.parse_args()
ov.binary = here / 'onevolume'
try:
    ov.run(args.players_only, args.recover_bluetooth, args.restore_stereo)
except (RuntimeError, OSError, ov.subprocess.SubprocessError) as exc:
    sys.exit(str(exc))
