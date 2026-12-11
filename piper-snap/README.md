# myna-piper

Voices for Myna's Read aloud: Piper voice graphs behind `myna-voice-v1`, one
component per voice. No network and no audio access; the Myna daemon plays
what it gets back.

```
./dev/prepare.sh && snapcraft pack
sudo snap install --dangerous myna-piper_*.snap myna-piper+voice-*.comp
sudo snap connect myna:backend myna-piper:provider
sudo snap connect myna-piper:hardware-observe
```

Then choose the voice in the setup, in Myna Settings.
