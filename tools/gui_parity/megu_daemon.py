# SPDX-License-Identifier: LGPL-3.0-or-later
"""Warm persistent Megu Rust GUI Probe launcher & NDJSON client."""
from __future__ import annotations

import json
import os
import subprocess
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[2]
TARGET_DIR = Path("/data/tmp/megu-stepD-target")
BIN_PATH = TARGET_DIR / "dev-iter" / "megu_gui_probe"


def ensure_megu_probe_built() -> Path:
    needs_build = not BIN_PATH.is_file()
    if not needs_build:
        bin_mtime = BIN_PATH.stat().st_mtime
        newest_src = max(
            (p.stat().st_mtime for p in (REPO_ROOT / "client-ui" / "src").rglob("*.rs")),
            default=0.0,
        )
        ui_contract = REPO_ROOT / "core" / "src" / "ui_contract.rs"
        if ui_contract.is_file():
            newest_src = max(newest_src, ui_contract.stat().st_mtime)
        needs_build = newest_src > bin_mtime
    if needs_build:
        env = dict(os.environ)
        env["CARGO_TARGET_DIR"] = str(TARGET_DIR)
        env.pop("RUSTFLAGS", None)
        proc = subprocess.run(
            ["cargo", "build", "--profile", "dev-iter", "-p", "megu-client-ui", "--bin", "megu_gui_probe"],
            cwd=REPO_ROOT,
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        if proc.returncode != 0:
            raise RuntimeError(f"Failed to build megu_gui_probe:\n{proc.stderr}")
    return BIN_PATH


class WarmMeguDaemon:
    """Persistent warm Rust client speaking NDJSON TraceRequest -> CanonicalGuiTrace."""

    def __init__(self) -> None:
        self.bin_path = ensure_megu_probe_built()
        self.proc: subprocess.Popen[str] | None = None
        self.ready_info: dict[str, Any] = {}

    def start(self) -> None:
        if self.proc is not None and self.proc.poll() is None:
            return
        self.proc = subprocess.Popen(
            [str(self.bin_path)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            bufsize=1,
        )
        assert self.proc.stdout is not None
        line = self.proc.stdout.readline()
        if not line:
            err = self.proc.stderr.read() if self.proc.stderr else ""
            raise RuntimeError(f"megu_gui_probe exited before ready:\n{err}")
        self.ready_info = json.loads(line.strip())

    def query(self, req: dict[str, Any]) -> dict[str, Any]:
        self.start()
        assert self.proc is not None and self.proc.stdin is not None and self.proc.stdout is not None
        self.proc.stdin.write(json.dumps(req, separators=(",", ":")) + "\n")
        self.proc.stdin.flush()
        line = self.proc.stdout.readline()
        if not line:
            err = self.proc.stderr.read() if self.proc.stderr else ""
            raise RuntimeError(f"megu_gui_probe EOF:\n{err}")
        return json.loads(line.strip())

    def close(self) -> None:
        if self.proc is not None and self.proc.poll() is None:
            try:
                assert self.proc.stdin is not None
                self.proc.stdin.write('{"cmd":"quit"}\n')
                self.proc.stdin.flush()
                self.proc.wait(timeout=3)
            except Exception:
                self.proc.kill()
        self.proc = None

    def __enter__(self) -> "WarmMeguDaemon":
        self.start()
        return self

    def __exit__(self, *args: Any) -> None:
        self.close()
