# SPDX-License-Identifier: LGPL-3.0-or-later
"""Read-only access to the pinned 1.21.1 client JAR, the corpus oracle.

The JAR is a user-supplied local input (it is not redistributable), so its path
comes from `MEGU_VANILLA_CLIENT_JAR` or from the standard launcher version
directory. Nothing here writes to it: the archive is opened `r`, members are
read into memory, and the only bytes ever extracted to disk are class files
handed to `javap` by [`bytecode.Bytecode`], which owns its own temp directory.
"""

import hashlib
import json
import os
import zipfile
from pathlib import Path

DEFAULT_JAR_ENV = "MEGU_VANILLA_CLIENT_JAR"
DEFAULT_JAR_PATH = Path.home() / ".minecraft/versions/megu-1.21.1/megu-1.21.1.jar"

#: `assets/minecraft/textures/` — every atlas sprite names a path under it.
TEXTURE_ROOT = "assets/minecraft/textures/"
DATA_ROOT = "data/minecraft/"


class JarError(Exception):
    """The JAR is unusable: absent, not a zip, or missing a required member."""


def default_jar():
    """The pinned JAR this machine is expected to hold, env override first."""
    override = os.environ.get(DEFAULT_JAR_ENV)
    return Path(override) if override else DEFAULT_JAR_PATH


def png_size_of(payload):
    """`(width, height)` from a PNG's IHDR, or None when the bytes are not a PNG.

    Vanilla's atlas loader reads the same header before it slices a sprite, so a
    member that fails this is a texture the game itself would reject.
    """
    if len(payload) < 24 or payload[:8] != b"\x89PNG\r\n\x1a\n":
        return None
    if payload[12:16] != b"IHDR":
        return None
    return int.from_bytes(payload[16:20], "big"), int.from_bytes(payload[20:24], "big")


class Jar:
    """The vanilla client JAR, queried by member path.

    Deliberately narrow: members, JSON, texture headers. A corpus never gets
    the `ZipFile`, so it cannot walk the archive in an order that depends on
    zip internals and it cannot hold the archive open past its own scope.
    """

    def __init__(self, path=None):
        self.path = Path(path) if path is not None else default_jar()
        if not self.path.is_file():
            raise JarError(f"oracle JAR absent: {self.path}")
        try:
            self._zip = zipfile.ZipFile(self.path)
        except (OSError, zipfile.BadZipFile) as error:
            raise JarError(f"oracle JAR unreadable: {self.path}: {error}") from error
        self._names = [name for name in self._zip.namelist() if not name.endswith("/")]
        self._name_set = set(self._names)
        self._sha1 = None

    def close(self):
        self._zip.close()

    def __enter__(self):
        return self

    def __exit__(self, *_exc):
        self.close()
        return False

    @property
    def sha1(self):
        """The pinned digest, computed once and only when a report asks for it."""
        if self._sha1 is None:
            digest = hashlib.sha1()
            with open(self.path, "rb") as handle:
                for block in iter(lambda: handle.read(1 << 20), b""):
                    digest.update(block)
            self._sha1 = digest.hexdigest()
        return self._sha1

    def has(self, member):
        return member in self._name_set

    def members(self, prefix=""):
        """Every member under `prefix`, in sorted archive order."""
        return [name for name in self._names if name.startswith(prefix)]

    def read(self, member):
        if member not in self._name_set:
            raise JarError(f"oracle JAR has no member {member}")
        return self._zip.read(member)

    def json(self, member):
        try:
            return json.loads(self.read(member))
        except json.JSONDecodeError as error:
            raise JarError(f"{member}: invalid JSON: {error}") from error

    def json_members(self, prefix):
        """`[(member, payload)]` for every `.json` member under `prefix`."""
        return [(name, self.json(name)) for name in self.members(prefix) if name.endswith(".json")]

    def texture_stems(self):
        """Every texture stem (`block/stone`) the JAR ships as a PNG."""
        return {
            name[len(TEXTURE_ROOT):-len(".png")]
            for name in self._names
            if name.startswith(TEXTURE_ROOT) and name.endswith(".png")
        }

    def png_size(self, stem):
        """`(width, height)` for a texture stem, or None when it is not a PNG.

        An absent member is a `None`, not an error: the corpora use this as a
        probe ("is this sprite a real texture"), and a missing sprite is
        reported by the sprite check that names it, not as a read failure.
        """
        member = TEXTURE_ROOT + stem + ".png"
        if member not in self._name_set:
            return None
        return png_size_of(self.read(member))

    def version(self):
        """`version.json`: `world_version` is vanilla's `DataVersion`."""
        payload = self.json("version.json")
        if not isinstance(payload, dict):
            raise JarError("version.json: not an object")
        return payload
