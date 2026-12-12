#!/usr/bin/env python3
"""Tests for NF-9 S1-Mixin (HEAD/RETURN/TAIL ASM transform) and Fluid/Energy Capabilities."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
import zipfile

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tools"))
from java_toolchain import require_java_home, tool_path

ADAPTER = ROOT / "compat/neoforge-events"
CLASSPATH = ADAPTER / ".build/classpath.txt"
SURFACE = ADAPTER / "shim-surface.json"
JAVA = require_java_home()


def build_jar(root: Path, name: str, cp: str, sources: dict[str, str], extra: dict[str, str]) -> Path:
    src_dir = root / f"{name}_src"
    cls_dir = root / f"{name}_cls"
    src_dir.mkdir(parents=True, exist_ok=True)
    cls_dir.mkdir(parents=True, exist_ok=True)
    java_files = []
    for rel, content in sources.items():
        path = src_dir / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content)
        java_files.append(str(path))
    subprocess.run(
        [
            str(tool_path(JAVA, "javac")),
            "-J-Xmx128m",
            "--release",
            "21",
            "-proc:none",
            "-cp",
            cp,
            "-d",
            str(cls_dir),
            *java_files,
        ],
        check=True,
    )
    jar_path = root / f"{name}.jar"
    with zipfile.ZipFile(jar_path, "w") as zf:
        for rel, content in extra.items():
            zf.writestr(rel, content)
        for cls in sorted(cls_dir.rglob("*.class")):
            zf.write(cls, str(cls.relative_to(cls_dir)))
    return jar_path


MODS_TOML = """modLoader="javafml"
loaderVersion="[1,)"
license="MIT"
[[mods]]
modId="nf9probe"
version="1.0.0"
displayName="NF9 Probe"
[[dependencies.nf9probe]]
modId="neoforge"
type="required"
versionRange="[21.1,)"
ordering="NONE"
side="BOTH"
[[dependencies.nf9probe]]
modId="minecraft"
type="required"
versionRange="[1.21.1,1.22)"
ordering="NONE"
side="BOTH"
"""

MOD_WITH_S1_MIXIN_AND_CAPS = """package nf9;

import java.util.ArrayList;
import java.util.List;
import net.minecraft.network.chat.Component;
import net.minecraft.world.level.material.Fluids;
import net.neoforged.bus.api.IEventBus;
import net.neoforged.bus.api.SubscribeEvent;
import net.neoforged.fml.common.Mod;
import net.neoforged.neoforge.capabilities.Capabilities;
import net.neoforged.neoforge.capabilities.RegisterCapabilitiesEvent;
import net.neoforged.neoforge.common.NeoForge;
import net.neoforged.neoforge.energy.EnergyStorage;
import net.neoforged.neoforge.event.entity.player.PlayerEvent;
import net.neoforged.neoforge.fluids.capability.templates.FluidTank;
import net.neoforged.neoforge.registries.DeferredBlock;
import net.neoforged.neoforge.registries.DeferredRegister;

@Mod("nf9probe")
public final class Nf9Mod {
    public static final List<String> OBSERVED_RETURNS = new ArrayList<>();
    private final DeferredBlock<?> machine;
    private final EnergyStorage battery = new EnergyStorage(10000, 500, 250);
    private final FluidTank tank = new FluidTank(4000);

    public Nf9Mod(IEventBus bus) {
        var blocks = DeferredRegister.createBlocks("nf9probe");
        this.machine = blocks.registerSimpleBlock("machine");
        blocks.register(bus);
        bus.addListener(RegisterCapabilitiesEvent.class, this::onRegisterCaps);
        NeoForge.EVENT_BUS.register(this);
    }

    private void onRegisterCaps(RegisterCapabilitiesEvent event) {
        event.registerBlock(Capabilities.EnergyStorage.BLOCK,
            (level, pos, state, be, side) -> battery, machine.get());
        event.registerBlock(Capabilities.FluidHandler.BLOCK,
            (level, pos, state, be, side) -> tank, machine.get());
    }

    @SubscribeEvent
    public void onLogin(PlayerEvent.PlayerLoggedInEvent event) {
        event.getEntity().sendSystemMessage(Component.literal("drop-by-s1-mixin"));
        event.getEntity().sendSystemMessage(Component.literal("allow-by-s1-mixin"));
    }
}
"""

FACADE_MIXIN = """package nf9;

import net.minecraft.network.chat.Component;
import net.minecraft.server.level.ServerPlayer;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

@Mixin(ServerPlayer.class)
public class PlayerMsgMixin {
    @Inject(method = "sendSystemMessage", at = @At("HEAD"), cancellable = true)
    private void onMsgHead(Component msg, CallbackInfo ci) {
        if (msg.getString().equals("drop-by-s1-mixin")) {
            ci.cancel();
        }
    }

