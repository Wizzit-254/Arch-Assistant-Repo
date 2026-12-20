Arch Assistant Setup
====================

The setup is split in two parts, exactly like a portable app on a USB stick:

    <AppRoot>\     the application (9.5 GB)
    E:\Arch Setup.exe                                    the installer (2 MB)

Copy BOTH to the target computer. The installer copies the application
folder, prepares the machine, and leaves working desktop shortcuts.

What the installer does
-----------------------

1.  Shows a language picker (8 languages).
2.  Shows the install folder plus the EXACT space required, measured from
    the payload at run time (for example "Space required: 9.47 GB").
3.  Copies the complete Arch-Assistant-App folder byte for byte.
4.  Detects the runtimes that are missing and installs them silently:

        Microsoft Visual C++ 2015-2022
        .NET Framework 4.8
        Python 3.12
        Node.js 20
        Rust

    The installers are bundled in Arch-Assistant-App\_runtime so the whole
    thing works with no internet connection. If a file is missing the
    installer downloads it instead.
5.  Runs setup\Setup-Arch.ps1 -Quick, which writes the machine specific
    %LOCALAPPDATA%\Nue App\config\.env, imports the online access
    credential into this machine's DPAPI store, and creates the desktop
    shortcuts.
6.  Removes the %TEMP% caches it created.

If a runtime needs administrator rights (VC++, .NET, the Node MSI) the
installer relaunches itself elevated once, does the work, and then starts
the application. The user only sees one UAC prompt.


Single-executable layout
------------------------

Each application has one clean entry executable:

    Arch\Arch.exe              -> the Arch desktop app
    Nue\Nue.exe                -> the Nue voice and Cowork assistant

Copy the Arch-Assistant-App folder to any NTFS drive and launch either
executable directly, or run setup\SETUP.cmd once on a new machine to wire
paths, DPAPI credentials, and desktop shortcuts.


Notes
-----

*  The payload cannot be embedded in the installer because it is 9.5 GB and
   FAT32 volumes (USB sticks) cannot hold a file larger than 4 GB. Keeping
   the folder next to the installer solves that.
*  Install to a drive with at least 10 GB free.
*  The Electron window needs NTFS. On FAT32 the bar, the voice and the
   models still work, but Arch.exe itself will not open a window because
   Chromium's sandbox needs NTFS ACLs. Setup-Arch.ps1 warns about this.


The offline brain
-----------------

The local model (luna / mushy / wun in the portable Ollama store) answers
through the engine on 127.0.0.1:9332. Three things make it behave like
the online brain:
1.  Warm-up
    The engine loads the local model into memory in the background as soon
    as it starts, and keeps it hot for 30 minutes (keep_alive). The first
    question pays for loading the weights; every answer after that starts
    straight away. Measured on this machine: the first answer waited
    100 s, the next one 8 s, then 3 s - about 15-28x faster.

2.  The same LaTeX layout as the online brain
    The persona carries the maths rules (inline $...$, display $$...$$ or
    \[...\], \frac \sqrt \sum \int \boxed{} and \begin{aligned}). The
    persona is now applied to the offline model as well, so the offline
    answers use the same commands as the online ones.

    The small local model still slips and writes plain maths now and then
    ("x^2", "(3^3)/3", "sin(x)", "a <= b"). The engine rewrites that into
    the same LaTeX the online brain writes, so both brains look the same on
    screen: \frac, \sqrt, \sum, \int, \lim, \partial, the greek letters,
    \times, \cdot, \pm, \leq, \geq, \neq, \approx and \boxed{}. Maths the
    model already wrote in LaTeX is left alone, and a \frac{...}{...} that
    has no delimiters is given them so that it is shown as maths.

    The rewriting happens while the answer is still being written. A piece
    of maths is only turned into LaTeX once it is finished, so the text
    that has already been sent never has to be taken back. The module that
    does this is src\nue_engine\src\mathfix.rs and it has its own
    tests:

        cargo test --release --manifest-path src\nue_engine\Cargo.toml

3.  The answer streams in
    The model writes the answer piece by piece and every piece is passed on
    to the window as it arrives, so the text appears while it is being
    written instead of all at once at the end. The Arch window reads a
    Server-Sent Events stream; the bar reads newline separated JSON. Both
    are streamed now.


