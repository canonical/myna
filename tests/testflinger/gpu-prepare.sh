#!/bin/bash
# Run as root before gpu.sh; job.yaml reboots after it. The gpu-nvidia engines
# need the NVIDIA driver, and the HUD a Wayland compositor, which the lab's
# server image has neither of: install the driver and a headless GNOME Shell
# with the rest of the session the gate drives (PipeWire for the virtual
# microphone, a text editor to type into, espeak-ng for the phrase).
set -eux
export DEBIAN_FRONTEND=noninteractive
apt-get update -q
apt-get install -y -q ubuntu-drivers-common
ubuntu-drivers devices || true
ubuntu-drivers install
apt-get install -y -q gnome-shell mutter-common gnome-text-editor espeak-ng \
    pipewire pipewire-pulse wireplumber pulseaudio-utils pipewire-bin \
    dbus-user-session dbus-x11 libglib2.0-bin
dpkg -l | grep -E '^ii +(nvidia-driver|gnome-shell|mutter) ' || true
