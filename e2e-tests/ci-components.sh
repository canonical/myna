#!/usr/bin/env bash
# The components of a backend that the e2e jobs sideload beside its snap
# (snapd refuses a store component on a sideloaded revision, so each is the
# branch's own). snaps.yml uploads only these; ci-backends.sh fetches them.
case $1 in
    parakeet) echo model-parakeet-int8 ;;
    whisper) echo model-base ;;
    funasr) echo model-sensevoice ;;
    nemotron) echo model-nemotron-en ;;
    indicconformer) echo model-indicconformer-hi ;;
    translation) echo model-translate-en-es model-translate-en-fr model-translate-zh-hans-en ;;
    piper) echo voice-en-us-ljspeech voice-es-es-davefx voice-fr-fr-siwis ;;
esac
