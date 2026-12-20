"""PyInstaller frozen entrypoint for Nue Desktop Assistant."""
from __future__ import annotations

import sys
from nue_app.main import main

if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
