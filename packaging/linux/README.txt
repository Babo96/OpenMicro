OpenMicro for Linux
===================

Architectures:
  - OpenMicro-linux-x64.tar.gz    -> x86_64 PCs/laptops
  - OpenMicro-linux-arm64.tar.gz  -> ARM64 (Raspberry Pi 3/4/5, Zero 2 W, other ARM64 Linux)

Run:
  tar -xzf OpenMicro-linux-<arch>.tar.gz
  cd OpenMicro-linux-<arch>
  chmod +x openmicro
  ./openmicro

Raspberry Pi (ARM64)
--------------------
Use a 64-bit Raspberry Pi OS (Bookworm or newer) desktop session with OpenGL on a
Raspberry Pi 3, 4, 5 or Zero 2 W. The x86_64 archive will not run on a Pi; download
OpenMicro-linux-arm64.tar.gz instead.

If the binary reports missing shared libraries (minimal installs), install:
  sudo apt install libudev1 libxkbcommon0 libwayland-client0 libwayland-egl1 \
    libwayland-cursor0 libx11-6 libxcb1 libxcb-render0 libxcb-shape0 \
    libxcb-xfixes0 libgl1 libegl1

Camera access: add your user to the video group, then log out and back in:
  sudo usermod -aG video "$USER"

Best performance: Raspberry Pi 4/5 with the 64-bit desktop. Recording is software
H.264 (openh264) on Linux, which is CPU-heavy on a Pi — use lower resolutions/frame
rates or shorter clips. Linux VA-API/ARM hardware encoding is not implemented yet.

Optional desktop integration:
  mkdir -p ~/.local/bin ~/.local/share/applications ~/.local/share/icons/hicolor/512x512/apps
  cp openmicro ~/.local/bin/openmicro
  cp OpenMicro.desktop ~/.local/share/applications/OpenMicro.desktop
  cp openmicro.png ~/.local/share/icons/hicolor/512x512/apps/openmicro.png

Requirements:
  - A desktop session with X11 or Wayland and OpenGL (for the egui renderer)
  - Camera access: your user must be in the 'video' group (or have read access to /dev/video*)
  - USB camera controls are accessed through V4L2 (no extra udev rules needed for UVC)
  - Audio is not used

Environment variables:
  OPENMICRO_BACKEND=fake     Use the synthetic test-pattern camera
  OPENMICRO_LIBRARY_DIR=...  Override the library folder (default ~/Pictures/OpenMicro)

Data:
  Library folder: ~/Pictures/OpenMicro  (configurable in Settings)
  Settings:       ~/.config/openmicro/settings.json
