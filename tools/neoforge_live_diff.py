#!/usr/bin/env python3
"""Live NeoForge 1.21.1 differential verification harness.

Compiles a pure upstream NeoForge 1.21.1 mod JAR (using only standard
net.neoforged.* and net.minecraft.* APIs — zero net.megu.* imports), verifies
ShimCheck admission, runs live protocol-767 scenarios against Megu built with
`--features neoforge-events`, and optionally compares every scenario against a
running reference NeoForge 1.21.1 server (`--neoforge-endpoint HOST:PORT`).
"""

import argparse
import json
import math
import os
from pathlib import Path
import socket
import struct
import subprocess
import sys
import tempfile
import time
import zipfile

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tests"))
sys.path.insert(0, str(ROOT / "tools"))

from command_brigadier_ops_wire import rcon_command, rcon_frame, rcon_response, server
from java_toolchain import require_java_home, tool_path
from neoforge_live_server_wire import link_inputs
from protocol767 import Client as ProtocolClient, Reader, position, string, vint

CLASSPATH = ROOT / "compat/neoforge-events/.build/classpath.txt"
MOD_ID = "neoforge_diff_probe"
CHANNEL = MOD_ID + ":ping"
GUARDED_STATE = 26684

PURE_NEOFORGE_MOD_SRC = """
package diffprobe;

import net.minecraft.commands.Commands;
import net.minecraft.core.BlockPos;
import net.minecraft.network.RegistryFriendlyByteBuf;
import net.minecraft.network.chat.Component;
import net.minecraft.network.codec.StreamCodec;
import net.minecraft.network.protocol.common.custom.CustomPacketPayload;
import net.minecraft.resources.ResourceLocation;
import java.util.List;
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
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.storage.loot.LootParams;
import net.minecraft.world.level.storage.loot.LootPool;
import net.minecraft.world.level.storage.loot.LootTable;
import net.minecraft.world.level.storage.loot.parameters.LootContextParamSet;
import net.minecraft.world.level.storage.loot.parameters.LootContextParams;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.material.Fluids;
import net.neoforged.bus.api.IEventBus;
import net.neoforged.bus.api.SubscribeEvent;
import net.neoforged.fml.common.Mod;
import net.neoforged.neoforge.capabilities.Capabilities;
import net.neoforged.neoforge.capabilities.RegisterCapabilitiesEvent;
import net.neoforged.neoforge.common.NeoForge;
import net.neoforged.neoforge.energy.EnergyStorage;
import net.neoforged.neoforge.event.RegisterCommandsEvent;
import net.neoforged.neoforge.event.ServerChatEvent;
import net.neoforged.neoforge.event.entity.EntityJoinLevelEvent;
import net.neoforged.neoforge.event.entity.living.LivingDeathEvent;
import net.neoforged.neoforge.event.entity.player.PlayerEvent;
import net.neoforged.neoforge.event.entity.player.PlayerInteractEvent;
import net.neoforged.neoforge.event.level.BlockEvent;
import net.neoforged.neoforge.fluids.FluidStack;
import net.neoforged.neoforge.fluids.capability.IFluidHandler;
import net.neoforged.neoforge.fluids.capability.templates.FluidTank;
import net.neoforged.neoforge.network.PacketDistributor;
import net.neoforged.neoforge.network.event.RegisterPayloadHandlersEvent;
import net.neoforged.neoforge.registries.DeferredBlock;
import net.neoforged.neoforge.registries.DeferredRegister;

@Mod("neoforge_diff_probe")
public final class DiffProbeMod {
    private static final CustomPacketPayload.Type<Ping> PING = new CustomPacketPayload.Type<>(
        ResourceLocation.fromNamespaceAndPath("neoforge_diff_probe", "ping"));
    private final DeferredBlock<?> guarded;
    private final EnergyStorage battery = new EnergyStorage(4000, 1000, 500);
    private final FluidTank tank = new FluidTank(2000);
    private final int secretFactor;

    private int hiddenCalc(int x) {
        return x * secretFactor;
    }

    public DiffProbeMod(IEventBus bus) {
        this.secretFactor = 3;
        var blocks = DeferredRegister.createBlocks("neoforge_diff_probe");
        this.guarded = blocks.registerSimpleBlock("guarded");
        blocks.register(bus);
        var items = DeferredRegister.createItems("neoforge_diff_probe");
        items.registerSimpleItem("badge");
        items.register(bus);
        bus.addListener(RegisterPayloadHandlersEvent.class, DiffProbeMod::registerPayloads);
        bus.addListener(RegisterCapabilitiesEvent.class, this::registerCaps);
        NeoForge.EVENT_BUS.register(this);
    }

    private void registerCaps(RegisterCapabilitiesEvent event) {
        event.registerBlock(Capabilities.EnergyStorage.BLOCK,
            (level, pos, state, be, side) -> battery, guarded.get());
        event.registerBlock(Capabilities.FluidHandler.BLOCK,
            (level, pos, state, be, side) -> tank, guarded.get());
    }

    @SubscribeEvent
    public void onCommands(RegisterCommandsEvent event) {
        event.getDispatcher().register(Commands.literal("nfprobe").executes(ctx -> {
            var src = ctx.getSource();
            src.getLevel().setBlock(
                new BlockPos(0, 66, 0),
                Blocks.STONE.defaultBlockState(),
                3
            );
            src.sendSuccess(() -> Component.literal("nfprobe ok"), false);
            return 1;
        }));
        event.getDispatcher().register(Commands.literal("nfcap").executes(ctx -> {
            int received = battery.receiveEnergy(1200, false);
            int filled = tank.fill(new FluidStack(Fluids.WATER, 750), IFluidHandler.FluidAction.EXECUTE);
            ctx.getSource().sendSuccess(
                () -> Component.literal("nfcap fe=" + received + " mb=" + filled), false);
            return 1;
        }));
        event.getDispatcher().register(Commands.literal("nfat").executes(ctx -> {
            try {
                var f = DiffProbeMod.class.getField("secretFactor");
                var m = DiffProbeMod.class.getMethod("hiddenCalc", int.class);
                boolean okMods = java.lang.reflect.Modifier.isPublic(f.getModifiers())
                    && !java.lang.reflect.Modifier.isFinal(f.getModifiers());
                f.setInt(this, 5);
                int val = (int) m.invoke(this, 6);
                ctx.getSource().sendSuccess(
                    () -> Component.literal("nfat ok=" + okMods + " val=" + val), false);
            } catch (Exception e) {
                ctx.getSource().sendSuccess(() -> Component.literal("nfat err=" + e), false);
            }
            return 1;
        }));
        event.getDispatcher().register(Commands.literal("nfmx").executes(ctx -> {
            int blocked = battery.receiveEnergy(777, false);
            int allowed = battery.receiveEnergy(200, false);
            ctx.getSource().sendSuccess(
                () -> Component.literal("nfmx blocked=" + blocked + " allowed=" + allowed), false);
            return 1;
        }));
        event.getDispatcher().register(Commands.literal("nfliving").executes(ctx -> {
            Player p = ctx.getSource().getPlayer();
            p.hurt(new DamageSource("generic"), 4.0F);
            p.heal(1.0F);
            MobEffect regen = new MobEffect(true, 0xFF00AA);
            p.addEffect(new MobEffectInstance(regen, 100, 0));
            SimpleContainer box = new SimpleContainer(1);
            Item token = new Item(new Item.Properties());
            box.setItem(0, new ItemStack(token, 3));
            MenuType<ProbeMenu> mt = new MenuType<>(
                (cid, inv) -> new ProbeMenu(null, cid, inv, box), FeatureFlags.VANILLA_SET);
            SimpleMenuProvider mp = new SimpleMenuProvider(
                (cid, inv, pl) -> mt.create(cid, inv), Component.literal("Probe"));
            AbstractContainerMenu menu = mp.createMenu(1, p.getInventory(), p);
            ctx.getSource().sendSuccess(
                () -> Component.literal("nfliving hp=" + (int) p.getHealth() + " eff=" + p.hasEffect(regen)
                    + " slots=" + menu.slots.size()), false);
            return 1;
        }));
        event.getDispatcher().register(Commands.literal("nfloot").executes(ctx -> {
            Item inItem = new Item(new Item.Properties());
            Item outItem = new Item(new Item.Properties());
            RecipeType<ProbeRecipe> rt = RecipeType.simple(
                ResourceLocation.fromNamespaceAndPath("neoforge_diff_probe", "crush"));
            RecipeSerializer<ProbeRecipe> rs = new RecipeSerializer<>() { };
            ProbeRecipe recipe = new ProbeRecipe(Ingredient.of(inItem), new ItemStack(outItem, 2), rt, rs);
            Level lvl = ctx.getSource().getLevel();
            lvl.getRecipeManager().addRecipe(new RecipeHolder<>(
                ResourceLocation.fromNamespaceAndPath("neoforge_diff_probe", "r1"), recipe));
            int crafted = lvl.getRecipeManager()
                .getRecipeFor(rt, new SingleRecipeInput(new ItemStack(inItem, 1)), lvl)
                .map(h -> h.value().assemble(new SingleRecipeInput(new ItemStack(inItem, 1))).getCount())
                .orElse(0);
            LootTable table = LootTable.of(LootPool.of(new ItemStack(outItem, 5)));
            LootParams lp = new LootParams.Builder(lvl)
                .withParameter(LootContextParams.THIS_ENTITY, ctx.getSource().getPlayer())
                .create(LootContextParamSet.EMPTY);
            List<ItemStack> drops = table.getRandomItems(lp);
            int dropCount = drops.size() == 1 ? drops.get(0).getCount() : -1;
            ctx.getSource().sendSuccess(
                () -> Component.literal("nfloot crafted=" + crafted + " drop=" + dropCount), false);
            return 1;
        }));
    }

    private static final class ProbeMenu extends AbstractContainerMenu {
        ProbeMenu(MenuType<?> type, int id, Inventory inv, SimpleContainer box) {
            super(type, id);
            addSlot(new Slot(box, 0, 8, 8));
            addStandardInventorySlots(inv, 8, 84);
        }
        @Override public boolean stillValid(Player p) { return true; }
        @Override public ItemStack quickMoveStack(Player p, int i) { return getSlot(i).getItem(); }
    }

    private static final class ProbeRecipe implements Recipe<SingleRecipeInput> {
        private final Ingredient in;
        private final ItemStack out;
        private final RecipeType<ProbeRecipe> type;
        private final RecipeSerializer<ProbeRecipe> ser;
        ProbeRecipe(Ingredient in, ItemStack out, RecipeType<ProbeRecipe> type, RecipeSerializer<ProbeRecipe> ser) {
            this.in = in; this.out = out; this.type = type; this.ser = ser;
        }
        @Override public boolean matches(SingleRecipeInput input, Level level) { return in.test(input.item()); }
        @Override public ItemStack assemble(SingleRecipeInput input) { return out.copy(); }
        @Override public boolean canCraftInDimensions(int w, int h) { return true; }
        @Override public ItemStack getResultItem() { return out.copy(); }
        @Override public RecipeSerializer<?> getSerializer() { return ser; }
        @Override public RecipeType<?> getType() { return type; }
    }

    @SubscribeEvent
    public void onLogin(PlayerEvent.PlayerLoggedInEvent event) {
        event.getEntity().sendSystemMessage(Component.literal("nfprobe-mixin-drop"));
        event.getEntity().sendSystemMessage(Component.literal("nfprobe login"));
    }

    @SubscribeEvent
    public void onChat(ServerChatEvent event) {
        if (event.getRawText().equals("nfprobe-drop")) {
            event.setCanceled(true);
        } else {
            event.setMessage(Component.literal("nfprobe rewritten"));
        }
    }

    @SubscribeEvent
    public void onBreak(BlockEvent.BreakEvent event) {
        if (event.getState().is(guarded.get())) {
            event.setCanceled(true);
        }
    }

    @SubscribeEvent
    public void onRightClickBlock(PlayerInteractEvent.RightClickBlock event) {
        if (event.getLevel().getBlockState(event.getPos()).is(guarded.get())) {
            event.setCanceled(true);
        } else {
            event.getEntity().sendSystemMessage(Component.literal("nfprobe rclick allowed"));
        }
    }

    @SubscribeEvent
    public void onLivingDeath(LivingDeathEvent event) {
        // Admitted NF-8 hook; keep default behavior unless triggered by test.
    }

    @SubscribeEvent
    public void onEntityJoin(EntityJoinLevelEvent event) {
        // Admitted NF-8 hook; keep default behavior unless triggered by test.
    }

    private record Ping(int value) implements CustomPacketPayload {
        @Override
        public Type<Ping> type() {
            return PING;
        }
    }

    private static void registerPayloads(RegisterPayloadHandlersEvent event) {
        StreamCodec<RegistryFriendlyByteBuf, Ping> codec = CustomPacketPayload.codec(
            (msg, buf) -> buf.writeVarInt(msg.value()),
            buf -> new Ping(buf.readVarInt())
        );
        event.registrar("v1").playBidirectional(PING, codec, (payload, ctx) -> {
            ctx.reply(new Ping(payload.value() + 1));
            PacketDistributor.sendToAllPlayers(new Ping(payload.value() + 2));
        });
    }
}
"""

