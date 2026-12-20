Arch Assistant Setup wizard
===========================

ArchSetup.exe is a small Tor-style setup wizard:

  1. choose the language (8 languages)
  2. choose the install folder (the exact space required is measured from
     the payload at run time, never a rounded "about" figure)
  3. install

The wizard does not contain the 9.5 GB application. The complete
Arch-Assistant-App folder must sit next to the executable:

    E:\Arch Setup.exe
    E:\Arch-Assistant-App\...

This keeps the installer small enough for a FAT32 stick, where a single
file cannot be larger than 4 GB.

During the install the wizard:

  * copies the whole Arch-Assistant-App folder, byte for byte
  * detects and silently installs any missing runtimes:
      - Microsoft Visual C++ 2015-2022
      - .NET Framework 4.8
      - Python 3.12
      - Node.js 20
      - Rust (rustup)
  * runs setup\Setup-Arch.ps1 -Quick, which writes this machine's .env,
    imports the online access credential into the DPAPI store, and creates
    the desktop shortcuts
  * removes the temporary runtime downloads

Build
-----

    powershell -ExecutionPolicy Bypass -File .\build.ps1

The build uses the .NET Framework compiler that ships with Windows, so no
SDK is needed. The result is about 125 KB.

Deploy
------

Copy ArchSetup.exe to the folder that contains Arch-Assistant-App, for
example:

    Copy-Item .\ArchSetup.exe E:\
