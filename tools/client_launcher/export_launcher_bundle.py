#!/usr/bin/env python3
"""Export a Prism instance and/or a deterministic Minecraft .mrpack."""

import argparse
import ctypes
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import stat
import sys
import tempfile
import zipfile

from build_integrated_mod import build_jar as build_integrated_jar


HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
ZIP_TIME = (1980, 1, 1, 0, 0, 0)
MINECRAFT = "1.21.1"
MC_VERSIONS = ("1.21.1", "26.3")
BOOTSTRAP_UID = "net.megu.bootstrapper"
BOOTSTRAP_NAME = "Megu"
BOOTSTRAP_VERSION = "1.0.0"
BOOTSTRAP_LIBRARY = f"net.megu:bootstrapper:{BOOTSTRAP_VERSION}"
BOOTSTRAP_JAR = f"bootstrapper-{BOOTSTRAP_VERSION}.jar"
BOOTSTRAP_PATCH = f"{BOOTSTRAP_UID}.json"
MAX_BOOTSTRAP_JAR = 32 * 1024
MESH_ABI = 1
KERNEL_ABI = 1
LOADER_UID = {"fabric": "net.fabricmc.fabric-loader", "neoforge": "net.neoforged"}
LOADER_DEPENDENCY = {"fabric": "fabric-loader", "neoforge": "neoforge"}
MESH_NAME = "libmegu_client_mesh.so"
KERNEL_NAME = "libmegu_kernel.so"
SERVER_NAME = "megu"
CLIENT_NAME = "megu-client"
RUNTIME_DIR = "megu-runtime"
WINDOWS_EXECUTABLE_SUFFIXES = (".exe", ".bat", ".cmd")

# The native client only accepts a runtime root that carries this exact pack.
# Keep in sync with REQUIRED_RUNTIME_ASSETS in client-app/src/integrated.rs;
# the generated 1.21.1 data is Mojang-derived, so bundling it is a local test
# convenience and never a redistribution path (tools/release_bundle.py refuses
# such bundles outright).
REQUIRED_RUNTIME_ASSETS = (
    "block_states_1211.json",
    "blocks_1211.json",
    "block_predicates_1211.bin",
    "block_state_facts_1211.bin",
    "collision_shape_full_1211.bin",
    "mineshaft_support_1211.bin",
    "multiface_support_1211.bin",
    "structure_state_transforms_1211.bin",
    "template_solid_1211.bin",
    "feature_order_1211.json",
    "vanilla_graphics_facts_1211.json",
)


def sha(path, algorithm):
    digest = hashlib.new(algorithm)
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def verify_executable(binary, expected):
    if binary is None:
        return
    if not binary.is_file() or not binary.stat().st_mode & 0o111:
        raise ValueError("--client-bin must be an executable native client")
    if expected is not None and sha(binary, "sha256") != expected.lower():
        raise ValueError("native client SHA-256 mismatch")


def verify_library_abi(library, label, symbol, expected):
    """Load a C library with ctypes and require symbol() to return the expected ABI."""
    if not library.is_file():
        raise ValueError(f"{label} library is missing")
    try:
        handle = ctypes.CDLL(str(library))
        abi = getattr(handle, symbol)
        abi.restype = ctypes.c_uint32
        abi.argtypes = []
        found = abi()
    except (OSError, AttributeError) as error:
        raise ValueError(f"{label} library is not loadable or lacks {symbol}") from error
    if found != expected:
        raise ValueError(f"unsupported {label} C ABI version {found}, expected {expected}")


def verify_mesh_abi(library):
    """The current client-port C ABI exposes megu_mesh_abi_version (v1)."""
    verify_library_abi(library, "mesh", "megu_mesh_abi_version", MESH_ABI)


def verify_kernel_abi(library):
    """The client-kernel C ABI exposes megu_kernel_abi_version (v1)."""
    verify_library_abi(library, "kernel", "megu_kernel_abi_version", KERNEL_ABI)


