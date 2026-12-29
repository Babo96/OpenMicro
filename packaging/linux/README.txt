OpenMicro for Linux (x86_64)
============================

Run:
  chmod +x openmicro
  ./openmicro

Optional desktop integration:
  mkdir -p ~/.local/bin ~/.local/share/applications ~/.local/share/icons/hicolor/512x512/apps
  cp openmicro ~/.local/bin/openmicro
  cp OpenMicro.desktop ~/.local/share/applications/OpenMicro.desktop
  cp openmicro.png ~/.local/share/icons/hicolor/512x512/apps/openmicro.png

Requirements:
  - A desktop session with X11 or Wayland and OpenGL (for the egui/wgpu-style renderer)
  - Camera access: your user must be in the 'video' group (or have read access to /dev/video*)
  - USB camera controls are accessed through V4L2 (no extra udev rules needed for UVC)
  - Audio is not used

Environment variables:
  OPENMICRO_BACKEND=fake     Use the synthetic test-pattern camera
  OPENMICRO_LIBRARY_DIR=...  Override the library folder (default ~/Pictures/OpenMicro)

Data:
  Library folder: ~/Pictures/OpenMicro  (configurable in Settings)
  Settings:       ~/.config/openmicro/settings.json