The voice
--------

The bar speaks with the Kokoro neural voice (backend\nue_tts.exe, the voice
bm_daniel). Three things had to be fixed so that it works for every answer:

*  The answers carry LaTeX and markdown, which the voice would read out
   letter by letter ("backslash open paren x superscript two"). The module
   src\nue_tts\src\speakable.rs turns the maths into words ("x
   squared", "27 over 3", "the square root of x") and takes the markdown
   out, before anything is spoken. It also puts back the characters that
   were turned into rubbish on the way here.
*  The Kokoro model only takes a limited number of sounds at a time, so a
   long answer used to be cut off. It is now spoken in several pieces and
   the pieces are joined, so the whole answer is heard.
*  The Kokoro voice is about twice as slow as real time on this machine
   (611 characters take about 23 s to render). The bar gives up after
   NEXUS_TTS_TIMEOUT_S seconds and falls back to the Windows voice, which
   reads the raw text and sounds nothing like Kokoro. The timeout is
   therefore 120 seconds, not 25.
*  The model is now loaded ONCE, into a service that stays running
   (backend\nue_tts.exe serve, http://127.0.0.1:48099). Every request - from
   the bar, from the window or from the engine - asks that service for the
   audio instead of reading 325 MB of weights again. Before, each reply
   loaded the model from scratch: that took several seconds, ran the machine
   out of memory now and then ("bad allocation"), and made the bar give up
   and fall back to the Windows voice.
*  espeak_SetVoiceByName returns the voice NUMBER on success and -1 when the
   voice is unknown. The check was reading any number as a failure, so the
   only voice that worked was the default one and everything else turned the
   neural voice off. The British variant ("en-gb") also crashes inside this
   espeak-ng build, so the default voice is used; the Kokoro voices are
   British anyway and read those phonemes correctly.

The window can also ask for the audio itself: POST /api/tts with
{"text": "..."} on 127.0.0.1:9332 returns the WAV of the spoken answer.

    cargo test --release --manifest-path src\nue_tts\Cargo.toml

The engine source is in src\nue_engine\src\main.rs and the bar's is
in src\nue_brain\src\main.rs. Both are built with cargo:

    cargo build --release --manifest-path src\nue_engine\Cargo.toml
    cargo build --release --manifest-path src\nue_brain\Cargo.toml
    cargo build --release --manifest-path src\nue_tts\Cargo.toml
    cargo build --release --manifest-path src\nue_secure\Cargo.toml

The TTS build needs ORT_SKIP_DOWNLOAD=1, because the ONNX Runtime is
shipped in the folder and does not have to be downloaded.

and the results are copied into backend\.


The optimiser
------------

Ask the bar for a full optimisation ("optimise my PC absolutely") and the
brain runs it: nue_brain calls POST /api/opt/start on the engine and the
engine walks the five stages. The same code serves the online and the
offline brain - the plan is written by the online brain when it can be
reached and by the rule-based planner when it cannot.

    01 ANALYSE   the baseline: disk, memory, processes, startup, services,
                 storage, events, network, thermals, graphics, updates
    02 IDENTIFY  the bottlenecks: every measurement is compared with the
                 healthy limit in optimize.rs (THRESHOLDS)
    03 PLAN      only the fixes that the measurement asked for, each with a
                 rollback, sorted by impact, at most eight steps
    04 EXECUTE   a restore point first, then the allow-listed actions; a
                 change that needs administrator rights asks for it with the
                 Windows prompt, and a registry change is saved first so it
                 can be put back
    05 VERIFY    the same numbers are measured again and the report says
                 plainly whether they improved

The five areas it covers:

    1. Storage and disk cleanup
       The bloated folders are found, the temporary files and the caches are
       cleared, the recycle bin is emptied, Storage Sense is turned on so it
       does not happen again, and the virtual disks of WSL and Docker are
       compacted. The free space is measured before and after.
    2. Memory and startup
       The startup list is audited, the third party launchers are counted,
       and the ones that are not needed are disabled. The free memory and
       the number of startup entries are measured before and after.
    3. Network and latency
       The DNS cache is cleared, and when the resolver that is configured
       answers slowly the adapter is moved to Cloudflare (1.1.1.1) or
       Google (8.8.8.8). The old resolver is saved so it can be put back.
    4. Power, CPU and graphics
       The power plan goes to Best performance, hardware-accelerated GPU
       scheduling is turned on, and the transparency and the animations are
       turned off. Every setting that is changed is saved first.
    5. System integrity and software updates
       SFC and DISM check the core files, the Windows updates that are
       waiting are installed, and the Store apps are updated.

The rules it obeys are in optimize.rs (OPERATIONAL_RULES). The important
ones: the registry is never changed without a backup, personal files are
never deleted, critical Windows processes are never killed, security
features are never disabled, and nothing is reported as an improvement
without the second measurement.

The routes, for the window or for anything else that wants to drive it:

    POST /api/opt/analyse   the baseline and the findings
    POST /api/opt/plan      the plan (never changes anything)
    POST /api/opt/execute   applies a plan {"plan": ..., "allow_risky": true}
    POST /api/opt/start     runs all five stages in the background
    GET  /api/opt/status    the progress of the running job
    GET  /api/opt/history   the journal of every run, with the rollbacks

    cargo test --release --manifest-path src\nue_engine\Cargo.toml


The browser
-----------

Nue drives the real browser. It talks to Chrome or Edge over the DevTools
Protocol, so it can do anything a person can do on a page: open an address,
read what the page says, click a button, fill a form, choose an entry in a
drop-down, tick a box, press a key, scroll, look for a piece of text, wait
for something to appear, list the tabs, close one, go back or forward, take
a screenshot, or run JavaScript in the page.

The browser is opened with a debug port (9333 by default) and its own
profile folder (%LOCALAPPDATA%\Nue\browser-profile), so it can be signed in
and stays signed in. If the bar has already opened it, that browser is used
instead of a second one.

Ask for it in plain words and the bar carries it out:

    open github.com
    search the web for rust macros
    read the page
    click the Sign in button
    type hello world into the search box
    press Enter
    scroll to the bottom
    find the price
    take a screenshot
    what tabs are open

The routes, for the window or for anything else that wants to drive it:

    POST /api/browser/action   {"action": "...", "params": {...}}
    GET  /api/browser/status   is the browser up, and how many tabs

The actions: open, search, read, click, type, press, scroll, find, wait,
select, check, screenshot, tabs, close_tab, switch_tab, back, forward,
reload, js, status, html, links, fields, title, url.

The code is in src\nue_engine\src\browser.rs. It is standard library
only - the WebSocket client, the HTTP calls and the handshake are all
written out, so nothing has to be installed on the machine.

    cargo test --release --manifest-path src\nue_engine\Cargo.toml


The music (Spotify)
-------------------

Nue can play the music and look after the playlists, so the desktop app
does not have to be open:

    play bohemian rhapsody
    what is playing
    pause / resume
    next song / previous song
    volume 40
    turn on shuffle
    repeat this song
    play my workout playlist
    add yesterday to my chill playlist
    create a playlist called focus
    list my playlists
    queue it

One time set-up, by the user:

1.  Make a free app at developer.spotify.com and add
    http://127.0.0.1:9332/spotify/callback as a redirect address.
2.  Paste the client id and the client secret into the Spotify panel of the
    window (the circle in the top bar), or POST them to the engine:
    POST /api/spotify/config {"client_id": "...", "client_secret": "..."}
3.  Press Connect. The browser opens the Spotify sign-in page; allowing it
    gives Nue permission. Spotify sends the browser back to the engine,
    which keeps the token.

The token is written with the Windows DPAPI, so it can only be read by this
user on this machine. It is refreshed on its own.

The routes:

    POST /api/spotify/config    the client id and secret
    POST /api/spotify/connect   the address the user has to open
    GET  /api/spotify/status    is it set up, is it connected
    POST /api/spotify/action    {"action": "...", "params": {...}}
    GET  /spotify/callback      where Spotify sends the user back

The code is in src\nue_engine\src\spotify.rs.

    cargo test --release --manifest-path src\nue_engine\Cargo.toml


Source files
------------

    setup\installer\ArchSetup.iss        the Inno Setup script (installer)
    setup\installer\build_backends.ps1   builds all Rust backends into backend\
    setup\installer\build.ps1            builds the C# installer
    setup\installer\lang\                the language files
    setup\Setup-Arch.ps1                 the machine configuration script
