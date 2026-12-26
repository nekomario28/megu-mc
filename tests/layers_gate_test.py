#!/usr/bin/env python3
"""Compiler-backed source controls, and guards against absent/blind inspectors."""
import contextlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
from rust_module_graph import references, split_modules, tokens


def local_path_deps(manifest):
    """Every `path = "..."` dependency and workspace member in a Cargo.toml."""
    data = tomllib.loads(manifest.read_text())
    tables = [data.get(k, {}) for k in
              ("dependencies", "dev-dependencies", "build-dependencies")]
    for cfg in data.get("target", {}).values():
        if isinstance(cfg, dict):
            tables += [cfg.get(k, {}) for k in
                       ("dependencies", "dev-dependencies", "build-dependencies")]
    deps = {spec["path"] for table in tables for spec in table.values()
            if isinstance(spec, dict) and "path" in spec}
    ws = data.get("workspace", {})
    if isinstance(ws, dict):
        for member in ws.get("members", []):
            if isinstance(member, str) and member not in ("", "."):
                deps.add(member)
    return deps


def local_path_dep_closure(root, manifest):
    """Repo-relative local path dependencies, including transitive path deps.

    Cargo normalizes `../sibling` path dependencies lexically before following a
    symlinked package directory. Mounting only the root manifest's direct path
    dependencies therefore leaves transitive crates such as `client-port`
    absent when `client-app` is itself a dev-dependency. Close over the path-dep
    graph so every manifest Cargo may read resolves at the same lexical location
    inside the fixture as it does in the checkout.
    """
    root = Path(root).resolve()
    mounts = set(local_path_deps(manifest))
    queue = sorted(mounts)
    while queue:
        dep = queue.pop(0)
        dep_manifest = root / dep / "Cargo.toml"
        if not dep_manifest.is_file():
            continue
        for nested in local_path_deps(dep_manifest):
            try:
                relative = (root / dep / nested).resolve().relative_to(root).as_posix()
            except ValueError:
                continue
            if relative not in mounts:
                mounts.add(relative)
                queue.append(relative)
    return mounts


@contextlib.contextmanager
def fixture():
    with tempfile.TemporaryDirectory(prefix="spine-layers-") as tmp:
        root = Path(tmp)
        for name in ("src", "worldgen/src", "tools", "bin",
                     "evidence/foundation/module-layers"):
            (root / name).mkdir(parents=True)
        for path in (ROOT / "src").glob("*.rs"):
            shutil.copy2(path, root / "src" / path.name)
        # The extracted worldgen crate is the second policy owner. Copy its
        # sources into the fixture so a planted edge never mutates the checkout.
        for name in ("Cargo.toml", "build.rs"):
            shutil.copy2(ROOT / "worldgen" / name, root / "worldgen" / name)
        for path in (ROOT / "worldgen" / "src").glob("*.rs"):
            shutil.copy2(path, root / "worldgen" / "src" / path.name)
        # `cargo rustc` expands the crate but never runs it, and `config_packets.bin`
        # is read at run time (src/main.rs). It used to be committed; it is generated
        # now (tools/vanilla_data/gen_vanilla_data.sh), so the fixture must not need it
        # for a fresh clone to pass this gate.
        for name in ("Cargo.toml", "Cargo.lock"):
            shutil.copy2(ROOT / name, root / name)
        (root / "assets").symlink_to(ROOT / "assets", target_is_directory=True)
        # Every local path crate named by the manifest must resolve inside the
        # sandbox (their own `../sibling` path deps land on the real checkout
        # through the same symlinks), so a new `path = "..."` dependency can
        # never make the sandbox's `cargo rustc` expansion fail again.
        mounts = local_path_dep_closure(ROOT, ROOT / "Cargo.toml")
        # `src/*.rs` may also mount files outside `src/` via `#[path = "../dir/…"]`
        # (e.g. main.rs mounts proto/src/wire.rs); those top-level dirs must
        # resolve too. `#[path]` resolves against the source file's directory.
        for src in (ROOT / "src").glob("*.rs"):
            for rel in re.findall(r'#\s*\[\s*path\s*=\s*"([^"]+)"', src.read_text()):
                parts = Path(os.path.normpath(Path("src") / rel)).parts
                if parts and parts[0] != "src":
                    i = next((i for i, p in enumerate(parts) if p != ".."),
                             len(parts) - 1)
                    mounts.add(str(Path(*parts[:i + 1])))
        for dep in sorted(mounts):
            if dep == "worldgen":
                continue  # copied above so mutations stay inside the fixture
            src_dep = (ROOT / dep).resolve()
            if src_dep.is_dir():
                dst = root / dep
                dst.parent.mkdir(parents=True, exist_ok=True)
                dst.symlink_to(src_dep, target_is_directory=True)
        for name in ("rust_module_graph.py", "check_layers.py"):
            shutil.copy2(ROOT / "tools" / name, root / "tools" / name)
        for name in ("deps.py", "deps_target.py", "policy.json",
                     "worldgen_policy.json", "gate_probe.py"):
            shutil.copy2(ROOT / "evidence/foundation/module-layers" / name,
                         root / "evidence/foundation/module-layers" / name)
        yield root


