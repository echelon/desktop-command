#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
test -x target/release/command-server || { echo 'Build with cargo build --release first' >&2; exit 1; }
dir="$HOME/Library/Application Support/Mozilla/NativeMessagingHosts"
mkdir -p "$dir"
python3 - "$PWD/target/release" "$dir" <<'PY'
import json, pathlib, sys, shlex
name='io.echelon.desktop_command'
release=pathlib.Path(sys.argv[1])
host=release/'desktop-command-firefox'
host.write_text('#!/bin/sh\nexec '+shlex.quote(str(release/'command-server'))+' --firefox-host\n')
host.chmod(0o755)
file=pathlib.Path(sys.argv[2])/(name+'.json')
file.write_text(json.dumps(dict(name=name,description="Desktop Command",path=str(host),
    type="stdio",allowed_extensions=["desktop-command@echelon.local"]),indent=2))
print("Registered",file)
PY