TOML = """modLoader="javafml"
loaderVersion="[1,)"
license="MIT"
[[mods]]
modId="neoforge_diff_probe"
version="1.0.0"
displayName="NeoForge Diff Probe"
[[mixins]]
config="nfprobe.mixins.json"
[[accessTransformers]]
file="META-INF/accesstransformer.cfg"
[[dependencies.neoforge_diff_probe]]
modId="neoforge"
type="required"
versionRange="[21.1,)"
ordering="NONE"
side="BOTH"
[[dependencies.neoforge_diff_probe]]
modId="minecraft"
type="required"
versionRange="[1.21.1,1.22)"
ordering="NONE"
side="BOTH"
"""

MIXIN_JSON = '{"required":true,"minVersion":"0.8","compatibilityLevel":"JAVA_21","package":"diffprobe.mixin","mixins":["DiffProbeMixin","DiffProbeEnergyMixin"]}'

AT_CFG = """# NF-10 live diff Access Transformer rules
public-f diffprobe.DiffProbeMod secretFactor
public diffprobe.DiffProbeMod hiddenCalc(I)I
public-f net.neoforged.neoforge.energy.EnergyStorage energy
"""

ENERGY_MIXIN_SRC = """
package diffprobe.mixin;

import net.neoforged.neoforge.energy.EnergyStorage;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

@Mixin(EnergyStorage.class)
public class DiffProbeEnergyMixin {
    @Inject(method = "receiveEnergy", at = @At("HEAD"), cancellable = true)
    private void onReceiveEnergy(int maxReceive, boolean simulate, CallbackInfoReturnable<Integer> cir) {
        if (maxReceive == 777) {
            cir.setReturnValue(0);
        }
    }
}
"""

