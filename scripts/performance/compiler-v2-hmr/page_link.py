"""Link against one already-built wake_dev_server and its matching Cargo target."""
import argparse
import hashlib
import json
import subprocess as sp
from pathlib import Path

p=argparse.ArgumentParser(description=__doc__)
p.add_argument("profile", type=Path, help="Cargo target/release or target/debug")
p.add_argument("output", type=Path)
p.add_argument("--artifacts", type=Path, help="Cargo build --message-format=json output")
args=p.parse_args()
target=args.profile.resolve()
if args.artifacts:
    rows=[json.loads(line) for line in args.artifacts.read_text().splitlines()]
    libs={Path(f).resolve() for r in rows if r.get('target',{}).get('name')=='wake_dev_server'
          for f in r.get('filenames',[]) if f.endswith('.rlib')}
else:
    libs={p.resolve() for p in target.rglob('libwake_dev_server-*.rlib')}
if len(libs) != 1:
    raise ValueError(f"expected one wake_dev_server rlib, found {libs}. Supply --artifacts.")
lib=libs.pop()
if target not in lib.parents:
    raise ValueError(f"mismatched profile {target} and rlib {lib}")
dirs=sorted(target.glob("build/*/*/out"))+sorted(target.glob("build/*/out"))+[target/"deps"]
src=Path(__file__).resolve().with_name('page_probe.rs')
flags=[f'-L{kind}={directory}' for directory in dirs for kind in ('dependency','native')]
sp.run(['rustc','--edition','2024','-Copt-level=3','-Cstrip=symbols',
        *flags,'--extern','wake_dev_server='+str(lib),src,'-o',args.output],check=True)
for item in (lib,src,args.output):
    print(hashlib.sha256(item.read_bytes()).hexdigest(),item)