    @Inject(method = "sendSystemMessage", at = @At("RETURN"))
    private void onMsgReturn(Component msg, CallbackInfo ci) {
        Nf9Mod.OBSERVED_RETURNS.add(msg.getString());
    }
}
"""

MOD_TARGET = """package nf9;

public class TargetService {
    public static int compute(int x) {
        return x * 2;
    }
}
"""

MOD_TO_MOD_MIXIN = """package nf9;

import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

@Mixin(TargetService.class)
public class TargetServiceMixin {
    public static int returnCalls = 0;

    @Inject(method = "compute", at = @At("HEAD"), cancellable = true)
    private static void onComputeHead(int x, CallbackInfoReturnable<Integer> cir) {
        if (x < 0) {
            cir.setReturnValue(999);
        }
    }

    @Inject(method = "compute", at = @At("RETURN"))
    private static void onComputeReturn(int x, CallbackInfoReturnable<Integer> cir) {
        returnCalls++;
    }
}
"""

RUNNER_SRC = """package net.megu.neoforge;

import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.nio.file.Path;
import java.util.Arrays;

public final class Nf9Runner {
    public static void main(String[] args) throws Exception {
        String mode = args[0];
        String gameDir = args[1];
        Bootstrap.initialize(gameDir);
        try {
            if ("s1_mixin".equals(mode)) {
                String encoded = ServerHooks.dispatchPlayerLoginEncoded(7, "Tester");
                Class<?> modCls = Bootstrap.instances().get("nf9probe").getClass();
                ClassLoader cl = modCls.getClassLoader();
                Object observed = modCls.getField("OBSERVED_RETURNS").get(null);
                // Invoke ASM-transformed TargetService.compute(-5) and compute(10)
                Class<?> svc = Class.forName("nf9.TargetService", true, cl);
                Method compute = svc.getMethod("compute", int.class);
                int rNeg = (int) compute.invoke(null, -5);
                int rPos = (int) compute.invoke(null, 10);
                Class<?> mixinCls = Class.forName("nf9.TargetServiceMixin", true, cl);
                Field retField = mixinCls.getField("returnCalls");
                int retCalls = (int) retField.get(null);
                System.out.println("ENCODED=" + encoded.replace("\\n", "|"));
                System.out.println("OBSERVED=" + observed);
                System.out.println("COMPUTE_NEG=" + rNeg);
                System.out.println("COMPUTE_POS=" + rPos);
                System.out.println("RETURN_CALLS=" + retCalls);
            } else if ("caps".equals(mode)) {
                // Energy query: state=26684 (first registered mod block)
                // Ops: [2=canReceive, 3=canExtract, 5=receive(600,sim), 4=receive(600,exec), 7=extract(100,sim), 6=extract(100,exec)]
                int[] eFrame = new int[] {
                    0, 1, 64, 1, 26684, -1, 6,
                    2, 0,
                    3, 0,
                    5, 600,
                    4, 600,
                    7, 100,
                    6, 100
                };
                int[] eOut = S4CapabilityBridge.queryEnergy(eFrame);
                // Fluid query: ops:
                // [1=cap(0), 3=fill(WATER=1,1500,sim), 2=fill(WATER=1,1500,exec), 0=get(0), 2=fill(LAVA=3,500,exec), 4=drain(500,exec), 0=get(0)]
                int[] fFrame = new int[] {
                    0, 1, 64, 1, 26684, -1, 7,
                    1, 0, 0,
                    3, 1, 1500,
                    2, 1, 1500,
                    0, 0, 0,
                    2, 3, 500,
                    4, 0, 500,
                    0, 0, 0
                };
                int[] fOut = S4CapabilityBridge.queryFluid(fFrame);
                System.out.println("ENERGY=" + Arrays.toString(eOut));
                System.out.println("FLUID=" + Arrays.toString(fOut));
            }
        } finally {
            Bootstrap.close();
        }
    }
}
"""


class NeoForgeS1MixinAndCapsTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.cp = CLASSPATH.read_text().strip()
        cls.td = tempfile.TemporaryDirectory(prefix="nf9-test-", dir=os.environ.get("TMPDIR"))
        cls.root = Path(cls.td.name)
        mixin_cfg = json.dumps({
            "package": "nf9",
            "mixins": ["PlayerMsgMixin", "TargetServiceMixin"],
        })
        toml = MODS_TOML + '\n[[mixins]]\nconfig="nf9.mixins.json"\n'
        cls.good_jar = build_jar(
            cls.root,
            "nf9_good",
            cls.cp,
            {
                "nf9/Nf9Mod.java": MOD_WITH_S1_MIXIN_AND_CAPS,
                "nf9/PlayerMsgMixin.java": FACADE_MIXIN,
                "nf9/TargetService.java": MOD_TARGET,
                "nf9/TargetServiceMixin.java": MOD_TO_MOD_MIXIN,
            },
            {
                "META-INF/neoforge.mods.toml": toml,
                "nf9.mixins.json": mixin_cfg,
            },
        )
        # Compile runner
        runner_src = cls.root / "runner/net/megu/neoforge/Nf9Runner.java"
        runner_src.parent.mkdir(parents=True, exist_ok=True)
        runner_src.write_text(RUNNER_SRC)
        cls.runner_cls = cls.root / "runner_cls"
        cls.runner_cls.mkdir(parents=True, exist_ok=True)
        subprocess.run(
            [
                str(tool_path(JAVA, "javac")),
                "-J-Xmx128m",
                "--release",
                "21",
                "-proc:none",
                "-cp",
                cls.cp,
                "-d",
                str(cls.runner_cls),
                str(runner_src),
            ],
            check=True,
        )

    @classmethod
    def tearDownClass(cls):
        cls.td.cleanup()

    def test_shimcheck_admits_s1_mixin_and_fluid_energy_caps(self):
        proc = subprocess.run(
            [
                str(tool_path(JAVA, "java")),
                "-cp",
                self.cp,
                "net.megu.neoforge.ShimCheck",
                "--json",
                "--surface",
                str(SURFACE),
                str(self.good_jar),
            ],
            capture_output=True,
            text=True,
        )
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        report = json.loads(proc.stdout)
        self.assertEqual(report["status"], "COMPATIBLE")
        self.assertEqual(report["jars"][0]["unsupportedSymbols"], [])
        self.assertEqual(report["jars"][0]["reasons"], [])

    def test_s1_mixin_runtime_and_asm_transform(self):
        game = self.root / "game_mixin"
        mods = game / "mods"
        mods.mkdir(parents=True, exist_ok=True)
        (mods / self.good_jar.name).write_bytes(self.good_jar.read_bytes())
        proc = subprocess.run(
            [
                str(tool_path(JAVA, "java")),
                "-cp",
                os.pathsep.join([str(self.runner_cls), self.cp]),
                "net.megu.neoforge.Nf9Runner",
                "s1_mixin",
                str(game),
            ],
            capture_output=True,
            text=True,
        )
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        out = dict(line.split("=", 1) for line in proc.stdout.strip().splitlines() if "=" in line)
        # Facade HEAD cancel dropped "drop-by-s1-mixin" and kept "allow-by-s1-mixin"
        self.assertNotIn("drop-by-s1-mixin", out["ENCODED"])
        self.assertIn("allow-by-s1-mixin", out["ENCODED"])
        # Facade RETURN hook observed only the non-canceled message
        self.assertEqual(out["OBSERVED"], "[allow-by-s1-mixin]")
        # ASM-transformed mod class: compute(-5) canceled at HEAD returning 999, compute(10) returned 20 & ran RETURN
        self.assertEqual(out["COMPUTE_NEG"], "999")
        self.assertEqual(out["COMPUTE_POS"], "20")
        self.assertEqual(out["RETURN_CALLS"], "1")

    def test_fluid_and_energy_capabilities(self):
        game = self.root / "game_caps"
        mods = game / "mods"
        mods.mkdir(parents=True, exist_ok=True)
        (mods / self.good_jar.name).write_bytes(self.good_jar.read_bytes())
        proc = subprocess.run(
            [
                str(tool_path(JAVA, "java")),
                "-cp",
                os.pathsep.join([str(self.runner_cls), self.cp]),
                "net.megu.neoforge.Nf9Runner",
                "caps",
                str(game),
            ],
            capture_output=True,
            text=True,
        )
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        out = dict(line.split("=", 1) for line in proc.stdout.strip().splitlines() if "=" in line)
        # [stored=400, max=10000, canRecv=1, canExt=1, simRecv=500, execRecv=500, simExt=100, execExt=100]
        self.assertEqual(out["ENERGY"], "[400, 10000, 1, 1, 500, 500, 100, 100]")
        # [tanks=1, (0,4000), (1,1500), (1,1500), (1,1500), (3,0), (1,500), (1,1000)]
        self.assertEqual(out["FLUID"], "[1, 0, 4000, 1, 1500, 1, 1500, 1, 1500, 3, 0, 1, 500, 1, 1000]")


if __name__ == "__main__":
    unittest.main()
