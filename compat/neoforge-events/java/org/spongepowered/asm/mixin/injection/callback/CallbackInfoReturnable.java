package org.spongepowered.asm.mixin.injection.callback;

public class CallbackInfoReturnable<R> extends CallbackInfo {
    private R returnValue;

    public CallbackInfoReturnable(String id, boolean cancellable) {
        super(id, cancellable);
    }

    public CallbackInfoReturnable(String id, boolean cancellable, R returnValue) {
        super(id, cancellable);
        this.returnValue = returnValue;
    }

    public void setReturnValue(R returnValue) {
        cancel();
        this.returnValue = returnValue;
    }

    public R getReturnValue() {
        return returnValue;
    }

    public boolean getReturnValueZ() {
        return returnValue instanceof Boolean b && b;
    }

    public int getReturnValueI() {
        return returnValue instanceof Number n ? n.intValue() : 0;
    }
}