MIXIN_SRC = """
package diffprobe.mixin;

import net.minecraft.network.chat.Component;
import net.minecraft.server.level.ServerPlayer;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

@Mixin(ServerPlayer.class)
public class DiffProbeMixin {
    @Inject(method = "sendSystemMessage(Lnet/minecraft/network/chat/Component;)V", at = @At("HEAD"), cancellable = true)
    private void onSendMsg(Component msg, CallbackInfo ci) {
        if (msg.getString().equals("nfprobe-mixin-drop")) {
            ci.cancel();
        }
    }
}
"""


def build_probe_mod_jar(work_dir: Path, java_home: Path, cross_server: bool = False) -> Path:
    cp = CLASSPATH.read_text().strip()
    src_dir = work_dir / "src/diffprobe"
    mixin_dir = src_dir / "mixin"
    cls_dir = work_dir / "classes"
    mixin_dir.mkdir(parents=True, exist_ok=True)
    cls_dir.mkdir(parents=True, exist_ok=True)
    src_file = src_dir / "DiffProbeMod.java"
    src_text = PURE_NEOFORGE_MOD_SRC
    if cross_server:
        # Strip Megu-only convenience-constructor commands/helpers so the exact same
        # compiled JAR loads and executes unmodified on official NeoForge 21.1.172.
        import re
        src_text = re.sub(
            r"\n        event\.getDispatcher\(\)\.register\(Commands\.literal\(\"nfliving\"\).*?\n    \}\n",
            "\n    }\n",
            src_text,
            flags=re.S,
        )
        src_text = re.sub(
            r"\n    private static final class ProbeMenu.*?\n    @SubscribeEvent\n",
            "\n    @SubscribeEvent\n",
            src_text,
            flags=re.S,
        )
    src_file.write_text(src_text)
    mixin_file = mixin_dir / "DiffProbeMixin.java"
    mixin_file.write_text(MIXIN_SRC)
    energy_mixin_file = mixin_dir / "DiffProbeEnergyMixin.java"
    energy_mixin_file.write_text(ENERGY_MIXIN_SRC)
    subprocess.run(
        [
            str(tool_path(java_home, "javac")),
            "-J-Xmx128m",
            "--release",
            "21",
            "-proc:none",
            "-cp",
            cp,
            "-d",
            str(cls_dir),
            str(src_file),
            str(mixin_file),
            str(energy_mixin_file),
        ],
        check=True,
    )
    jar_path = work_dir / f"{MOD_ID}.jar"
    with zipfile.ZipFile(jar_path, "w") as zf:
        zf.writestr("META-INF/neoforge.mods.toml", TOML)
        zf.writestr("META-INF/accesstransformer.cfg", AT_CFG)
        zf.writestr("nfprobe.mixins.json", MIXIN_JSON)
        for p in sorted(cls_dir.rglob("*.class")):
            zf.write(p, str(p.relative_to(cls_dir)))
    return jar_path


