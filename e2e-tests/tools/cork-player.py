#!/usr/bin/python3
"""Play a WAV in a loop as a PulseAudio client named like an application, and
pause it the way a browser does: corked, the stream stays, nothing flows.

Usage: cork-player.py APP_NAME SINK FILE.wav
  SIGUSR1 corks the stream (a paused video), SIGUSR2 uncorks it.

PipeWire serves it through its pulse protocol: the stream is an
`application.name` APP_NAME output client, as Firefox's is. Stopping a
process (SIGSTOP) is not a pause: the stream keeps running and only
starves, which is a different case.
"""

import ctypes
import signal
import sys
import time
import wave

pa = ctypes.CDLL("libpulse.so.0")
for name, res in (
    ("pa_threaded_mainloop_new", ctypes.c_void_p),
    ("pa_threaded_mainloop_get_api", ctypes.c_void_p),
    ("pa_proplist_new", ctypes.c_void_p),
    ("pa_context_new_with_proplist", ctypes.c_void_p),
    ("pa_context_get_state", ctypes.c_int),
    ("pa_context_connect", ctypes.c_int),
    ("pa_stream_new_with_proplist", ctypes.c_void_p),
    ("pa_stream_connect_playback", ctypes.c_int),
    ("pa_stream_get_state", ctypes.c_int),
    ("pa_stream_writable_size", ctypes.c_size_t),
    ("pa_stream_write", ctypes.c_int),
    ("pa_stream_cork", ctypes.c_void_p),
    ("pa_threaded_mainloop_start", ctypes.c_int),
    ("pa_proplist_sets", ctypes.c_int),
):
    getattr(pa, name).restype = res

CONTEXT_READY, STREAM_READY = 4, 2
S16LE = 3


class SampleSpec(ctypes.Structure):
    _fields_ = [
        ("format", ctypes.c_int),
        ("rate", ctypes.c_uint32),
        ("channels", ctypes.c_uint8),
    ]


app, sink, path = sys.argv[1:4]
with wave.open(path) as clip:
    data = clip.readframes(clip.getnframes())
    spec = SampleSpec(S16LE, clip.getframerate(), clip.getnchannels())

loop = ctypes.c_void_p(pa.pa_threaded_mainloop_new())
props = ctypes.c_void_p(pa.pa_proplist_new())
pa.pa_proplist_sets(props, b"application.name", app.encode())
pa.pa_proplist_sets(props, b"media.name", b"playback")
ctx = ctypes.c_void_p(
    pa.pa_context_new_with_proplist(
        ctypes.c_void_p(pa.pa_threaded_mainloop_get_api(loop)), app.encode(), props
    )
)
pa.pa_context_connect(ctx, None, 0, None)
pa.pa_threaded_mainloop_start(loop)


def wait(state, handle, ready):
    for _ in range(300):
        pa.pa_threaded_mainloop_lock(loop)
        now = state(handle)
        pa.pa_threaded_mainloop_unlock(loop)
        if now == ready:
            return
        if now > ready:
            sys.exit("pulse: not ready")
        time.sleep(0.05)
    sys.exit("pulse: timeout")


wait(pa.pa_context_get_state, ctx, CONTEXT_READY)
pa.pa_threaded_mainloop_lock(loop)
stream = ctypes.c_void_p(
    pa.pa_stream_new_with_proplist(ctx, b"playback", ctypes.byref(spec), None, props)
)
pa.pa_stream_connect_playback(stream, sink.encode(), None, 0, None, None)
pa.pa_threaded_mainloop_unlock(loop)
wait(pa.pa_stream_get_state, stream, STREAM_READY)

corked = [None]


def cork(flag):
    def handler(*_):
        corked[0] = flag

    return handler


signal.signal(signal.SIGUSR1, cork(1))
signal.signal(signal.SIGUSR2, cork(0))

position = 0
while True:
    if corked[0] is not None:
        pa.pa_threaded_mainloop_lock(loop)
        pa.pa_stream_cork(stream, corked[0], None, None)
        pa.pa_threaded_mainloop_unlock(loop)
        corked[0] = None
    pa.pa_threaded_mainloop_lock(loop)
    room = pa.pa_stream_writable_size(stream)
    if room not in (0, 2**64 - 1):
        chunk = data[position : position + room]
        if not chunk:
            position = 0
            chunk = data[:room]
        pa.pa_stream_write(stream, chunk, len(chunk), None, ctypes.c_int64(0), 0)
        position += len(chunk)
    pa.pa_threaded_mainloop_unlock(loop)
    time.sleep(0.02)