def missing_runtime_parts(directory):
    """Return the payload pieces the native client requires, in its own order."""
    missing = []
    if not (directory / "config_packets.bin").is_file():
        missing.append("config_packets.bin")
    if not (directory / "datapacks").is_dir():
        missing.append("datapacks/")
    for name in REQUIRED_RUNTIME_ASSETS:
        if not (directory / "assets" / name).is_file():
            missing.append(f"assets/{name}")
    return missing


def runtime_root_defects(directory):
    """Everything that keeps `directory` from serving as a bundled runtime root.

    The native client accepts a root whose `datapacks/` directory merely
    exists, but the per-world link only exposes `datapacks/vanilla`, so a
    bundle without that pack starts a server with no world data.
    """
    defects = missing_runtime_parts(directory)
    if ((directory / "datapacks").is_dir()
            and not (directory / "datapacks" / "vanilla").is_dir()):
        defects.append("datapacks/vanilla/")
    return defects


def verify_server_bin(binary):
    if binary is None:
        return
    if not binary.is_file():
        raise ValueError(f"--server-bin must be an existing file: {binary}")
    if (binary.suffix.lower() not in WINDOWS_EXECUTABLE_SUFFIXES
            and not binary.stat().st_mode & 0o111):
        raise ValueError("--server-bin must be an executable native server")


def verify_runtime_dir(directory):
    if directory is None:
        return
    if not directory.is_dir():
        raise ValueError(f"--runtime-dir must be an existing directory: {directory}")
    defects = runtime_root_defects(directory)
    if defects:
        raise ValueError("--runtime-dir lacks the integrated server runtime payload: "
                         + ", ".join(defects))


def discover_server_bin(repo):
    """Locate a local server executable: MEGU_SERVER_BIN, then this repo's target."""
    configured = os.environ.get("MEGU_SERVER_BIN", "").strip()
    if configured:
        return Path(configured).expanduser()
    for profile in ("release", "debug"):
        candidate = repo / "target" / profile / SERVER_NAME
        if candidate.is_file():
            return candidate
    return None


def discover_runtime_dir(repo):
    """Locate a local runtime payload: MEGU_SERVER_HOME, then this repo root.

    The repository root is the canonical development runtime root
    (`config_packets.bin`, `datapacks/vanilla`, `assets/*_1211.*` generated by
    tools/vanilla_data/gen_vanilla_data.sh).
    """
    configured = os.environ.get("MEGU_SERVER_HOME", "").strip()
    if configured:
        return Path(configured).expanduser()
    return repo if not runtime_root_defects(repo) else None


def native_executable_name(base, binary):
    """Keep the `.exe` suffix the Windows toolchain emits."""
    suffix = ".exe" if binary.name.lower().endswith(".exe") else ""
    return base + suffix


def stage_executable(binary, destination):
    destination.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(binary, destination)
    destination.chmod(0o755)
    return destination


def bundle_runtime_payload(game_dir, runtime_dir, mc_version):
    """Copy the payload into a direct child of `gameDir/megu-runtime/`.

    The native client searches `gameDir`, `gameDir/bin`, `gameDir/megu-runtime`
    and then every direct child of that bundle directory, so a single named
    child keeps the generated data out of Prism's own `assets/` tree.
    """
    root = game_dir / RUNTIME_DIR / f"megu-{mc_version}-local"
    if root.exists():
        shutil.rmtree(root)
    (root / "assets").mkdir(parents=True)
    shutil.copyfile(runtime_dir / "config_packets.bin", root / "config_packets.bin")
    for name in REQUIRED_RUNTIME_ASSETS:
        shutil.copyfile(runtime_dir / "assets" / name, root / "assets" / name)
    shutil.copytree(runtime_dir / "datapacks" / "vanilla", root / "datapacks" / "vanilla")
    return root


def write_text(path, contents):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(contents, encoding="utf-8")


def json_text(value):
    return json.dumps(value, indent=2, ensure_ascii=False) + "\n"


def component_list(loader, loader_version, mc_version=MINECRAFT):
    components = [{"uid": "net.minecraft", "version": mc_version, "important": True}]
    if loader:
        components.append({"uid": LOADER_UID[loader], "version": loader_version})
    return components


def bootstrap_requirements(mc_version):
    return [{"uid": "net.minecraft", "equals": mc_version}]