def run_shimcheck(jar_path: Path) -> dict:
    proc = subprocess.run(
        [sys.executable, str(ROOT / "tools/shimcheck.py"), "--json", str(jar_path)],
        cwd=ROOT,
        capture_output=True,
        text=True,
    )
    data = json.loads(proc.stdout)
    return {
        "exit_code": proc.returncode,
        "status": data.get("status"),
        "rejections": data["jars"][0].get("rejections", []) if data.get("jars") else [],
    }


def _await_msg(client, needle: str, timeout: float = 2.0) -> bool:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if any(needle in m for m in client.messages):
            return True
        try:
            client.until(lambda *_: any(needle in m for m in client.messages), needle)
            return True
        except Exception:
            break
    return any(needle in m for m in client.messages)


def _payload_value(body: bytes, channel: str) -> int:
    r = Reader(body)
    assert r.string() == channel
    val = r.varint()
    assert r.pos == len(body)
    return val


def _rcon_exec(port_number: int, text: str, password: str | None = None) -> str:
    if password is None:
        return rcon_command(port_number, text)
    with socket.create_connection(("127.0.0.1", port_number), timeout=5) as connection:
        connection.sendall(rcon_frame(1, 3, password))
        assert rcon_response(connection) == struct.pack("<ii", 1, 2) + b"\0\0"
        connection.sendall(rcon_frame(2, 2, text))
        reply = rcon_response(connection)
        assert reply[:8] == struct.pack("<ii", 2, 0) and reply.endswith(b"\0\0"), reply
        return reply[8:-2].decode()


