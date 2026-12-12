package net.megu.neoforge;
import net.neoforged.neoforge.common.NeoForge;
import net.neoforged.neoforge.event.level.BlockEvent.FarmlandTrampleEvent;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.entity.Entity;
import net.minecraft.core.BlockPos;
import net.megu.probe.Host;
import java.util.List;
import java.util.Objects;
import java.util.function.Function;
import com.mojang.brigadier.CommandDispatcher;
import com.mojang.brigadier.Command;
import com.mojang.brigadier.context.CommandContext;
import net.minecraft.commands.CommandBuildContext;
import net.minecraft.commands.CommandSourceStack;
import net.minecraft.commands.Commands;
import net.minecraft.network.chat.Component;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.world.entity.LivingEntity;
import net.minecraft.world.entity.player.Player;
import net.neoforged.bus.api.Event;
import net.neoforged.bus.api.ICancellableEvent;
import net.neoforged.neoforge.common.util.BlockSnapshot;
import net.neoforged.neoforge.common.damagesource.DamageContainer;
import net.neoforged.neoforge.event.RegisterCommandsEvent;
import net.neoforged.neoforge.event.ServerChatEvent;
import net.neoforged.neoforge.event.entity.living.LivingDamageEvent;
import net.neoforged.neoforge.event.entity.living.LivingDeathEvent;
import net.neoforged.neoforge.event.entity.EntityJoinLevelEvent;
import net.neoforged.neoforge.event.entity.player.PlayerEvent;
import net.neoforged.neoforge.event.entity.player.PlayerInteractEvent;
import net.neoforged.neoforge.event.level.BlockEvent;
import net.neoforged.neoforge.event.tick.ServerTickEvent;
import net.minecraft.core.Direction;
import net.minecraft.world.InteractionHand;
import net.minecraft.world.item.ItemStack;
/** Dispatches events against Java snapshots and returns mutations for the Rust host. */
public final class ServerHooks {
    public static void land(int x, int y, int z, float distance) {
        DirectBatchBridge.requireOutsideBatch();
        S4NetworkBridge.requireOutsideDispatch();
        S4CapabilityBridge.requireOutsideQuery();
        // This legacy JNI entry point has no dimension argument.
        var event = new FarmlandTrampleEvent(new Level(-1), new BlockPos(x,y,z),
            new BlockState(), distance, new Entity());
        NeoForge.EVENT_BUS.post(event);
        if (!event.isCanceled()) Host.setBlock(x,y,z,10);
    }

    /** The host applies each eligible block write with its own CAS guard. */
    public record DispatchResult(boolean canceled, List<MutationBuffer.Mutation> mutations) { }

    record DamageResult(float damage, List<MutationBuffer.Mutation> mutations) { }

    private record PostedEvent(DispatchResult result, MutationBuffer.Mutation response) {
        String encode() {
            return MutationBuffer.encode(result.canceled(), result.mutations(), response);
        }
    }

    private static PostedEvent dispatch(Event event) {
        return dispatch(event, posted -> null);
    }

    private static <E extends Event> PostedEvent dispatch(E event, Function<E, MutationBuffer.Mutation> afterPost) {
        MutationBuffer.beginEvent();
        try {
            NeoForge.EVENT_BUS.post(event);
            boolean canceled = event instanceof ICancellableEvent cancellable && cancellable.isCanceled();
            var response = canceled ? null : afterPost.apply(event);
            if (canceled) MutationBuffer.cancelCurrent();
            else if (response != null) MutationBuffer.append(response);
            MutationBuffer.endEvent();
            // Nested dispatches accumulate into their enclosing scope.
            if (MutationBuffer.depth() != 0) {
                return new PostedEvent(new DispatchResult(canceled, List.of()), null);
            }
            return new PostedEvent(new DispatchResult(canceled, MutationBuffer.commitBatch()), response);
        } catch (RuntimeException | Error error) {
            MutationBuffer.discardAll();
            throw error;
        }
    }

    public static DispatchResult onBlockBreak(Level level, BlockPos pos, BlockState state,
                                               Player player, int expToDrop) {
        return blockBreak(level, pos, state, player, expToDrop).result();
    }

    private static PostedEvent blockBreak(Level level, BlockPos pos, BlockState state,
                                          Player player, int expToDrop) {
        level.snapshotBlock(pos, state);
        BlockEvent.BreakEvent event = new BlockEvent.BreakEvent(level, pos, state, player);
        event.setExpToDrop(expToDrop);
        return dispatch(event, posted -> posted.getExpToDrop() == expToDrop
            ? null : new MutationBuffer.BreakExp(posted.getExpToDrop()));
    }

    public static DispatchResult onBlockPlace(Level level, BlockPos pos, BlockState replaced,
                                               BlockState placed, BlockState against, Entity entity) {
        return blockPlace(level, pos, replaced, placed, against, entity).result();
    }