def bootstrap_patch(mc_version, client_sha256):
    """Prism custom patch: the bootstrapper jar becomes the game mainClass."""
    patch = {
        "formatVersion": 1,
        "uid": BOOTSTRAP_UID,
        "name": BOOTSTRAP_NAME,
        "version": BOOTSTRAP_VERSION,
        "order": 5,
        "requires": bootstrap_requirements(mc_version),
        "mainClass": "net.megu.launcher.Main",
        "libraries": [{"name": BOOTSTRAP_LIBRARY, "MMC-hint": "local",
                       "MMC-filename": BOOTSTRAP_JAR}],
    }
    if client_sha256:
        patch["+jvmArgs"] = [f"-Dmegu.clientSha256={client_sha256.lower()}"]
    return patch


def prism_export(directory, loader, loader_version, name, client_bin, client_sha256,
                 integrated_jar, native_libs, mc_version=MINECRAFT, bootstrap_jar=None,
                 server_bin=None, runtime_dir=None):
    """Write a Prism instance; return the optional native server pieces staged.

    `server_bin` and `runtime_dir` are the local-test escape hatch for
    Select World -> Create&Play: the native client resolves the integrated
    server as an executable beside itself and its generated payload from
    `gameDir/megu-runtime/<bundle>/`, neither of which a release export ships.
    """
    directory.mkdir(parents=True, exist_ok=True)
    staged = {}
    components = component_list(loader, loader_version, mc_version)
    if bootstrap_jar is not None:
        # Prism applies the patch listed in mmc-pack and resolves local JARs
        # directly under libraries/, not under a Maven-style path.
        components.append({
            "uid": BOOTSTRAP_UID,
            "version": BOOTSTRAP_VERSION,
            "cachedName": BOOTSTRAP_NAME,
            "cachedVersion": BOOTSTRAP_VERSION,
            "cachedRequires": bootstrap_requirements(mc_version),
        })
        library = directory / "libraries" / BOOTSTRAP_JAR
        library.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(bootstrap_jar, library)
        patch = directory / "patches" / BOOTSTRAP_PATCH
        write_text(patch, json_text(bootstrap_patch(mc_version, client_sha256)))
        # The bootstrapper stages the native client in gameDir/bin, so the
        # server that Create&Play spawns has to be its sibling there.
        bin_dir = directory / ".minecraft" / "bin"
        if client_bin:
            stage_executable(client_bin,
                             bin_dir / native_executable_name(CLIENT_NAME, client_bin))
        commands = "OverrideCommands=false\n"
    else:
        # Prism's wrapper command needs a fully resolved executable. Double quotes
        # preserve paths containing spaces in Prism's command-line splitter.
        wrapper = directory / "megu-wrapper"
        shutil.copyfile(HERE / "megu-wrapper", wrapper)
        wrapper.chmod(0o755)
        wrapper_command = f'"{wrapper.resolve()}"'
        # The wrapper resolves its client from instance/bin/megu-client, so the
        # server belongs beside that copy.
        bin_dir = directory / "bin"
        if client_bin:
            target = stage_executable(client_bin, bin_dir / CLIENT_NAME)
            wrapper_command += f" --client-sha256 {client_sha256 or sha(target, 'sha256')}"
        elif client_sha256:
            wrapper_command += f" --client-sha256 {client_sha256.lower()}"

        commands = f"OverrideCommands=true\nWrapperCommand={wrapper_command}\n"

    if server_bin is not None:
        staged["server"] = stage_executable(
            server_bin, bin_dir / native_executable_name(SERVER_NAME, server_bin))
    if runtime_dir is not None:
        staged["runtime"] = bundle_runtime_payload(directory / ".minecraft",
                                                   runtime_dir, mc_version)

    write_text(directory / "mmc-pack.json", json_text({
        "formatVersion": 1,
        "components": components,
    }))
    write_text(directory / "instance.cfg", f"[General]\nInstanceType=OneSix\nname={name}\n{commands}")
    if integrated_jar:
        destination = directory / ".minecraft/mods/megu-integrated.jar"
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(integrated_jar, destination)
    for name, library in sorted(native_libs.items()):
        destination = directory / "native" / name
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(library, destination)
    return staged