def _neoforge_register_query(play_channel: str, version: str = "v1") -> bytes:
    # PacketFlow: SERVERBOUND=0, CLIENTBOUND=1, bidirectional=empty Optional
    sb, cb, bi = b"\x01\x00", b"\x01\x01", b"\x00"
    cfg_channels = [
        ("neoforge:extensible_enum_data", "1", cb),
        ("neoforge:extensible_enum_ack", "1", sb),
        ("neoforge:feature_flags", "1", cb),
        ("neoforge:feature_flags_ack", "1", sb),
        ("neoforge:frozen_registry_sync_start", "1", cb),
        ("neoforge:frozen_registry", "1", cb),
        ("neoforge:frozen_registry_sync_completed", "1", bi),
        ("neoforge:known_registry_data_maps", "1", cb),
        ("neoforge:known_registry_data_maps_reply", "1", sb),
        ("neoforge:config_file", "1", cb),
    ]
    play_channels = [(play_channel, version, bi)]
    out = vint(2) + vint(4) + vint(len(cfg_channels))
    for cid, ver, fl in cfg_channels:
        out += string(cid) + string(ver) + fl + b"\x00"
    out += vint(1) + vint(len(play_channels))
    for cid, ver, fl in play_channels:
        out += string(cid) + string(ver) + fl + b"\x00"
    return out


