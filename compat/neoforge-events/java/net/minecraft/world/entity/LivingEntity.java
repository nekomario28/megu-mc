package net.minecraft.world.entity;

import java.util.Collection;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.Map;
import net.megu.neoforge.S1MixinRuntime;
import net.minecraft.world.InteractionHand;
import net.minecraft.world.damagesource.DamageSource;
import net.minecraft.world.effect.MobEffect;
import net.minecraft.world.effect.MobEffectInstance;
import net.minecraft.world.item.ItemStack;

/** Base type of the host-supplied living entity view. */
public abstract class LivingEntity extends Entity {
    private float maxHealth = 20.0F;
    private float health = 20.0F;
    private ItemStack mainHandItem = ItemStack.EMPTY;
    private ItemStack offhandItem = ItemStack.EMPTY;
    private final Map<MobEffect, MobEffectInstance> activeEffects = new LinkedHashMap<>();

    public float getHealth() { return health; }

    public void setHealth(float value) {
        this.health = Math.max(0.0F, Math.min(value, maxHealth));
    }

    public float getMaxHealth() { return maxHealth; }

    public void setMaxHealth(float value) {
        this.maxHealth = Math.max(1.0F, value);
        if (this.health > this.maxHealth) this.health = this.maxHealth;
    }

    public void heal(float amount) {
        if (S1MixinRuntime.isActive()) {
            var ci = S1MixinRuntime.dispatchHead("net/minecraft/world/entity/LivingEntity",
                "heal", this, new Object[] {amount});
            if (ci != null && ci.isCancelled()) return;
        }
        if (amount > 0.0F && isAlive()) {
            setHealth(health + amount);
        }
        if (S1MixinRuntime.isActive()) {
            S1MixinRuntime.dispatchReturn("net/minecraft/world/entity/LivingEntity",
                "heal", this, new Object[] {amount});
        }
    }

    public boolean hurt(DamageSource source, float amount) {
        if (S1MixinRuntime.isActive()) {
            var ci = S1MixinRuntime.dispatchHead("net/minecraft/world/entity/LivingEntity",
                "hurt", this, new Object[] {source, amount});
            if (ci != null && ci.isCancelled()) return ci.getReturnValueZ();
        }
        boolean applied = false;
        if (amount > 0.0F && isAlive()) {
            setHealth(health - amount);
            applied = true;
        }
        if (S1MixinRuntime.isActive()) {
            S1MixinRuntime.dispatchReturn("net/minecraft/world/entity/LivingEntity",
                "hurt", this, new Object[] {source, amount});
        }
        return applied;
    }

    public boolean isAlive() { return health > 0.0F; }
    public boolean isDeadOrDying() { return health <= 0.0F; }

    public ItemStack getMainHandItem() { return mainHandItem; }
    public ItemStack getOffhandItem() { return offhandItem; }

    public ItemStack getItemInHand(InteractionHand hand) {
        return hand == InteractionHand.OFF_HAND ? offhandItem : mainHandItem;
    }

    public void setItemInHand(InteractionHand hand, ItemStack stack) {
        ItemStack safe = stack == null ? ItemStack.EMPTY : stack;
        if (hand == InteractionHand.OFF_HAND) this.offhandItem = safe;
        else this.mainHandItem = safe;
    }

    public boolean addEffect(MobEffectInstance instance) {
        if (instance == null) return false;
        activeEffects.put(instance.getEffect(), instance);
        return true;
    }

    public boolean removeEffect(MobEffect effect) {
        return activeEffects.remove(effect) != null;
    }

    public boolean hasEffect(MobEffect effect) {
        return activeEffects.containsKey(effect);
    }

    public MobEffectInstance getEffect(MobEffect effect) {
        return activeEffects.get(effect);
    }

    public Collection<MobEffectInstance> getActiveEffects() {
        return Collections.unmodifiableCollection(activeEffects.values());
    }
}