def zip_entry(archive, name, data, mode=0o644):
    info = zipfile.ZipInfo(name, ZIP_TIME)
    info.create_system = 3
    info.external_attr = (stat.S_IFREG | mode) << 16
    info.compress_type = zipfile.ZIP_DEFLATED
    archive.writestr(info, data, compresslevel=9)


def prism_zip_export(prism_dir, destination):
    """Package a Prism instance directory into a deterministic importable .zip."""
    destination.parent.mkdir(parents=True, exist_ok=True)
    archive_path = destination.resolve()
    with zipfile.ZipFile(destination, "w") as archive:
        for path in sorted(prism_dir.rglob("*")):
            if not path.is_file():
                continue
            # In Prism-only mode the archive is created at the instance root.
            # Exclude it and any stale root ZIPs left by previous exports.
            if ((path.parent == prism_dir and path.suffix.lower() == ".zip")
                    or path.resolve() == archive_path):
                continue
            rel = path.relative_to(prism_dir).as_posix()
            mode = 0o755 if (path.stat().st_mode & 0o111) else 0o644
            zip_entry(archive, rel, path.read_bytes(), mode=mode)
    return destination


def mrpack_export(directory, loader, loader_version, name, version_id, integrated_jar,
                  native_libs, mc_version=MINECRAFT, client_bin=None):
    directory.mkdir(parents=True, exist_ok=True)
    contents = {"overrides/mods/megu-integrated.jar": (integrated_jar.read_bytes(), 0o644)}
    for lib_name, library in native_libs.items():
        contents[f"overrides/megu/native/{lib_name}"] = (library.read_bytes(), 0o644)
    if client_bin is not None:
        exe = ".exe" if client_bin.name.lower().endswith(".exe") else ""
        rel_bin = f"bin/megu-client{exe}"
        contents[f"overrides/{rel_bin}"] = (client_bin.read_bytes(), 0o755)
        cfg = (
            "# Auto-generated by megu export_launcher_bundle.py for Modrinth .mrpack\n"
            "enabled=true\n"
            f"serverBin={rel_bin}\n"
            "world=megu\n"
            "seed=0\n"
        ).encode("utf-8")
        contents["overrides/config/megu-integrated.properties"] = (cfg, 0o644)
    # .mrpack files[] describes downloadable URLs. Local overrides are bundled,
    # so checksums are retained in a namespaced extension instead.
    bundled = {}
    for path, (content, _) in sorted(contents.items()):
        bundled[path.removeprefix("overrides/")] = {
            "hashes": {"sha1": hashlib.sha1(content).hexdigest(),
                       "sha512": hashlib.sha512(content).hexdigest()},
            "fileSize": len(content),
        }
    index = {
        "formatVersion": 1,
        "game": "minecraft",
        "versionId": version_id,
        "name": name,
        "summary": f"megu Integrated Server bridge for Minecraft {mc_version}",
        "files": [],
        "dependencies": {"minecraft": mc_version,
                         LOADER_DEPENDENCY[loader]: loader_version},
        "megu": {"bundledOverrides": bundled},
    }
    destination = directory / f"megu-{mc_version}.mrpack"
    with zipfile.ZipFile(destination, "w") as archive:
        zip_entry(archive, "modrinth.index.json", json_text(index).encode())
        for path, (content, mode) in sorted(contents.items()):
            zip_entry(archive, path, content, mode)
    return destination


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out-dir", type=Path, required=True)
    parser.add_argument("--format", choices=("prism", "mrpack", "modrinth", "all"),
                        default="prism")
    parser.add_argument("--loader", choices=("fabric", "neoforge"))
    parser.add_argument("--loader-version",
                        help="exact Fabric Loader or NeoForge version for this Minecraft release")
    parser.add_argument("--mc-version", choices=MC_VERSIONS, default=MINECRAFT,
                        help="Minecraft release for Prism components and .mrpack dependencies")
    parser.add_argument("--name", help="instance/pack name (default: megu <mc-version>)")
    parser.add_argument("--version-id", default="0.1.0")
    parser.add_argument("--client-bin", type=Path,
                        help="optional native executable to bundle into the Prism instance")
    parser.add_argument("--client-sha256", help="expected SHA-256 of native executable")
    parser.add_argument("--integrated-jar", type=Path,
                        help="existing integrated JAR (otherwise build it for loader packs)")
    parser.add_argument("--mesh-library", type=Path,
                        help="optional client-port cdylib (C ABI v1 required)")
    parser.add_argument("--kernel-library", type=Path,
                        help="optional client-kernel cdylib (C ABI v1 required)")
    parser.add_argument("--include-ffi-libs", action="store_true",
                        help="also bundle the client-port/client-kernel release cdylibs "
                             "(libmegu_client_mesh.so / libmegu_kernel.so) found "
                             "under this repo's target/release dirs - explicit opt-in "
                             "for external JVM FFI consumers; statically linked clients "
                             "never need them, so exports omit them by default")
    parser.add_argument("--bootstrap-jar", type=Path,
                        help="megu-bootstrapper.jar (<32 KiB) for a native Prism "
                             "patches/*.json install (no shell wrapper)")
    parser.add_argument("--prism-zip", action="store_true",
                        help="also emit a deterministic Prism import archive megu-prism-<mc>.zip")
    parser.add_argument("--server-bin", type=Path,
                        help="native megu server executable for Select World -> Create&Play; "
                             "staged beside the Prism client as bin/megu (local test only)")
    parser.add_argument("--runtime-dir", type=Path,
                        help="integrated server runtime payload (config_packets.bin, "
                             "datapacks/vanilla, assets/*_1211.*) to bundle under "
                             ".minecraft/megu-runtime/ (local test only; the payload is "
                             "Mojang-derived, so it must never be redistributed)")
    parser.add_argument("--local-runtime", action="store_true",
                        help="discover the local server executable (MEGU_SERVER_BIN, "
                             "target/release/megu, target/debug/megu) and runtime payload "
                             "(MEGU_SERVER_HOME, repo root) and bundle both into the Prism "
                             "instance; refuses to export when either is missing")
    args = parser.parse_args()
    exporting_mrpack = args.format in ("mrpack", "modrinth", "all")
    if args.name is None:
        args.name = f"megu {args.mc_version}"
    if args.bootstrap_jar is not None and args.format not in ("prism", "all"):
        parser.error("--bootstrap-jar requires --format prism or all")
    local_server = args.local_runtime or args.server_bin or args.runtime_dir
    if local_server and args.format not in ("prism", "all"):
        parser.error("--local-runtime/--server-bin/--runtime-dir require --format prism or all")
    if args.local_runtime and args.mc_version != MINECRAFT:
        parser.error(f"--local-runtime bundles the {MINECRAFT} runtime pack; "
                     f"use --runtime-dir for --mc-version {args.mc_version}")
    if bool(args.loader) != bool(args.loader_version):
        parser.error("--loader and --loader-version must be provided together")
    if exporting_mrpack and not args.loader:
        parser.error(".mrpack requires --loader and --loader-version (Fabric/NeoForge)")
    if args.loader_version and (not re.fullmatch(r"[0-9A-Za-z._+~-]+", args.loader_version)
                                or args.loader_version in (".", "..")):
        parser.error("--loader-version must be a concrete version")
    if not args.name or any(char in args.name for char in "\n\r[]=\\"):
        parser.error("--name must be a single-line instance name")
    if not re.fullmatch(r"[0-9A-Za-z._-]+", args.version_id):
        parser.error("--version-id must be a safe version identifier")
    if args.client_sha256 and not re.fullmatch(r"[0-9a-fA-F]{64}", args.client_sha256):
        parser.error("--client-sha256 must be 64 hexadecimal characters")

    client_bin = args.client_bin.resolve() if args.client_bin else None
    bootstrap_jar = args.bootstrap_jar.resolve() if args.bootstrap_jar else None
    server_bin = args.server_bin.resolve() if args.server_bin else None
    runtime_dir = args.runtime_dir.resolve() if args.runtime_dir else None
    if args.local_runtime:
        if server_bin is None:
            server_bin = discover_server_bin(REPO)
            if server_bin is None:
                parser.error("--local-runtime found no server executable (looked at "
                             "MEGU_SERVER_BIN, target/release/megu, target/debug/megu); "
                             "build it or pass --server-bin")
        if runtime_dir is None:
            runtime_dir = discover_runtime_dir(REPO)
            if runtime_dir is None:
                parser.error("--local-runtime found no complete runtime payload (looked at "
                             "MEGU_SERVER_HOME and the repository root); generate it with "
                             "tools/vanilla_data/gen_vanilla_data.sh or pass --runtime-dir")
    native_libs = {}
    for name, option in ((MESH_NAME, args.mesh_library), (KERNEL_NAME, args.kernel_library)):
        if option:
            native_libs[name] = option.resolve()
    if args.include_ffi_libs:
        # Explicit bulk opt-in: pick up the sibling crates' release cdylibs so
        # release pipelines can bundle the FFI surface without spelling out
        # each path. An explicit --mesh-library/--kernel-library wins, and a
        # missing crate target is skipped rather than failing the export.
        repo = REPO
        for crate, name in (("client-port", MESH_NAME), ("client-kernel", KERNEL_NAME)):
            if name in native_libs:
                continue
            candidate = repo / crate / "target" / "release" / name
            if candidate.is_file():
                native_libs[name] = candidate.resolve()
    integrated_jar = args.integrated_jar.resolve() if args.integrated_jar else None
    try:
        verify_executable(client_bin, args.client_sha256)
        verify_server_bin(server_bin)
        verify_runtime_dir(runtime_dir)
        if MESH_NAME in native_libs:
            verify_mesh_abi(native_libs[MESH_NAME])
        if KERNEL_NAME in native_libs:
            verify_kernel_abi(native_libs[KERNEL_NAME])
        if integrated_jar and not integrated_jar.is_file():
            raise ValueError("--integrated-jar must be an existing JAR")
        if integrated_jar and not args.loader:
            raise ValueError("--integrated-jar requires --loader and --loader-version")
        if bootstrap_jar is not None:
            if not bootstrap_jar.is_file():
                raise ValueError("--bootstrap-jar must be an existing JAR")
            if bootstrap_jar.stat().st_size >= MAX_BOOTSTRAP_JAR:
                raise ValueError("--bootstrap-jar must stay under 32 KiB")
    except (OSError, ValueError) as error:
        parser.error(str(error))

    output = args.out_dir.resolve()
    output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="megu-cf4-") as scratch:
        if args.loader and integrated_jar is None:
            integrated_jar = build_integrated_jar(Path(scratch))
        if args.format in ("prism", "all"):
            prism_dir = output / "prism" if args.format == "all" else output
            staged = prism_export(prism_dir, args.loader, args.loader_version, args.name,
                                  client_bin, args.client_sha256, integrated_jar, native_libs,
                                  mc_version=args.mc_version, bootstrap_jar=bootstrap_jar,
                                  server_bin=server_bin, runtime_dir=runtime_dir)
            print(f"Prism instance: {prism_dir}")
            if "server" in staged:
                print(f"Prism native server: {staged['server']}")
            if "runtime" in staged:
                print(f"Prism server runtime: {staged['runtime']}")
            incomplete = [name for name in ("server", "runtime") if name not in staged]
            if incomplete and (client_bin or server_bin or runtime_dir):
                print("export_launcher_bundle: Select World -> Create&Play needs the native "
                      "megu server beside the client and its runtime payload under "
                      f".minecraft/megu-runtime/; missing {' and '.join(incomplete)} - "
                      "re-run with --local-runtime (or --server-bin/--runtime-dir)",
                      file=sys.stderr)
            if args.prism_zip:
                zip_dest = output / f"megu-prism-{args.mc_version}.zip"
                prism_zip_export(prism_dir, zip_dest)
                print(f"Prism archive: {zip_dest} (sha256={sha(zip_dest, 'sha256')})")
        if exporting_mrpack:
            bundle = mrpack_export(output, args.loader, args.loader_version, args.name,
                                   args.version_id, integrated_jar, native_libs,
                                   mc_version=args.mc_version, client_bin=client_bin)
            print(f"Modrinth bundle: {bundle} (sha256={sha(bundle, 'sha256')})")


if __name__ == "__main__":
    main()
