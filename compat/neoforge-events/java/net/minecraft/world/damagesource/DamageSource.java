package net.minecraft.world.damagesource;

import net.minecraft.world.entity.Entity;

public class DamageSource {
    private final String msgId;
    private final Entity directEntity;
    private final Entity causingEntity;

    public DamageSource(String msgId) {
        this(msgId, null, null);
    }

    public DamageSource(String msgId, Entity directEntity, Entity causingEntity) {
        this.msgId = msgId == null ? "generic" : msgId;
        this.directEntity = directEntity;
        this.causingEntity = causingEntity;
    }

    public String getMsgId() { return msgId; }
    public Entity getDirectEntity() { return directEntity; }
    public Entity getEntity() { return causingEntity != null ? causingEntity : directEntity; }
}
