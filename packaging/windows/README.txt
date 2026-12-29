OpenMicro for Windows (x86_64)
==============================

Run:
  Double-click OpenMicro.exe (or run it from a terminal).

Requirements:
  - Windows 10/11 x64
  - A UVC USB camera or microscope (Media Foundation captures it; camera controls
    are read through DirectShow VideoProcAmp / CameraControl properties)
  - Camera privacy setting: Settings > Privacy & security > Camera > allow desktop apps
  - Video recording uses the built-in hardware H.264 encoder (Media Foundation fallback
    to the bundled openh264 software encoder)

Environment variables:
  OPENMICRO_BACKEND=fake     Use the synthetic test-pattern camera
  OPENMICRO_LIBRARY_DIR=...  Override the library folder (default %USERPROFILE%\Pictures\OpenMicro)

Data:
  Library folder: %USERPROFILE%\Pictures\OpenMicro  (configurable in Settings)
  Settings:       %APPDATA%\OpenMicro\settings.json