    private static PostedEvent blockPlace(Level level, BlockPos pos, BlockState replaced,
                                          BlockState placed, BlockState against, Entity entity) {
        level.snapshotBlock(pos, replaced);
        BlockSnapshot snapshot = new BlockSnapshot(level, pos, replaced, placed);
        return dispatch(new BlockEvent.EntityPlaceEvent(snapshot, against, entity));
    }

    public static DispatchResult onPlayerLoggedIn(Player player) {
        return dispatch(new PlayerEvent.PlayerLoggedInEvent(player)).result();
    }

    public static DispatchResult onPlayerLoggedOut(Player player) {
        return dispatch(new PlayerEvent.PlayerLoggedOutEvent(player)).result();
    }

    static DispatchResult onServerTickPre(boolean hasTime) {
        return serverTickPre(hasTime).result();
    }

    static DispatchResult onServerTickPost(boolean hasTime) {
        return serverTickPost(hasTime).result();
    }

    /**
     * Host entry for the tick head. The Rust tick owns the loop; this only posts
     * {@code ServerTickEvent.Pre} against the frozen listener set and stages the
     * listeners' mutations for the host to apply.
     */
    public static String dispatchServerTickPreEncoded(boolean hasTime) {
        return serverTickPre(hasTime).encode();
    }

    /** Host entry for the tick tail; same staging contract as the head. */
    public static String dispatchServerTickPostEncoded(boolean hasTime) {
        return serverTickPost(hasTime).encode();
    }

    private static PostedEvent serverTickPre(boolean hasTime) {
        requireHostDispatch();
        return dispatch(new ServerTickEvent.Pre(hasTime));
    }

    private static PostedEvent serverTickPost(boolean hasTime) {
        requireHostDispatch();
        return dispatch(new ServerTickEvent.Post(hasTime));
    }

    static DamageResult onLivingDamagePre(LivingEntity entity, float originalDamage, float reducedDamage) {
        var posted = livingDamagePre(entity, originalDamage, reducedDamage);
        return new DamageResult(posted.container().getNewDamage(), posted.event().result().mutations());
    }

    /**
     * Host entry for the pre-absorption damage phase. The Rust hurt seam is
     * entity-agnostic (it carries the amount only), so a listener observes this
     * host living-entity view rather than the damage receiver's identity; the
     * rewritten amount and the staged mutations are what the host consumes.
     *
     * <p>Wire: {@code D<tab><new damage>} then the standard S1 batch for the
     * staged mutations.
     */
    public static String dispatchLivingDamagePreEncoded(float originalDamage, float reducedDamage) {
        var posted = livingDamagePre(new HostLivingEntity(), originalDamage, reducedDamage);
        return "D\t" + posted.container().getNewDamage() + "\n" + posted.event().encode();
    }

    private record DamageDispatch(DamageContainer container, PostedEvent event) { }

    private static DamageDispatch livingDamagePre(LivingEntity entity, float originalDamage, float reducedDamage) {
        requireHostDispatch();
        requireDamage(originalDamage);
        requireDamage(reducedDamage);
        var container = new DamageContainer(originalDamage, reducedDamage);
        var event = new LivingDamageEvent.Pre(Objects.requireNonNull(entity), container);
        var posted = dispatch(event, publish -> {
            requireDamage(publish.getNewDamage());
            return null;
        });
        return new DamageDispatch(container, posted);
    }

    /**
     * The damage receiver the entity-agnostic host seam can name: a living
     * entity with no position, dimension, or player identity. A listener that
     * inspects identity sees this view, never a fabricated player.
     */
    static final class HostLivingEntity extends LivingEntity { }

    private static void requireHostDispatch() {
        DirectBatchBridge.requireOwner();
        DirectBatchBridge.requireOutsideBatch();
        S4NetworkBridge.requireOutsideDispatch();
        S4CapabilityBridge.requireOutsideQuery();
        if (MutationBuffer.depth() != 0) throw new IllegalStateException("Host dispatch requires an outermost event");
    }

    private static void requireDamage(float damage) {
        if (!Float.isFinite(damage) || damage < 0) throw new IllegalArgumentException("Invalid host damage amount");
    }

    public static DispatchResult onServerChat(ServerPlayer player, String rawText) {
        return serverChat(player, rawText).result();
    }

    private static PostedEvent serverChat(ServerPlayer player, String rawText) {
        ServerChatEvent event = new ServerChatEvent(player, rawText, Component.literal(rawText));
        return dispatch(event, posted -> {
            String message = posted.getMessage().getString();
            return rawText.equals(message) ? null : new MutationBuffer.ChatMessage(message);
        });
    }

    public static DispatchResult onRegisterCommands() {
        return registerCommands().result();
    }

