#!/bin/bash
# After smoke.sh on the same VM: swap the fake backend for myna-parakeet
# with its int8 model and check that a synthesized English clip, played on
# the virtual microphone, is transcribed into the field. Nightly: the
# model component is 729 MB.
#
#   real-model.sh OUT store             the store's latest/edge/main build
#   real-model.sh OUT SNAP COMP         a parakeet snap and its int8 component
#
# Needs espeak-ng on the host (tools/speech-clip.py).
set -uo pipefail

here=$(cd "$(dirname "$0")" && pwd)
out=$(cd "$1" && pwd)
art=$out/artifacts
mkdir -p "$art"
vm() { "$here/vm.sh" "$out" "$@"; }
clip=$out/clip.wav
text="The purple elephant ordered seventeen umbrellas."
secs=$(python3 -I "$here/../tools/speech-clip.py" "$clip" 0.5 1.5 "$text" | tail -n1)
failed=0
check() {
    local name=$1; shift
    if vm ssh "$@" >"$art/$name.log" 2>&1; then echo "PASS $name"
    else echo "FAIL $name (see artifacts/$name.log)"; tail -n 5 "$art/$name.log" | sed 's/^/    /'; failed=1; return 1; fi
}

if [ "$2" = store ]; then
    vm put "$clip" "$here/in-vm.sh"
    check parakeet bash /tmp/in-vm.sh parakeet store
else
    vm put "$clip" "$here/in-vm.sh" "$2" "$3"
    check parakeet bash /tmp/in-vm.sh parakeet "$(basename "$2")" "$(basename "$3")"
fi
vm ssh bash /tmp/in-vm.sh mic-stop
check mic-speech bash /tmp/in-vm.sh mic /tmp/clip.wav
# The daemon restart above can take the focus from the field (on a daemon
# without control activation, its shortcut portal dialog): open the field
# again so it has it.
vm ssh systemctl --user stop myna-e2e-field 2>/dev/null
check field-again bash /tmp/in-vm.sh field
# Twice: the first press may only load the model (see dictation_await_recording).
if ! check transcribe bash /tmp/in-vm.sh transcribe elephant "${secs%.*}"; then
    failed=0
    check transcribe-retry bash /tmp/in-vm.sh transcribe elephant "${secs%.*}"
fi
vm shot "$art/real-model.png" || true
exit "$failed"