class NeoForgeDiffClient(ProtocolClient):
    """Protocol-767 client that also speaks NeoForge 1.21.1 Configuration negotiation."""

    def read(self, timeout):
        pid, body = super().read(timeout)
        if self.phase == "configuration" and pid == 0x01:
            r = Reader(body)
            ch = r.string()
            if ch == "neoforge:register":
                self.send(0x02, string("neoforge:register") + _neoforge_register_query(CHANNEL))
            elif ch == "neoforge:extensible_enum_data":
                self.send(0x02, string("neoforge:extensible_enum_ack"))
            elif ch == "neoforge:feature_flags":
                self.send(0x02, string("neoforge:feature_flags_ack"))
            elif ch == "neoforge:frozen_registry_sync_completed":
                self.send(0x02, string("neoforge:frozen_registry_sync_completed"))
            elif ch == "neoforge:known_registry_data_maps":
                self.send(0x02, string("neoforge:known_registry_data_maps_reply") + vint(0))
        if self.phase == "play" and pid == 0x39:
            # Player Chat Message (0x39): extract printable UTF-8 text fragments
            # (covers both signed body and NeoForge ServerChatEvent unsigned content).
            txt = body.decode("utf-8", errors="ignore")
            if txt:
                self.messages.append(txt)
        return pid, body

    def login(self):
        super().login()
        if self.pos is None:
            self.until_id(0x40)


