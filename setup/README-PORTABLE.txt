================================================================================
  ARCH / NUE ASSISTANT - MOVING IT TO ANOTHER COMPUTER
================================================================================

  WHAT TO COPY
  -------------
  Copy the WHOLE "Arch-Assistant-App" folder. Everything needed is inside it:
  the Electron app, the Rust backend, the Kokoro voice model, the local Qwen
  model, the LaTeX renderer, the recorded voice pack and the intro clip.

  Keep the folder structure intact - the app finds its files relative to
  its own location, so it can live on a USB stick, D:\, E:\ or anywhere.


  STEP 1 - INSTALL
  -----------------
  Open the "setup" folder and double-click  SETUP.cmd

  It will:
    * check that every model, voice and runtime file is present
    * write the runtime settings for THIS computer
      (the paths in %LOCALAPPDATA%\Nue App\config\.env are machine specific
       and are rewritten with the real folder)
    * import the online access credential so the ONLINE brain (Nemotron) works here
      (the key is encrypted with this machine's own Windows DPAPI, which is
       why it has to be imported once per computer)
    * create the "Arch" and "Nue Assistant" desktop shortcuts
    * run a quick voice test

  Requirements on the new computer: Windows 10/11 and an internet connection
  for the online brain. The offline brain (Qwen3.5-0.8B) works with no
  internet at all.


  STEP 2 - RUN
  -------------
  Arch\Arch.exe      the Arch desktop app
  Nue\Nue.exe        the Nue voice & Cowork bar


  THE TWO BRAINS
  --------------
  There is no "online" entry in the model picker. The picker picks the
  PERSONA (Terra 5.3 / Chen Instruct 3 / Fable 5.1); the provider is
  automatic:

      with internet   -> Nemotron 3.5 Super VL through the online gateway
      without internet -> the local Qwen3.5-0.8B model

  If the online call fails, the engine silently falls back to the local
  model, so a chat never comes back empty.


  THE OFFLINE MODELS
  ------------------
  The offline brains are the real local models, and they travel with this
  folder in ollama\models :

      Terra 5.3         ->  ollama model "luna"   (dolphin-phi 2.7b)
      Chen Instruct 3   ->  ollama model "mushy"  (dolphin-phi 2.7b)
      Fable 5.1         ->  ollama model "wun"    (dolphin-mistral 7b)

  They are created from the Modelfiles in Nue\runtime\models\llm, which
  carry each persona's system prompt - including the author and the Arch
  people knowledge - so the offline brains know the same things as the
  online one.

  If the persona manifests are missing, SETUP.cmd recreates them. If a base
  model is missing too, pull it once with:

      set OLLAMA_MODELS=<this folder>\ollama\models
      ollama\ollama.exe pull dolphin-phi:2.7b-v2.6-q4_K_S
      ollama\ollama.exe pull dolphin-mistral:7b-v2.8-q4_K_S

  A compact bundled model (Qwen3.5-0.8B via Nue\runtime\vision\nue_vision.exe)
  is used on demand for offline vision or as a fallback if Ollama cannot start.

  Set NEXUS_FORCE_OFFLINE=1 in the environment to keep the local brain in
  charge even when the internet is up.


  IF THE ONLINE BRAIN DOES NOT COME UP
  -----------------------------------
  The key is stored per computer. Run SETUP.cmd again, or do it by hand:

      set ONLINE_BOOTSTRAP_KEY=<the key>
      backend\nue_secure.exe bootstrap

  Then check it took:

      backend\nue_secure.exe test


  THE PLAIN-TEXT KEY
  ------------------
  setup\online_bootstrap_key.txt holds the online access credential in plain text so the
  setup can import it. Run  setup\REMOVE-KEY.cmd  once you have set the
  folder up on every machine - the key keeps working on those machines
  because it is already encrypted there with each machine's own DPAPI.


  A NOTE ON THE SECRET
  --------------------
  That key is a plain credential. If this folder is going to someone who
  should not have it, run REMOVE-KEY.cmd and give them the key out of band
  instead (or ask them to paste it into the Settings > Keys panel).


  MADE BY
  -------
  Trevor Mwengi Kising'u - every persona in this app (Terra 5.3, Chen
  Instruct 3, Fable 5.1 and the online Nemotron brain) knows it and will
  say so when asked.

================================================================================
