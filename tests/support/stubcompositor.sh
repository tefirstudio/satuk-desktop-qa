#!/bin/sh
set -eu
runtime=${XDG_RUNTIME_DIR:?}
display=${WAYLAND_DISPLAY:?}
: > "$runtime/$display"
exec sleep 300
