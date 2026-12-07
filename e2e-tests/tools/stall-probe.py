#!/usr/bin/python3 -I
"""stall-probe.py FILE [MIN_MS]: log every time this guest was not run for MIN_MS (default 40).

A realtime (SCHED_FIFO) timer that asks for a wakeup every 10 ms. Nothing in
the guest outranks it but the kernel, so a wakeup that comes MIN_MS late means
the hypervisor stopped the vCPUs: the runner's host was busy with something
else. run-suite.sh runs it in the VM for every suite, beside cpu-sample.sh, and
inconclusive.py reads the log to tell lost capture the host caused from lost
capture the code did. A line:

    HH:MM:SS.mmm stall NNN ms        (guest wall clock, when the stall began)
"""

import os
import sys
import time

PERIOD = 0.010


def main():
    out = open(sys.argv[1], "a", buffering=1)
    floor = float(sys.argv[2]) / 1000 if len(sys.argv) > 2 else 0.040
    try:
        os.sched_setscheduler(0, os.SCHED_FIFO, os.sched_param(90))
    except OSError as err:
        print(f"# not realtime: {err}", file=out)
    print(
        f"# stall-probe: wakeups every {PERIOD * 1000:.0f} ms, "
        f"logging stalls >= {floor * 1000:.0f} ms",
        file=out,
    )
    due = time.monotonic() + PERIOD
    while True:
        wait = due - time.monotonic()
        if wait > 0:
            time.sleep(wait)
        now = time.monotonic()
        late = now - due
        if late >= floor:
            began = time.time() - late
            stamp = (
                time.strftime("%H:%M:%S", time.localtime(began)) + f".{int(began % 1 * 1000):03d}"
            )
            print(f"{stamp} stall {late * 1000:.0f} ms", file=out)
        due = max(due + PERIOD, now + PERIOD / 2)


if __name__ == "__main__":
    main()
