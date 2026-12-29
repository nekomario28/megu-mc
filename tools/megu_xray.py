#!/usr/bin/env python3
"""Compatibility shim delegating directly to `tools/megu doctor` (single source of truth)."""
from __future__ import annotations

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from megu_cli.main import main

if __name__ == "__main__":
    raise SystemExit(main(["doctor", *sys.argv[1:]]))