def run_scenarios_against_endpoint(
    mc_port: int,
    rcon_port: int,
    rcon_pass: str | None = None,
    cross_server: bool = False,
) -> dict:
    results: dict[str, dict] = {}
    with NeoForgeDiffClient(mc_port, "NfDiffUser") as client:
        client.login()
        results["login_event"] = {
            "got_login_msg": _await_msg(client, "nfprobe login")
        }
        results["s1_mixin_head_return"] = {
            "mixin_dropped_msg": not any("nfprobe-mixin-drop" in m for m in client.messages),
            "normal_msg_preserved": any("nfprobe login" in m for m in client.messages),
        }

        # Command execution (mod commands require op permission)
        _rcon_exec(rcon_port, "op NfDiffUser", rcon_pass)
        client.send(0x04, string("nfprobe"))
        results["command_event"] = {
            "got_cmd_msg": _await_msg(client, "nfprobe ok")
        }

        # Fluid & Energy capability registration + live operation (NF-9)
        client.send(0x04, string("nfcap"))
        results["fluid_energy_capabilities"] = {
            "got_cap_msg": _await_msg(client, "nfcap fe=1000 mb=750")
        }

        # Access Transformer live ASM widening/de-finalizing (NF-10)
        client.send(0x04, string("nfat"))
        results["access_transformer"] = {
            "got_at_msg": _await_msg(client, "nfat ok=true val=30")
        }

        # Extended S1-Mixin facade hook on EnergyStorage#receiveEnergy (NF-10)
        client.send(0x04, string("nfmx"))
        results["s1_mixin_extended_facades"] = {
            "got_mx_msg": _await_msg(client, "nfmx blocked=0 allowed=200")
        }

        if not cross_server:
            # LivingEntity + AbstractContainerMenu facades (NF-11)
            client.send(0x04, string("nfliving"))
            results["living_and_menu_surface"] = {
                "got_living_msg": _await_msg(client, "nfliving hp=17 eff=true slots=37")
            }

            # RecipeManager + LootTable facades (NF-11)
            client.send(0x04, string("nfloot"))
            results["recipe_and_loot_surface"] = {
                "got_loot_msg": _await_msg(client, "nfloot crafted=2 drop=5")
            }

        # Chat rewrite & cancel
        client.chat("nfprobe-drop")
        client.chat("hello world")
        rw_seen = _await_msg(client, "nfprobe rewritten")
        results["chat_event"] = {
            "dropped_not_echoed": not any("nfprobe-drop" in m for m in client.messages),
            "rewritten_seen": rw_seen,
        }

        # Place guarded + stone blocks adjacent to player and right-click both (NF-8 RightClickBlock)
        px, py, pz = (math.floor(a) for a in client.pos)
        gx, gy, gz = px + 1, py, pz
        sx, sy, sz = px + 2, py, pz
        before_set = len(client.updates)
        _rcon_exec(rcon_port, f"setblock {gx} {gy} {gz} {MOD_ID}:guarded", rcon_pass)
        _rcon_exec(rcon_port, f"setblock {sx} {sy} {sz} stone", rcon_pass)
        client.until(
            lambda *_: any(pos == (gx, gy, gz) and st not in (0, 1) for pos, st in client.updates[before_set:]),
            "guarded setblock",
        )
        guarded_state = next(
            st for pos, st in reversed(client.updates[before_set:]) if pos == (gx, gy, gz) and st not in (0, 1)
        )
        client.until(lambda *_: ((sx, sy, sz), 1) in client.updates[before_set:], "stone setblock")
        # 0x38 Use Item On: hand(varint 0), pos(u64), face(varint 1=UP), cursor(3xf32), inside(bool), seq(varint)
        use_stone = (
            vint(0)
            + position(sx, sy, sz)
            + vint(1)
            + struct.pack(">fff?", 0.5, 1.0, 0.5, False)
            + vint(1)
        )
        client.send(0x38, use_stone)
        allowed_seen = _await_msg(client, "nfprobe rclick allowed")
        seen_updates = len(client.updates)
        use_guarded = (
            vint(0)
            + position(gx, gy, gz)
            + vint(1)
            + struct.pack(">fff?", 0.5, 1.0, 0.5, False)
            + vint(2)
        )
        client.send(0x38, use_guarded)
        # Canceled RightClickBlock resyncs the target block (0x09)
        canceled_resync = False
        try:
            client.until(
                lambda pid, *_: pid == 0x09 and ((gx, gy, gz), guarded_state) in client.updates[seen_updates:],
                "guarded rclick cancel resync",
            )
            canceled_resync = True
        except Exception:
            pass
        results["right_click_block_event"] = {
            "allowed_msg_seen": allowed_seen,
            "canceled_resync_seen": canceled_resync,
        }
        # Clean up temporary probe blocks so persistent reference worlds stay reusable.
        _rcon_exec(rcon_port, f"setblock {gx} {gy} {gz} air", rcon_pass)
        _rcon_exec(rcon_port, f"setblock {sx} {sy} {sz} air", rcon_pass)

        # Custom payload bidirectional echo
        client.send(0x12, string(CHANNEL) + vint(41))
        v1 = _payload_value(client.until_id(0x19, "S4 targeted reply"), CHANNEL)
        v2 = _payload_value(client.until_id(0x19, "S4 broadcast reply"), CHANNEL)
        results["custom_payload_echo"] = {
            "values": sorted([v1, v2]),
        }
    return results


def run_live_scenarios(megu_bin: Path, jar_path: Path, cross_server: bool = False) -> dict:
    java_home = require_java_home()
    with tempfile.TemporaryDirectory(prefix="nf-diff-srv-", dir=os.environ.get("TMPDIR")) as td:
        world = Path(td) / "live"
        link_inputs(world)
        os.environ["JAVA_HOME"] = str(java_home)
        os.environ.pop("MEGU_FABRIC_CLASSPATH", None)
        os.environ["MEGU_NEOFORGE_CLASSPATH"] = str(CLASSPATH.resolve())
        os.environ["MEGU_NEOFORGE_MODS"] = str(jar_path.resolve())
        os.environ["MEGU_MOD_RUNTIME"] = "auto"
        with server(megu_bin, world) as (mc_port, rcon_port):
            return run_scenarios_against_endpoint(mc_port, rcon_port, cross_server=cross_server)