def run(root, path=None, missing_inspector=False, argv=()):
    env = dict(os.environ, PYTHONDONTWRITEBYTECODE="1")
    target = Path(env.get("CARGO_TARGET_DIR", str(ROOT / "target")))
    if not target.is_absolute(): target = ROOT / target
    env["CARGO_TARGET_DIR"] = str(target / "layer-gate-tests")
    env.pop("MEGU_DEPSGX", None)
    if path is not None: env["PATH"] = str(path)
    # The sandbox picks an inspector the way layers_check.sh does: a depsgx on the
    # effective PATH wins (CI's pinned venv build keeps its coverage); with none,
    # the fixture's own check_layers.py serves in its pure-Python `inspect` mode.
    if not missing_inspector and not shutil.which("depsgx", path=env["PATH"]):
        env["MEGU_DEPSGX"] = str(root / "tools" / "check_layers.py")
    result = subprocess.run([sys.executable, "tools/check_layers.py", *argv], cwd=root, env=env,
                            capture_output=True, text=True, timeout=180)
    return result.returncode, result.stdout + result.stderr


class LayerGateTests(unittest.TestCase):
    def test_real_source_control(self):
        with fixture() as root:
            code, output = run(root)
            self.assertEqual(code, 0, output)
            self.assertIn("source graph:", output)

    def test_forbidden_edge_is_read_from_rust(self):
        for imported in ["use crate::tree::TreeExtra;\n",
                         "use crate::{tree::TreeExtra, block_registry::BReg as _};\n",
                         "use crate::{{tree as hidden}};\n"]:
            with self.subTest(imported=imported), fixture() as root:
                p = root / "worldgen/src/worldgen.rs"
                p.write_text(imported + p.read_text())
                code, output = run(root)
                self.assertNotEqual(code, 0, output)
                self.assertIn("deps.py: [forbidden-dependency] worldgen", output)

    def test_same_checkout_changes_and_restoration_reexpand(self):
        with fixture() as root:
            p = root / "worldgen/src/worldgen.rs"
            original = p.read_text()
            code, output = run(root)
            self.assertEqual(code, 0, output)
            p.write_text("use crate::tree::TreeExtra;\n" + original)
            code, output = run(root)
            self.assertNotEqual(code, 0, output)
            self.assertIn("deps.py: [forbidden-dependency] worldgen", output)
            p.write_text(original)
            code, output = run(root)
            self.assertEqual(code, 0, output)

    def test_java_backend_cannot_depend_on_its_dispatcher_again(self):
        with fixture() as root:
            p = root / "src/java_compat.rs"
            p.write_text(p.read_text() + "\nuse crate::landing::eligible;\n")
            code, output = run(root)
            self.assertNotEqual(code, 0, output)
            self.assertIn("deps.py: [cycle] java_compat", output)

    def test_terrain_cannot_depend_on_population_implementation_again(self):
        with fixture() as root:
            p = root / "worldgen/src/worldgen.rs"
            original = p.read_text()
            code, output = run(root)
            self.assertEqual(code, 0, output)
            p.write_text(original + "\nuse crate::feature::populate;\n")
            code, output = run(root)
            self.assertNotEqual(code, 0, output)
            self.assertIn("deps.py: [layer-violation] worldgen", output)
            p.write_text(original)
            code, output = run(root)
            self.assertEqual(code, 0, output)

    def test_tree_cannot_depend_on_feature_again(self):
        with fixture() as root:
            p = root / "worldgen/src/tree.rs"
            original = p.read_text()
            code, output = run(root)
            self.assertEqual(code, 0, output)
            p.write_text(original + "\nuse crate::feature::populate;\n")
            code, output = run(root)
            self.assertNotEqual(code, 0, output)
            self.assertIn("deps.py: [layer-violation] tree", output)
            p.write_text(original)
            code, output = run(root)
            self.assertEqual(code, 0, output)

    def test_generation_context_cannot_depend_on_placement_implementations(self):
        with fixture() as root:
            p = root / "worldgen/src/generation_context.rs"
            original = p.read_text()
            code, output = run(root)
            self.assertEqual(code, 0, output)
            p.write_text(original + "\nuse crate::tree::TreeExtra;\n")
            code, output = run(root)
            self.assertNotEqual(code, 0, output)
            self.assertIn("deps.py: [layer-violation] generation_context", output)
            p.write_text(original)
            code, output = run(root)
            self.assertEqual(code, 0, output)

    def test_shared_primitives_cannot_depend_on_terrain_generation(self):
        for owner in ["json", "generation_math"]:
            with self.subTest(owner=owner), fixture() as root:
                p = root / f"worldgen/src/{owner}.rs"
                original = p.read_text()
                code, output = run(root)
                self.assertEqual(code, 0, output)
                p.write_text(original + "\nuse crate::worldgen::Gen;\n")
                code, output = run(root)
                self.assertNotEqual(code, 0, output)
                self.assertIn(f"deps.py: [layer-violation] {owner}", output)
                p.write_text(original)
                code, output = run(root)
                self.assertEqual(code, 0, output)

    def test_macro_shadow_is_seen_at_the_expanded_call_site(self):
        with fixture() as root:
            p = root / "worldgen/src/worldgen.rs"
            macro = '''macro_rules! println {
                () => {{ let _: Option<crate::tree::TreeExtra> = None; }};
                ($($args:tt)+) => { ::std::println!($($args)*) };
            }
            '''
            p.write_text(macro + p.read_text()
                         + "\nfn gate_shadow_proof() { println!(); }\n")
            code, output = run(root)
            self.assertNotEqual(code, 0, output)
            self.assertIn("deps.py: [forbidden-dependency] worldgen", output)

    def test_cfg_and_stringify_are_decided_by_rustc(self):
        with fixture() as root:
            p = root / "worldgen/src/worldgen.rs"
            p.write_text(p.read_text() + '''
                #[cfg(all(test))] use crate::tree::TreeExtra;
                #[cfg(all(test, feature="java-compat"))]
                const ONLY_TEST: usize = { 0 } + crate::tree::NOT_A_VALUE;
                #[cfg(test)] const fn only_test<const N: usize = { 0 }>() { crate::tree::f(); }
                #[cfg(test)] static TEST_FN: fn() -> bool = || { true };
                #[path="not_a_file.rs"] #[cfg(test)] mod separate_tests;
                const ONLY_TEXT: &str = stringify!(crate::tree::NOT_A_TYPE);
                macro_rules! unused_tokens { () => { crate::tree::NOT_A_VALUE } }
            ''')
            code, output = run(root)
            self.assertEqual(code, 0, output)

    def test_new_module_requires_a_policy_identity(self):
        with fixture() as root:
            p = root / "src/main.rs"
            p.write_text(p.read_text() + "\nmod hidden;\n")
            (root / "src/hidden.rs").write_text("")
            code, output = run(root)
            self.assertNotEqual(code, 0)
            self.assertIn("module policy mismatch", output)

    def test_indirect_crate_namespace_is_loud_not_unresolved(self):
        with fixture() as root:
            p = root / "src/main.rs"
            p.write_text(p.read_text().replace("mod landing;", "extern crate self as alias;\nmod landing;", 1))
            code, output = run(root)
            self.assertNotEqual(code, 0)
            self.assertIn("indirect self-crate aliases", output)

    def test_empty_compiler_capture_cannot_use_the_declared_graph(self):
        with fixture() as root:
            compiler = root / "bin/cargo"
            compiler.write_text(f"#!{sys.executable}\n")
            compiler.chmod(0o755)
            code, output = run(root, str(root / "bin") + os.pathsep + os.environ["PATH"])
            self.assertNotEqual(code, 0)
            self.assertIn("Rust expansion unavailable", output)
            self.assertNotIn("deps.py: [forbidden-dependency] worldgen", output)

    def test_missing_tool_is_not_a_skip(self):
        with fixture() as root:
            code, output = run(root, root / "bin", missing_inspector=True)
            self.assertNotEqual(code, 0)
            self.assertIn("depsgx is required", output)
            # An explicit --depsgx that does not exist is the same failure, never a skip.
            code, output = run(root, missing_inspector=True,
                               argv=["--depsgx", str(root / "bin" / "depsgx")])
            self.assertNotEqual(code, 0)
            self.assertIn("depsgx is required", output)

    def test_inspector_must_detect_faults_and_preserve_exit_status(self):
        errors = [{"severity": "error", "code": c, "target": "lower", "message": "probe"}
                  for c in ("cycle", "layer-violation", "forbidden-dependency")]
        for report, status, marker in [({"errors": 0, "problems": []}, 0, "probe must report"),
                                       ({"errors": 3, "problems": errors}, 0, "exit status disagrees"),
                                       ({"errors": 3, "problems": errors}, 1, "probe must report")]:
            with self.subTest(report=report, status=status), fixture() as root:
                tool = root / "bin/depsgx"
                tool.write_text(f"#!{sys.executable}\nprint({json.dumps(report)!r})\nraise SystemExit({status})\n")
                tool.chmod(0o755)
                code, output = run(root, root / "bin")
                self.assertNotEqual(code, 0)
                self.assertIn(marker, output)

    def test_root_module_cannot_replace_the_synthetic_crate_owner(self):
        with self.assertRaisesRegex(ValueError, "reserved module owner main"):
            split_modules(tokens("mod main { use crate::tree::TreeExtra; } fn main() {}"))

    def test_lexical_data_and_nested_aliases(self):
        text = '''
        // crate::tree::not_code
        /* crate::tree::nope /* nested */ */
        let a = r###"crate::tree::not_code"###;
        let b = "crate::tree::not_code";
        use crate::{worldgen::{J, Xor}, feature as registry};
        fn borrowed<'a>(x: &'a J) { if !(true) { vec![1]; } }
        '''
        self.assertEqual(references(tokens(text), {"feature", "tree", "worldgen"}, strict=True),
                         {"worldgen", "feature"})
        for text in ['use super::*;', 'use crate::*;', 'use crate as hidden;']:
            with self.subTest(text=text), self.assertRaises(ValueError):
                references(tokens(text), {"feature", "tree", "worldgen"}, strict=True)


if __name__ == "__main__":
    unittest.main()
