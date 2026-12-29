<h1>
  <img src="client/data/icons/hicolor/scalable/apps/com.canonical.Myna.Config.svg" width="70" align="absmiddle" alt="Myna Logo">
  Myna 
</h1>

> [!WARNING]
> Myna and several of its features are in heavy development. We are actively
> refining our core concepts, protocols, and specifications, and will likely
> introduce major breaking changes prior to a stable release. Early testing
> and feedback is highly appreciated!

Offline speech-to-text for Ubuntu Desktop. Press a key, speak, and the
transcript is injected into the focused application. Nothing leaves the
machine: inference runs in strictly confined local models deployed as snaps.

The project is named for the [Myna](https://en.wikipedia.org/wiki/Myna), a
bird that listens to and reproduces human speech with striking clarity.

## Install

There's a GUI installer intended for end-users. It's available in a PPA,

```
# TODO: publish to the Ubuntu archive when stable
sudo add-apt-repository ppa:canonical-desktop-team/myna
sudo apt install myna-config
```

Then open Myna Settings: it installs the models and the desktop pieces Myna
needs, and binds the dictation key.

To build the latest **package** locally, run `make build-deb` followed by `sudo apt install ./target/deb/*/myna-config_*.deb`.

To build the latest **binary** locally,

```
# edit ...
workshop exec myna -- bash -lc 'cd /project/client && cargo build --release --locked'
./client/target/release/myna-config
```

## Desktops

| Desktop | Releases | Notes |
|---|---|---|
| Ubuntu (GNOME, Wayland) | 24.04 and later | The pill is a GNOME Shell extension Settings enables. |
| Xubuntu (Xfce, X11) | 24.04 | Settings makes IBus (which myna-config recommends) the input method, effective at next login. |
| Kubuntu (KDE Plasma 6, Wayland) | 26.04 and later | Settings makes IBus (which myna-config recommends) KWin's input method, effective at once. |

Myna types through IBus, or through Fcitx 5 where you run that instead: its
addon comes with myna-config, and your Fcitx 5 input method stays active while
you dictate. If Fcitx 5 was already running when myna-config was installed,
Settings restarts it; on Plasma, log out and back in. Plasma on X11 is best effort; Plasma 5 (Kubuntu 24.04) is
not supported.

## Snapdragon X laptops (NPU)

Parakeet can run on the NPU of a Snapdragon X laptop instead of the CPU. It is
tested on one, a Lenovo IdeaPad Slim 5 with an X1P-42-100, in English. This
needs the install without snaps for now, on an arm64 Linux whose kernel runs
the NPU's firmware (`cat /sys/class/remoteproc/*/name` lists `cdsp`), and two
things Myna cannot ship:

- **FastRPC**, Qualcomm's open source library: build
  [qualcomm/fastrpc](https://github.com/qualcomm/fastrpc) (1.0.10 is tested).
- **The DSP files** (`fastrpc_shell_unsigned_3` and the files beside it) from a
  Windows driver package of the very firmware build your NPU runs. The setup
  command checks them against the firmware and refuses another build's.

```
make install-build         # the packages it needs: .kb/install.md
sudo make install SKIP_BUILD=1 UV="$(command -v uv)"
sudo udevadm control --reload && sudo udevadm trigger
myna-models install model-parakeet-int8
myna-qualcomm-npu-setup --library <dir of libcdsprpc.so> --dsp-files <dir of the DSP files>
systemctl --user daemon-reload
systemctl --user enable --now myna-server@parakeet.socket myna-desktop.service
```

Myna Settings shows the engine in use on the model's page. When the NPU fails
its check, Parakeet runs on the CPU and the page says why.

## Develop

This repository is written to be explored with a coding agent. Point one at
the tree and ask. [`AGENTS.md`](AGENTS.md) is the entry point: it lays out the
architecture and indexes the `.kb/` knowledge documents, and every subsystem
carries its own `AGENTS.md`.

The manual development loop is,

```
# make changes ...
# start a backend
(cd server && uv run myna-server --adapter whisper --model base --socket /tmp/myna.sock) &
# start a client
cd client && cargo run --bin myna -- testbed --socket /tmp/myna.sock --mic
# repeat ...
```

For text injected into the focused app, run the `myna-desktop` daemon instead; see [`client/README.md`](client/README.md).


## Acknowledgements

- Antonio Zugaldia of [SpeedOfSound](https://www.speedofsound.io/), for early
  design discussions and advice.
- Kieirra, author of [Murmure](https://github.com/Kieirra/murmure), for their
  advice on GitHub Discussions and for the ideas and code Myna ported: the
  Parakeet backend's chunked-commit loop and adaptive VAD follow Murmure's, and
  the parakeet snap ships Murmure's int8 ONNX bundle.

## License

AGPL-3.0-or-later. See [`LICENSE`](LICENSE).