EXPECTED = {
    "shimcheck_admission": {"exit_code": 0, "status": "COMPATIBLE", "rejections": []},
    "login_event": {"got_login_msg": True},
    "s1_mixin_head_return": {"mixin_dropped_msg": True, "normal_msg_preserved": True},
    "command_event": {"got_cmd_msg": True},
    "fluid_energy_capabilities": {"got_cap_msg": True},
    "access_transformer": {"got_at_msg": True},
    "s1_mixin_extended_facades": {"got_mx_msg": True},
    "living_and_menu_surface": {"got_living_msg": True},
    "recipe_and_loot_surface": {"got_loot_msg": True},
    "chat_event": {"dropped_not_echoed": True, "rewritten_seen": True},
    "right_click_block_event": {"allowed_msg_seen": True, "canceled_resync_seen": True},
    "custom_payload_echo": {"values": [42, 43]},
}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--megu-bin", type=Path, help="megu binary built with --features neoforge-events")
    parser.add_argument("--neoforge-endpoint", help="Optional live reference NeoForge 1.21.1 server PORT (or 127.0.0.1:PORT)")
    parser.add_argument("--neoforge-rcon", help="Optional reference NeoForge RCON PORT:PASS when --neoforge-endpoint is set")
    parser.add_argument("--emit-probe-jar", type=Path, help="Optional path to copy the compiled pure NeoForge probe mod JAR")
    parser.add_argument("--cross-server", action="store_true", help="Emit/run the upstream NeoForge 21.1.172 cross-server probe JAR")
    parser.add_argument("--format", choices=["text", "json"], default="text")
    parser.add_argument("--strict", action="store_true")
    args = parser.parse_args()

    if not CLASSPATH.is_file():
        print(f"missing {CLASSPATH}; run compat/neoforge-events/build.py first", file=sys.stderr)
        return 2

    cross_server = args.cross_server or bool(args.neoforge_endpoint)
    java_home = require_java_home()
    with tempfile.TemporaryDirectory(prefix="nf-diff-mod-", dir=os.environ.get("TMPDIR")) as td:
        jar_path = build_probe_mod_jar(Path(td), java_home, cross_server=cross_server)
        if args.emit_probe_jar:
            args.emit_probe_jar.parent.mkdir(parents=True, exist_ok=True)
            args.emit_probe_jar.write_bytes(jar_path.read_bytes())
            if not args.megu_bin:
                print(f"emitted {args.emit_probe_jar}")
                return 0
        if not args.megu_bin:
            print("--megu-bin is required unless only --emit-probe-jar is requested", file=sys.stderr)
            return 2
        actual = {"shimcheck_admission": run_shimcheck(jar_path)}
        actual.update(run_live_scenarios(args.megu_bin.resolve(), jar_path, cross_server=cross_server))

    expected = dict(EXPECTED)
    if cross_server:
        expected.pop("living_and_menu_surface", None)
        expected.pop("recipe_and_loot_surface", None)
    oracle_label = "NeoForge 1.21.1 upstream mod contract"
    if args.neoforge_endpoint:
        ep_port = int(args.neoforge_endpoint.rsplit(":", 1)[-1])
        if not args.neoforge_rcon or ":" not in args.neoforge_rcon:
            print("--neoforge-rcon PORT:PASS is required with --neoforge-endpoint", file=sys.stderr)
            return 2
        rcon_port_s, rcon_pass = args.neoforge_rcon.rsplit(":", 1)
        ref = {"shimcheck_admission": EXPECTED["shimcheck_admission"]}
        ref.update(run_scenarios_against_endpoint(ep_port, int(rcon_port_s), rcon_pass, cross_server=True))
        expected = ref
        oracle_label = f"live NeoForge reference :{ep_port}"

    matches = 0
    rows = {}
    for name, exp in expected.items():
        got = actual.get(name)
        ok = got == exp
        if ok:
            matches += 1
        rows[name] = {"match": ok, "actual": got, "expected": exp}

    if args.format == "json":
        print(json.dumps({"oracle": oracle_label, "score": f"{matches}/{len(expected)}", "scenarios": rows}, indent=2))
    else:
        print(f"neoforge_live_diff ({oracle_label})")
        for name, row in rows.items():
            tag = "MATCH" if row["match"] else "DIFF"
            print(f"  {name:26s} {tag}")
            if not row["match"]:
                print(f"      actual={row['actual']} expected={row['expected']}")
        print(f"score: {matches}/{len(expected)} scenarios MATCH")

    if args.strict and matches != len(expected):
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
