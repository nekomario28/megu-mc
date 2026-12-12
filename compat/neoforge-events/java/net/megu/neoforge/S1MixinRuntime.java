package net.megu.neoforge;

import java.io.IOException;
import java.io.InputStream;
import java.lang.reflect.Constructor;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.lang.reflect.Modifier;
import java.net.URL;
import java.net.URLClassLoader;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

/** Bounded S1-Mixin runtime dispatcher for verified HEAD / RETURN / TAIL @Inject hooks. */
public final class S1MixinRuntime {
    public record Plan(
        String targetInternal,
        String targetMethod,
        String atPoint,
        String mixinInternal,
        String injectorMethod,
        String injectorDesc,
        boolean cancellable
    ) { }

    private record BoundHook(Plan plan, Method method, Object receiver, boolean wantsArgs, boolean returnable) { }

    private static volatile boolean active;
    private static final Map<String, List<BoundHook>> HEAD_HOOKS = new HashMap<>();
    private static final Map<String, List<BoundHook>> RETURN_HOOKS = new HashMap<>();
    private static final Map<String, List<Plan>> PLANS_BY_TARGET = new HashMap<>();

    private S1MixinRuntime() { }

    public static boolean isActive() {
        return active;
    }

    public static synchronized int activeHookCount() {
        int total = 0;
        for (var list : HEAD_HOOKS.values()) total += list.size();
        for (var list : RETURN_HOOKS.values()) total += list.size();
        return total;
    }

    public static synchronized void clear() {
        active = false;
        HEAD_HOOKS.clear();
        RETURN_HOOKS.clear();
        PLANS_BY_TARGET.clear();
    }

    public static synchronized void registerPlans(List<Plan> plans, ClassLoader loader) throws Exception {
        Objects.requireNonNull(plans);
        Objects.requireNonNull(loader);
        if (plans.isEmpty()) return;
        Map<String, Object> mixinInstances = new HashMap<>();
        for (Plan plan : plans) {
            PLANS_BY_TARGET.computeIfAbsent(plan.targetInternal(), ignored -> new ArrayList<>()).add(plan);
            Class<?> mixinClass = Class.forName(plan.mixinInternal().replace('/', '.'), false, loader);
            Method target = findInjectorMethod(mixinClass, plan.injectorMethod(), plan.injectorDesc());
            target.setAccessible(true);
            Object receiver = null;
            if (!Modifier.isStatic(target.getModifiers())) {
                receiver = mixinInstances.get(plan.mixinInternal());
                if (receiver == null) {
                    Constructor<?> ctor = mixinClass.getDeclaredConstructor();
                    ctor.setAccessible(true);
                    receiver = ctor.newInstance();
                    mixinInstances.put(plan.mixinInternal(), receiver);
                }
            }
            Class<?>[] params = target.getParameterTypes();
            boolean hasCi = params.length > 0 && CallbackInfo.class.isAssignableFrom(params[params.length - 1]);
            boolean returnable = params.length > 0 && CallbackInfoReturnable.class.isAssignableFrom(params[params.length - 1]);
            boolean wantsArgs = hasCi ? params.length > 1 : params.length > 0;
            BoundHook hook = new BoundHook(plan, target, receiver, wantsArgs, returnable);
            String key = plan.targetInternal() + "#" + plan.targetMethod();
            if ("HEAD".equals(plan.atPoint())) {
                HEAD_HOOKS.computeIfAbsent(key, ignored -> new ArrayList<>()).add(hook);
            } else {
                RETURN_HOOKS.computeIfAbsent(key, ignored -> new ArrayList<>()).add(hook);
            }
        }
        active = !HEAD_HOOKS.isEmpty() || !RETURN_HOOKS.isEmpty();
    }

    public static CallbackInfoReturnable<Object> dispatchHead(String targetInternal, String method,
                                                              Object self, Object[] args) {
        if (!active) return null;
        List<BoundHook> hooks = HEAD_HOOKS.get(targetInternal + "#" + method);
        if (hooks == null || hooks.isEmpty()) return null;
        boolean anyCancellable = false;
        for (BoundHook hook : hooks) {
            if (hook.plan().cancellable()) {
                anyCancellable = true;
                break;
            }
        }
        CallbackInfoReturnable<Object> ci = new CallbackInfoReturnable<>(method, anyCancellable);
        for (BoundHook hook : hooks) {
            invokeHook(hook, args, ci);
            if (ci.isCancelled()) break;
        }
        return ci;
    }

