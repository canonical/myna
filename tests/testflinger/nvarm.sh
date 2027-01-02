#!/bin/bash
# What an arm64 NVIDIA board (DGX Spark GB10, Jetson AGX Orin) offers Myna's
# gpu-nvidia engine: run as root from a checkout on the machine.
# Facts first, then the published myna-parakeet with its gpu-nvidia component
# from latest/edge/main, modelctl's view of the hardware, the engine switch,
# the CUDA provider and the AppArmor denials. Nothing here fails the job: the
# log is the answer. Installs only Myna snaps, which it removes again.
HERE=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=tests/testflinger/lib.sh
. "$HERE/lib.sh"
lab_setup
say() { echo; echo "== $*"; }
say platform
cat /etc/nv_tegra_release /etc/dgx-release 2>&1 | head -3
tr -d '\0' < /sys/firmware/devicetree/base/model 2>/dev/null; echo
cat /sys/class/dmi/id/product_name 2>/dev/null
free -h
df -h / 2>&1
say nvidia
find /dev -maxdepth 1 \( -name 'nvidia*' -o -name 'nvhost*' -o -name nvmap \) -printf '%M %u %g %p\n' 2>&1 | head -20
nvidia-smi -L 2>&1
nvidia-smi --query-gpu=name,driver_version,compute_cap,memory.total,memory.used --format=csv 2>&1
nvidia-smi -q 2>&1 | grep -i -E 'cuda version|product|architecture|fb memory|total|unified|addressing' | head -12
lsmod | grep -i -E 'nvidia|nvgpu|tegra' | head
dpkg -l | awk '$1 == "ii" && $2 ~ /nvidia|cuda|tegra|l4t/ {print $2, $3}' | head -30
ldconfig -p | grep -E 'libcuda\.so|libcudart|libcudnn|libnvrm' | head
say snapd
snap version
aa-status 2>&1 | head -3
say install
date +%T
timeout 1800 snap install --channel=latest/edge/main myna-parakeet 2>&1 | tail -3
snap info myna-parakeet 2>&1 | sed -n '/^components:/,/^[a-z-]*:/p'
for c in gpu-nvidia model-parakeet-fp32 model-parakeet-int8; do
    echo "-- component $c"
    timeout 1800 snap install --channel=latest/edge/main "myna-parakeet+$c" 2>&1 | tail -2
done
date +%T
snap list --all myna-parakeet 2>&1
snap connections myna-parakeet 2>&1
P=myna-parakeet.parakeet
say modelctl
$P show-machine 2>&1 | head -60
$P show-engine 2>&1 | head -60
$P list-engines 2>&1 | head -30
$P status 2>&1 | head
say switch to the GPU engine
$P use-engine nvidia-gpu --assume-yes --verbose 2>&1 | tail -20
sleep 20
$P status 2>&1 | head
snap services myna-parakeet 2>&1
journalctl -b --no-pager -u snap.myna-parakeet.server | tail -60
say the GPU architectures the CUDA provider carries
rev=$(snap list myna-parakeet 2>/dev/null | awk 'NR == 2 {print $3}')
site=/snap/myna-parakeet/components/$rev/gpu-nvidia/site-packages
nvidia-smi --query-gpu=compute_cap --format=csv,noheader 2>&1
python3 -I - "$site"/onnxruntime/capi/libonnxruntime_providers_cuda.so <<'PY' 2>&1
import re, sys
data = open(sys.argv[1], "rb").read()
print("cubins (sm_NN):", sorted({m.decode() for m in re.findall(rb"sm_\d+a?", data)}))
print("ptx (compute_NN):", sorted({m.decode() for m in re.findall(rb"\.target sm_\d+a?|compute_\d+a?", data)}))
PY
command -v cuobjdump >/dev/null && cuobjdump --list-elf "$site"/onnxruntime/capi/libonnxruntime_providers_cuda.so 2>&1 | sed 's/.*sm_/sm_/' | sort | uniq -c | head
say the CUDA provider, outside confinement
rev=$(snap list myna-parakeet 2>/dev/null | awk 'NR == 2 {print $3}')
site=/snap/myna-parakeet/components/$rev/gpu-nvidia/site-packages
find "$site" -maxdepth 1 -printf '%f\n' 2>&1 | head
find "$site/nvidia" -maxdepth 1 -printf '%f\n' 2>&1 | head -12
file "$site"/onnxruntime/capi/libonnxruntime_providers_cuda.so 2>&1
PYTHONPATH=$site LD_LIBRARY_PATH=$site/nvidia/cu13/lib:$site/nvidia/cudnn/lib \
    /snap/myna-parakeet/current/bin/python3 -c \
    'import onnxruntime as o; print(o.__version__, o.get_available_providers(), o.get_device())' 2>&1 | tail -5
say the engine outside modelctl: latency and WER, GPU against CPU
# modelctl does not offer nvidia-gpu here, so the tree's adapter runs on the
# snap's interpreter and models, as latency.sh's probe does.
TREE=$(cd "$HERE/../.." && pwd)
PY=/snap/myna-parakeet/current/bin/python3
fp32=/snap/myna-parakeet/components/$rev/model-parakeet-fp32
int8=/snap/myna-parakeet/components/$rev/model-parakeet-int8
manifest=$HERE/out/fleurs-smoke/manifest.json
snap stop myna-parakeet.server 2>&1 | tail -1
export PYTHONPATH=$TREE/server/src:$site
export LD_LIBRARY_PATH=$site/nvidia/cu13/lib:$site/nvidia/cudnn/lib
tegrastats --interval 1000 --logfile tegrastats.out 2>/dev/null & TS=$!
nvidia-smi dmon -s mu -d 1 -f dmon.out 2>/dev/null & DM=$!
echo "-- cuda (fp32)"
timeout 1500 $PY "$HERE/gpu_probe.py" --device cuda --model "$fp32" --manifest "$manifest" --clips 24 \
    --texts gpu-texts.json --latencies gpu-latencies.json 2>&1 | tail -25
echo "-- cpu (int8), the same clips"
timeout 1500 $PY "$HERE/gpu_probe.py" --device cpu --model "$int8" --manifest "$manifest" --clips 24 \
    --texts cpu-texts.json --latencies cpu-latencies.json 2>&1 | tail -25
kill $TS $DM 2>/dev/null
tail -3 tegrastats.out dmon.out 2>&1
say denials
journalctl -b --no-pager > journal.log
python3 -I "$HERE/../lib/apparmor_denials.py" journal.log 2>&1 | tail -40
snap remove --purge myna-parakeet 2>&1 | tail -1
say finished
exit 0