    private static PostedEvent registerCommands() {
        CommandDispatcher.clearRegisteredCommands();
        try {
            PostedEvent posted = dispatch(new RegisterCommandsEvent(new CommandDispatcher<CommandSourceStack>(),
                Commands.CommandSelection.DEDICATED, new CommandBuildContext()));
            if (posted.result().canceled()) CommandDispatcher.clearRegisteredCommands();
            return posted;
        } catch (RuntimeException | Error error) {
            CommandDispatcher.clearRegisteredCommands();
            throw error;
        }
    }

    public static DispatchResult onExecuteCommand(Level level, ServerPlayer player, String literal) {
        return executeCommand(level, player, new BlockPos(0, 0, 0), literal);
    }

    private static DispatchResult executeCommand(Level level, ServerPlayer player, BlockPos position, String literal) {
        Objects.requireNonNull(level);
        Objects.requireNonNull(player);
        @SuppressWarnings("unchecked")
        Command<CommandSourceStack> command = (Command<CommandSourceStack>)
            CommandDispatcher.getRegisteredCommand(Objects.requireNonNull(literal));
        if (command == null) throw new IllegalArgumentException("Unknown command: " + literal);
        MutationBuffer.beginEvent();
        try {
            command.run(new CommandContext<>(new CommandSourceStack(level, player, position)));
            MutationBuffer.endEvent();
            if (MutationBuffer.depth() != 0) return new DispatchResult(false, List.of());
            return new DispatchResult(false, MutationBuffer.commitBatch());
        } catch (RuntimeException | Error error) {
            MutationBuffer.discardAll();
            throw error;
        }
    }

    public static String dispatchCommandEncoded(int dimension, int x, int y, int z,
                                                String playerName, String literal) {
        var player = new ServerPlayer(0, playerName);
        var result = executeCommand(new Level(MutationBuffer.requireDimension(dimension)), player,
            new BlockPos(x, y, z), literal);
        return MutationBuffer.encode(result.canceled(), result.mutations(), null);
    }

    public static String dispatchBlockBreakEncoded(int dim, int x, int y, int z, int state,
                                                   int playerEid, String playerName, int expToDrop) {
        return blockBreak(new Level(MutationBuffer.requireDimension(dim)), new BlockPos(x, y, z),
            new BlockState(state), new ServerPlayer(playerEid, playerName), expToDrop).encode();
    }

    public static String dispatchBlockPlaceEncoded(int dim, int x, int y, int z, int replaced,
                                                   int placed, int against, int playerEid, String playerName) {
        return blockPlace(new Level(MutationBuffer.requireDimension(dim)), new BlockPos(x, y, z),
            new BlockState(replaced), new BlockState(placed), new BlockState(against),
            new ServerPlayer(playerEid, playerName)).encode();
    }

    public static String dispatchPlayerLoginEncoded(int playerEid, String playerName) {
        return dispatch(new PlayerEvent.PlayerLoggedInEvent(new ServerPlayer(playerEid, playerName))).encode();
    }

    public static String dispatchPlayerLogoutEncoded(int playerEid, String playerName) {
        return dispatch(new PlayerEvent.PlayerLoggedOutEvent(new ServerPlayer(playerEid, playerName))).encode();
    }

    public static String dispatchServerChatEncoded(int playerEid, String playerName, String rawText) {
        return serverChat(new ServerPlayer(playerEid, playerName), rawText).encode();
    }

    public static String dispatchRegisterCommandsEncoded() {
        return registerCommands().encode();
    }

    public static String dispatchRightClickBlockEncoded(int dim, int x, int y, int z, int state,
                                                        int faceOrd, int handOrd,
                                                        int playerEid, String playerName) {
        requireHostDispatch();
        Level level = new Level(MutationBuffer.requireDimension(dim));
        BlockPos pos = new BlockPos(x, y, z);
        level.snapshotBlock(pos, new BlockState(state));
        Direction[] dirs = Direction.values();
        Direction face = (faceOrd >= 0 && faceOrd < dirs.length) ? dirs[faceOrd] : Direction.UP;
        InteractionHand hand = handOrd == 1 ? InteractionHand.OFF_HAND : InteractionHand.MAIN_HAND;
        return dispatch(new PlayerInteractEvent.RightClickBlock(
            new ServerPlayer(playerEid, playerName), hand, pos, face, level, ItemStack.EMPTY)).encode();
    }

    public static String dispatchLivingDeathEncoded() {
        requireHostDispatch();
        return dispatch(new LivingDeathEvent(new HostLivingEntity())).encode();
    }

    public static String dispatchEntityJoinLevelEncoded(int dim, boolean loadedFromDisk) {
        requireHostDispatch();
        Level level = new Level(MutationBuffer.requireDimension(dim));
        return dispatch(new EntityJoinLevelEvent(new Entity(), level, loadedFromDisk)).encode();
    }
}