    public static void dispatchReturn(String targetInternal, String method, Object self, Object[] args) {
        if (!active) return;
        List<BoundHook> hooks = RETURN_HOOKS.get(targetInternal + "#" + method);
        if (hooks == null || hooks.isEmpty()) return;
        CallbackInfoReturnable<Object> ci = new CallbackInfoReturnable<>(method, false);
        for (BoundHook hook : hooks) {
            invokeHook(hook, args, ci);
        }
    }

    private static void invokeHook(BoundHook hook, Object[] targetArgs, CallbackInfoReturnable<Object> ci) {
        Class<?>[] params = hook.method().getParameterTypes();
        Object[] callArgs = new Object[params.length];
        if (params.length == 0) {
            // no-arg injector
        } else if (!hook.wantsArgs()) {
            callArgs[0] = ci;
        } else {
            int copyCount = Math.min(targetArgs == null ? 0 : targetArgs.length, params.length - 1);
            for (int i = 0; i < copyCount; i++) {
                callArgs[i] = targetArgs[i];
            }
            callArgs[params.length - 1] = ci;
        }
        try {
            hook.method().invoke(hook.receiver(), callArgs);
        } catch (InvocationTargetException error) {
            Throwable cause = error.getCause();
            if (cause instanceof RuntimeException re) throw re;
            if (cause instanceof Error err) throw err;
            throw new IllegalStateException("S1-Mixin injector failed: " + hook.plan().mixinInternal()
                + "#" + hook.plan().injectorMethod(), cause);
        } catch (IllegalAccessException error) {
            throw new IllegalStateException("S1-Mixin injector inaccessible", error);
        }
    }

    private static Method findInjectorMethod(Class<?> mixinClass, String name, String desc) {
        for (Method m : mixinClass.getDeclaredMethods()) {
            if (m.getName().equals(name) && org.objectweb.asm.Type.getMethodDescriptor(m).equals(desc)) {
                return m;
            }
        }
        throw new IllegalStateException("S1-Mixin injector method not found: "
            + mixinClass.getName() + "#" + name + desc);
    }

    /** URLClassLoader that applies S1AccessTransformer and S1MixinTransformer to mod classes. */
    public static final class S1MixinClassLoader extends URLClassLoader {
        private final Map<String, List<Plan>> targetPlans;
        private final Map<String, List<S1AccessTransformer.Rule>> targetAtRules;

        public S1MixinClassLoader(URL[] urls, ClassLoader parent, List<Plan> plans,
                                  List<S1AccessTransformer.Rule> atRules) {
            super(urls, parent);
            this.targetPlans = new HashMap<>();
            for (Plan plan : plans) {
                this.targetPlans.computeIfAbsent(plan.targetInternal(), ignored -> new ArrayList<>()).add(plan);
            }
            this.targetAtRules = new HashMap<>();
            for (S1AccessTransformer.Rule rule : atRules) {
                this.targetAtRules.computeIfAbsent(rule.targetInternal(), ignored -> new ArrayList<>()).add(rule);
            }
        }

        @Override
        protected Class<?> findClass(String name) throws ClassNotFoundException {
            String internal = name.replace('.', '/');
            List<Plan> plans = targetPlans.get(internal);
            List<S1AccessTransformer.Rule> atRules = targetAtRules.get(internal);
            if ((plans == null || plans.isEmpty()) && (atRules == null || atRules.isEmpty())) {
                return super.findClass(name);
            }
            String resource = internal + ".class";
            try (InputStream stream = getResourceAsStream(resource)) {
                if (stream == null) throw new ClassNotFoundException(name);
                byte[] bytes = stream.readAllBytes();
                if (atRules != null && !atRules.isEmpty()) {
                    bytes = S1AccessTransformer.transform(bytes, atRules);
                }
                if (plans != null && !plans.isEmpty()) {
                    bytes = S1MixinTransformer.transform(bytes, plans);
                }
                return defineClass(name, bytes, 0, bytes.length);
            } catch (IOException error) {
                throw new ClassNotFoundException(name, error);
            }
        }
    }
}
