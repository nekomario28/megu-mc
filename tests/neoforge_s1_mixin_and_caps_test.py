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

    def test_access_transformer_widening_and_facade_admission(self):
        at_mod_src = """package nf10;
import net.neoforged.fml.common.Mod;
@Mod("nf10at")
public final class Nf10AtMod {
    public Nf10AtMod() { }
}
"""
        secret_box_src = """package nf10;
public final class SecretBox {
    private final int secretValue;
    public SecretBox() { this.secretValue = 7; }
    private int secretDouble(int x) { return x * 2; }
    public int readValue() { return secretValue; }
}
"""
        at_toml = """modLoader="javafml"
loaderVersion="[1,)"
license="MIT"
[[mods]]
modId="nf10at"
version="1.0.0"
displayName="NF10 AT"
[[accessTransformers]]
file="META-INF/accesstransformer.cfg"
[[dependencies.nf10at]]
modId="neoforge"
type="required"
versionRange="[21.1,)"
ordering="NONE"
side="BOTH"
[[dependencies.nf10at]]
modId="minecraft"
type="required"
versionRange="[1.21.1,1.22)"
ordering="NONE"
side="BOTH"
"""
        at_cfg = "\n".join([
            "# NF-10 bounded AT rules",
            "public-f nf10.SecretBox secretValue",
            "public nf10.SecretBox secretDouble(I)I",
            "public-f net.neoforged.neoforge.energy.EnergyStorage energy",
        ]) + "\n"
        at_jar = build_jar(
            self.root,
            "nf10_at",
            self.cp,
            {"nf10/Nf10AtMod.java": at_mod_src, "nf10/SecretBox.java": secret_box_src},
            {"META-INF/neoforge.mods.toml": at_toml, "META-INF/accesstransformer.cfg": at_cfg},
        )
        proc = subprocess.run(
            [str(tool_path(JAVA, "java")), "-cp", self.cp, "net.megu.neoforge.ShimCheck",
             "--json", "--surface", str(SURFACE), str(at_jar)],
            capture_output=True, text=True,
        )
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        report = json.loads(proc.stdout)
        self.assertEqual(report["status"], "COMPATIBLE")
        self.assertEqual(report["jars"][0]["reasons"], [])

        # Also verify unsupported AT target fails closed
        bad_jar = build_jar(
            self.root,
            "nf10_at_bad",
            self.cp,
            {"nf10/Nf10AtMod.java": at_mod_src},
            {
                "META-INF/neoforge.mods.toml": at_toml,
                "META-INF/accesstransformer.cfg": "public net.minecraft.world.level.Level nonExistentField\n",
            },
        )
        bad_proc = subprocess.run(
            [str(tool_path(JAVA, "java")), "-cp", self.cp, "net.megu.neoforge.ShimCheck",
             "--json", "--surface", str(SURFACE), str(bad_jar)],
            capture_output=True, text=True,
        )
        self.assertEqual(bad_proc.returncode, 2)
        bad_report = json.loads(bad_proc.stdout)
        self.assertEqual(bad_report["status"], "REJECTED")
        self.assertTrue(any(r["code"] == "UNSUPPORTED_ACCESS_TRANSFORMER" for r in bad_report["jars"][0]["reasons"]))

        # Live runtime reflection test without setAccessible(true)
        at_runner_src = """package net.megu.neoforge;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.lang.reflect.Modifier;
public final class Nf10AtRunner {
    public static void main(String[] args) throws Exception {
        Bootstrap.initialize(args[0]);
        try {
            ClassLoader cl = Bootstrap.instances().get("nf10at").getClass().getClassLoader();
            Class<?> boxCls = Class.forName("nf10.SecretBox", true, cl);
            Object box = boxCls.getDeclaredConstructor().newInstance();
            Field f = boxCls.getField("secretValue");
            int mods = f.getModifiers();
            boolean isPublic = Modifier.isPublic(mods);
            boolean isFinal = Modifier.isFinal(mods);
            f.setInt(box, 42);
            Method m = boxCls.getMethod("secretDouble", int.class);
            int doubled = (int) m.invoke(box, 21);
            int read = (int) boxCls.getMethod("readValue").invoke(box);
            System.out.println("AT_RESULT=" + isPublic + "," + isFinal + "," + read + "," + doubled);
        } finally {
            Bootstrap.close();
        }
    }
}
"""
        r_src = self.root / "at_runner/net/megu/neoforge/Nf10AtRunner.java"
        r_src.parent.mkdir(parents=True, exist_ok=True)
        r_src.write_text(at_runner_src)
        r_cls = self.root / "at_runner_cls"
        r_cls.mkdir(parents=True, exist_ok=True)
        subprocess.run(
            [str(tool_path(JAVA, "javac")), "-J-Xmx128m", "--release", "21", "-proc:none",
             "-cp", self.cp, "-d", str(r_cls), str(r_src)],
            check=True,
        )
        game = self.root / "game_at"
        mods = game / "mods"
        mods.mkdir(parents=True, exist_ok=True)
        (mods / at_jar.name).write_bytes(at_jar.read_bytes())
        run_proc = subprocess.run(
            [str(tool_path(JAVA, "java")), "-cp", os.pathsep.join([str(r_cls), self.cp]),
             "net.megu.neoforge.Nf10AtRunner", str(game)],
            capture_output=True, text=True,
        )
        self.assertEqual(run_proc.returncode, 0, run_proc.stdout + run_proc.stderr)
        self.assertIn("AT_RESULT=true,false,42,42", run_proc.stdout)

    def test_extended_s1_mixin_facades(self):
        mx_mod_src = """package nf10mx;
import net.neoforged.fml.common.Mod;
@Mod("nf10mx")
public final class Nf10MxMod {
    public Nf10MxMod() { }
}
"""
        energy_mx_src = """package nf10mx;
import net.neoforged.neoforge.energy.EnergyStorage;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;
@Mixin(EnergyStorage.class)
public class EnergyGuardMixin {
    @Inject(method = "receiveEnergy", at = @At("HEAD"), cancellable = true)
    private void guardReceive(int maxReceive, boolean simulate, CallbackInfoReturnable<Integer> cir) {
        if (maxReceive == 777) {
            cir.setReturnValue(0);
        }
    }
}
"""
        stack_mx_src = """package nf10mx;
import net.minecraft.world.item.ItemStack;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;
@Mixin(ItemStack.class)
public class StackGuardMixin {
    @Inject(method = "shrink", at = @At("HEAD"), cancellable = true)
    private void guardShrink(int decrement, CallbackInfo ci) {
        if (decrement == 9) {
            ci.cancel();
        }
    }
}
"""
        mx_toml = """modLoader="javafml"
loaderVersion="[1,)"
license="MIT"
[[mods]]
modId="nf10mx"
version="1.0.0"
displayName="NF10 Mixin"
[[mixins]]
config="nf10mx.mixins.json"
[[dependencies.nf10mx]]
modId="neoforge"
type="required"
versionRange="[21.1,)"
ordering="NONE"
side="BOTH"
[[dependencies.nf10mx]]
modId="minecraft"
type="required"
versionRange="[1.21.1,1.22)"
ordering="NONE"
side="BOTH"
"""
        mx_cfg = json.dumps({"package": "nf10mx", "mixins": ["EnergyGuardMixin", "StackGuardMixin"]})
        mx_jar = build_jar(
            self.root,
            "nf10_mx",
            self.cp,
            {
                "nf10mx/Nf10MxMod.java": mx_mod_src,
                "nf10mx/EnergyGuardMixin.java": energy_mx_src,
                "nf10mx/StackGuardMixin.java": stack_mx_src,
            },
            {"META-INF/neoforge.mods.toml": mx_toml, "nf10mx.mixins.json": mx_cfg},
        )
        mx_runner_src = """package net.megu.neoforge;
import net.minecraft.world.item.Item;
import net.minecraft.world.item.ItemStack;
import net.neoforged.neoforge.energy.EnergyStorage;
public final class Nf10MxRunner {
    public static void main(String[] args) throws Exception {
        Bootstrap.initialize(args[0]);
        try {
            EnergyStorage es = new EnergyStorage(1000, 1000, 1000);
            int blocked = es.receiveEnergy(777, false);
            int allowed = es.receiveEnergy(100, false);
            ItemStack st = new ItemStack(new Item(new Item.Properties()), 10);
            st.shrink(9);
            int afterBlocked = st.getCount();
            st.shrink(2);
            int afterAllowed = st.getCount();
            System.out.println("MX_RESULT=" + blocked + "," + allowed + "," + afterBlocked + "," + afterAllowed);
        } finally {
            Bootstrap.close();
        }
    }
}
"""
        r_src = self.root / "mx_runner/net/megu/neoforge/Nf10MxRunner.java"
        r_src.parent.mkdir(parents=True, exist_ok=True)
        r_src.write_text(mx_runner_src)
        r_cls = self.root / "mx_runner_cls"
        r_cls.mkdir(parents=True, exist_ok=True)
        subprocess.run(
            [str(tool_path(JAVA, "javac")), "-J-Xmx128m", "--release", "21", "-proc:none",
             "-cp", self.cp, "-d", str(r_cls), str(r_src)],
            check=True,
        )
        game = self.root / "game_mx"
        mods = game / "mods"
        mods.mkdir(parents=True, exist_ok=True)
        (mods / mx_jar.name).write_bytes(mx_jar.read_bytes())
        run_proc = subprocess.run(
            [str(tool_path(JAVA, "java")), "-cp", os.pathsep.join([str(r_cls), self.cp]),
             "net.megu.neoforge.Nf10MxRunner", str(game)],
            capture_output=True, text=True,
        )
        self.assertEqual(run_proc.returncode, 0, run_proc.stdout + run_proc.stderr)
        self.assertIn("MX_RESULT=0,100,10,8", run_proc.stdout)

    def test_nf11_living_menu_recipe_loot_facades(self):
        nf11_mod_src = """package nf11;
import java.util.List;
import net.minecraft.network.chat.Component;
import net.minecraft.resources.ResourceLocation;
import net.minecraft.world.SimpleContainer;
import net.minecraft.world.SimpleMenuProvider;
import net.minecraft.world.damagesource.DamageSource;
import net.minecraft.world.effect.MobEffect;
import net.minecraft.world.effect.MobEffectInstance;
import net.minecraft.world.entity.player.Inventory;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.flag.FeatureFlags;
import net.minecraft.world.inventory.AbstractContainerMenu;
import net.minecraft.world.inventory.MenuType;
import net.minecraft.world.inventory.SimpleContainerData;
import net.minecraft.world.inventory.Slot;
import net.minecraft.world.item.Item;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.crafting.Ingredient;
import net.minecraft.world.item.crafting.Recipe;
import net.minecraft.world.item.crafting.RecipeHolder;
import net.minecraft.world.item.crafting.RecipeSerializer;
import net.minecraft.world.item.crafting.RecipeType;
import net.minecraft.world.item.crafting.SingleRecipeInput;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.storage.loot.LootParams;
import net.minecraft.world.level.storage.loot.LootPool;
import net.minecraft.world.level.storage.loot.LootTable;
import net.minecraft.world.level.storage.loot.parameters.LootContextParamSet;
import net.minecraft.world.level.storage.loot.parameters.LootContextParams;
import net.neoforged.fml.common.Mod;

@Mod("nf11probe")
public final class Nf11Mod {
    public static final RecipeType<GrindRecipe> GRIND_TYPE =
        RecipeType.simple(ResourceLocation.fromNamespaceAndPath("nf11probe", "grind"));
    public static final RecipeSerializer<GrindRecipe> GRIND_SER = new RecipeSerializer<>() { };

    public Nf11Mod() { }

    public static final class TestMenu extends AbstractContainerMenu {
        private final SimpleContainer box;
        public TestMenu(MenuType<?> type, int id, Inventory inv, SimpleContainer box) {
            super(type, id);
            this.box = box;
            addSlot(new Slot(box, 0, 8, 8));
            addStandardInventorySlots(inv, 8, 84);
            addDataSlots(new SimpleContainerData(2));
        }
        @Override public boolean stillValid(Player p) { return true; }
        @Override public ItemStack quickMoveStack(Player p, int idx) { return getSlot(idx).getItem(); }
    }

    public static final class GrindRecipe implements Recipe<SingleRecipeInput> {
        private final Ingredient in;
        private final ItemStack out;
        public GrindRecipe(Ingredient in, ItemStack out) { this.in = in; this.out = out; }
        @Override public boolean matches(SingleRecipeInput input, Level level) { return in.test(input.item()); }
        @Override public ItemStack assemble(SingleRecipeInput input) { return out.copy(); }
        @Override public boolean canCraftInDimensions(int w, int h) { return true; }
        @Override public ItemStack getResultItem() { return out.copy(); }
        @Override public RecipeSerializer<?> getSerializer() { return GRIND_SER; }
        @Override public RecipeType<?> getType() { return GRIND_TYPE; }
        @Override public List<Ingredient> getIngredients() { return List.of(in); }
    }

    public static String runChecks() {
        // 1. LivingEntity health, hurt (with S1-Mixin cancel on "immune"), heal, effects
        Player p = new Player(1, "Steve");
        boolean blocked = p.hurt(new DamageSource("immune"), 10.0F);
        boolean hurtOk = p.hurt(new DamageSource("generic"), 6.0F);
        p.heal(2.0F);
        MobEffect speed = new MobEffect(true, 0x00FF00);
        p.addEffect(new MobEffectInstance(speed, 200, 1));
        boolean hasEff = p.hasEffect(speed);

        // 2. AbstractContainerMenu + MenuType + SimpleMenuProvider + Inventory
        Item ore = new Item(new Item.Properties());
        Item dust = new Item(new Item.Properties());
        SimpleContainer box = new SimpleContainer(1);
        box.setItem(0, new ItemStack(ore, 4));
        MenuType<TestMenu> menuType = new MenuType<>(
            (cid, inv) -> new TestMenu(null, cid, inv, box), FeatureFlags.VANILLA_SET);
        SimpleMenuProvider provider = new SimpleMenuProvider(
            (cid, inv, pl) -> menuType.create(cid, inv), Component.literal("Grinder"));
        AbstractContainerMenu menu = provider.createMenu(5, p.getInventory(), p);
        int slotCount = menu.slots.size();
        int boxCount = menu.getSlot(0).getItem().getCount();

        // 3. RecipeManager + Ingredient + SingleRecipeInput
        Level level = new Level(0);
        GrindRecipe rec = new GrindRecipe(Ingredient.of(ore), new ItemStack(dust, 2));
        level.getRecipeManager().addRecipe(
            new RecipeHolder<>(ResourceLocation.fromNamespaceAndPath("nf11probe", "ore_to_dust"), rec));
        var found = level.getRecipeManager().getRecipeFor(GRIND_TYPE, new SingleRecipeInput(new ItemStack(ore, 1)), level);
        int recipeOut = found.map(h -> h.value().assemble(new SingleRecipeInput(new ItemStack(ore, 1))).getCount()).orElse(0);

        // 4. LootTable + LootParams + LootPool
        LootTable table = LootTable.of(LootPool.of(new ItemStack(dust, 3)));
        LootParams params = new LootParams.Builder(level)
            .withParameter(LootContextParams.THIS_ENTITY, p)
            .withLuck(1.0F)
            .create(LootContextParamSet.EMPTY);
        List<ItemStack> drops = table.getRandomItems(params);
        int dropCount = drops.size() == 1 ? drops.get(0).getCount() : -1;

        return "NF11=" + blocked + "," + hurtOk + "," + (int) p.getHealth() + "," + hasEff
            + "," + slotCount + "," + boxCount + "," + recipeOut + "," + dropCount;
    }
}
"""
        living_mx_src = """package nf11;
import net.minecraft.world.damagesource.DamageSource;
import net.minecraft.world.entity.LivingEntity;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

@Mixin(LivingEntity.class)
public class LivingHurtMixin {
    @Inject(method = "hurt", at = @At("HEAD"), cancellable = true)
    private void guardImmune(DamageSource src, float amount, CallbackInfoReturnable<Boolean> cir) {
        if ("immune".equals(src.getMsgId())) {
            cir.setReturnValue(false);
        }
    }
}
"""
        nf11_toml = """modLoader="javafml"
loaderVersion="[1,)"
license="MIT"
[[mods]]
modId="nf11probe"
version="1.0.0"
displayName="NF11 Probe"
[[mixins]]
config="nf11.mixins.json"
[[dependencies.nf11probe]]
modId="neoforge"
type="required"
versionRange="[21.1,)"
ordering="NONE"
side="BOTH"
[[dependencies.nf11probe]]
modId="minecraft"
type="required"
versionRange="[1.21.1,1.22)"
ordering="NONE"
side="BOTH"
"""
        nf11_cfg = json.dumps({"package": "nf11", "mixins": ["LivingHurtMixin"]})
        nf11_jar = build_jar(
            self.root,
            "nf11_probe",
            self.cp,
            {"nf11/Nf11Mod.java": nf11_mod_src, "nf11/LivingHurtMixin.java": living_mx_src},
            {"META-INF/neoforge.mods.toml": nf11_toml, "nf11.mixins.json": nf11_cfg},
        )
        proc = subprocess.run(
            [str(tool_path(JAVA, "java")), "-cp", self.cp, "net.megu.neoforge.ShimCheck",
             "--json", "--surface", str(SURFACE), str(nf11_jar)],
            capture_output=True, text=True,
        )
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        report = json.loads(proc.stdout)
        self.assertEqual(report["status"], "COMPATIBLE")
        self.assertEqual(report["jars"][0]["unsupportedSymbols"], [])
        self.assertEqual(report["jars"][0]["reasons"], [])

        runner_src = """package net.megu.neoforge;
public final class Nf11Runner {
    public static void main(String[] args) throws Exception {
        Bootstrap.initialize(args[0]);
        try {
            ClassLoader cl = Bootstrap.instances().get("nf11probe").getClass().getClassLoader();
            Class<?> modCls = Class.forName("nf11.Nf11Mod", true, cl);
            System.out.println(modCls.getMethod("runChecks").invoke(null));
        } finally {
            Bootstrap.close();
        }
    }
}
"""
        r_src = self.root / "nf11_runner/net/megu/neoforge/Nf11Runner.java"
        r_src.parent.mkdir(parents=True, exist_ok=True)
        r_src.write_text(runner_src)
        r_cls = self.root / "nf11_runner_cls"
        r_cls.mkdir(parents=True, exist_ok=True)
        subprocess.run(
            [str(tool_path(JAVA, "javac")), "-J-Xmx128m", "--release", "21", "-proc:none",
             "-cp", self.cp, "-d", str(r_cls), str(r_src)],
            check=True,
        )
        game = self.root / "game_nf11"
        mods = game / "mods"
        mods.mkdir(parents=True, exist_ok=True)
        (mods / nf11_jar.name).write_bytes(nf11_jar.read_bytes())
        run_proc = subprocess.run(
            [str(tool_path(JAVA, "java")), "-cp", os.pathsep.join([str(r_cls), self.cp]),
             "net.megu.neoforge.Nf11Runner", str(game)],
            capture_output=True, text=True,
        )
        self.assertEqual(run_proc.returncode, 0, run_proc.stdout + run_proc.stderr)
        # blocked=false, hurtOk=true, health=20-6+2=16, hasEff=true, slots=1+36=37, boxCount=4, recipeOut=2, dropCount=3
        self.assertIn("NF11=false,true,16,true,37,4,2,3", run_proc.stdout)


if __name__ == "__main__":
    unittest.main()
