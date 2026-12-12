package net.megu.neoforge;

import java.util.List;
import org.objectweb.asm.ClassReader;
import org.objectweb.asm.ClassVisitor;
import org.objectweb.asm.ClassWriter;
import org.objectweb.asm.Label;
import org.objectweb.asm.MethodVisitor;
import org.objectweb.asm.Opcodes;
import org.objectweb.asm.Type;

/** ASM 9.10.1 bytecode transformer for bounded S1-Mixin HEAD / RETURN / TAIL @Inject points. */
public final class S1MixinTransformer {
    private static final String RUNTIME_INTERNAL = "net/megu/neoforge/S1MixinRuntime";
    private static final String CIR_INTERNAL = "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable";

    private S1MixinTransformer() { }

    public static byte[] transform(byte[] classBytes, List<S1MixinRuntime.Plan> plans) {
        if (plans == null || plans.isEmpty()) return classBytes;
        ClassReader reader = new ClassReader(classBytes);
        ClassWriter writer = new ClassWriter(reader, ClassWriter.COMPUTE_MAXS | ClassWriter.COMPUTE_FRAMES);
        reader.accept(new ClassVisitor(Opcodes.ASM9, writer) {
            private String ownerInternal;

            @Override
            public void visit(int version, int access, String name, String signature,
                              String superName, String[] interfaces) {
                this.ownerInternal = name;
                super.visit(version, access, name, signature, superName, interfaces);
            }

            @Override
            public MethodVisitor visitMethod(int access, String name, String descriptor,
                                             String signature, String[] exceptions) {
                MethodVisitor mv = super.visitMethod(access, name, descriptor, signature, exceptions);
                boolean hasHead = false;
                boolean hasReturn = false;
                boolean headCancellable = false;
                for (S1MixinRuntime.Plan plan : plans) {
                    if (plan.targetInternal().equals(ownerInternal) && plan.targetMethod().equals(name)) {
                        if ("HEAD".equals(plan.atPoint())) {
                            hasHead = true;
                            if (plan.cancellable()) headCancellable = true;
                        } else if ("RETURN".equals(plan.atPoint()) || "TAIL".equals(plan.atPoint())) {
                            hasReturn = true;
                        }
                    }
                }
                if (!hasHead && !hasReturn) return mv;
                boolean isStatic = (access & Opcodes.ACC_STATIC) != 0;
                return new InjectMethodVisitor(mv, ownerInternal, name, descriptor, isStatic,
                    hasHead, headCancellable, hasReturn);
            }
        }, 0);
        return writer.toByteArray();
    }

    private static final class InjectMethodVisitor extends MethodVisitor {
        private final String ownerInternal;
        private final String methodName;
        private final String descriptor;
        private final boolean isStatic;
        private final boolean hasHead;
        private final boolean headCancellable;
        private final boolean hasReturn;

        InjectMethodVisitor(MethodVisitor mv, String ownerInternal, String methodName, String descriptor,
                            boolean isStatic, boolean hasHead, boolean headCancellable, boolean hasReturn) {
            super(Opcodes.ASM9, mv);
            this.ownerInternal = ownerInternal;
            this.methodName = methodName;
            this.descriptor = descriptor;
            this.isStatic = isStatic;
            this.hasHead = hasHead;
            this.headCancellable = headCancellable;
            this.hasReturn = hasReturn;
        }

        @Override
        public void visitCode() {
            super.visitCode();
            if (!hasHead) return;
            mv.visitLdcInsn(ownerInternal);
            mv.visitLdcInsn(methodName);
            if (isStatic) mv.visitInsn(Opcodes.ACONST_NULL);
            else mv.visitVarInsn(Opcodes.ALOAD, 0);
            emitBoxedArgsArray();
            mv.visitMethodInsn(Opcodes.INVOKESTATIC, RUNTIME_INTERNAL, "dispatchHead",
                "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/Object;[Ljava/lang/Object;)L" + CIR_INTERNAL + ";",
                false);
            if (!headCancellable) {
                mv.visitInsn(Opcodes.POP);
                return;
            }
            Label continueLabel = new Label();
            mv.visitInsn(Opcodes.DUP);
            mv.visitJumpInsn(Opcodes.IFNULL, continueLabel);
            mv.visitInsn(Opcodes.DUP);
            mv.visitMethodInsn(Opcodes.INVOKEVIRTUAL, CIR_INTERNAL, "isCancelled", "()Z", false);
            mv.visitJumpInsn(Opcodes.IFEQ, continueLabel);
            emitEarlyReturn();
            mv.visitLabel(continueLabel);
            mv.visitInsn(Opcodes.POP);
        }

        @Override
        public void visitInsn(int opcode) {
            if (hasReturn && isReturnOpcode(opcode)) {
                mv.visitLdcInsn(ownerInternal);
                mv.visitLdcInsn(methodName);
                if (isStatic) mv.visitInsn(Opcodes.ACONST_NULL);
                else mv.visitVarInsn(Opcodes.ALOAD, 0);
                emitBoxedArgsArray();
                mv.visitMethodInsn(Opcodes.INVOKESTATIC, RUNTIME_INTERNAL, "dispatchReturn",
                    "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/Object;[Ljava/lang/Object;)V",
                    false);
            }
            super.visitInsn(opcode);
        }

        private void emitEarlyReturn() {
            Type ret = Type.getReturnType(descriptor);
            switch (ret.getSort()) {
                case Type.VOID -> {
                    mv.visitInsn(Opcodes.POP);
                    mv.visitInsn(Opcodes.RETURN);
                }
                case Type.BOOLEAN -> {
                    mv.visitMethodInsn(Opcodes.INVOKEVIRTUAL, CIR_INTERNAL, "getReturnValueZ", "()Z", false);
                    mv.visitInsn(Opcodes.IRETURN);
                }
                case Type.INT, Type.BYTE, Type.SHORT, Type.CHAR -> {
                    mv.visitMethodInsn(Opcodes.INVOKEVIRTUAL, CIR_INTERNAL, "getReturnValueI", "()I", false);
                    mv.visitInsn(Opcodes.IRETURN);
                }
                case Type.OBJECT, Type.ARRAY -> {
                    mv.visitMethodInsn(Opcodes.INVOKEVIRTUAL, CIR_INTERNAL, "getReturnValue", "()Ljava/lang/Object;", false);
                    mv.visitTypeInsn(Opcodes.CHECKCAST, ret.getInternalName());
                    mv.visitInsn(Opcodes.ARETURN);
                }
                default -> {
                    mv.visitInsn(Opcodes.POP);
                    mv.visitInsn(Opcodes.RETURN);
                }
            }
        }

        private void emitBoxedArgsArray() {
            Type[] argTypes = Type.getArgumentTypes(descriptor);
            pushInt(argTypes.length);
            mv.visitTypeInsn(Opcodes.ANEWARRAY, "java/lang/Object");
            int localIndex = isStatic ? 0 : 1;
            for (int i = 0; i < argTypes.length; i++) {
                Type t = argTypes[i];
                mv.visitInsn(Opcodes.DUP);
                pushInt(i);
                switch (t.getSort()) {
                    case Type.BOOLEAN -> {
                        mv.visitVarInsn(Opcodes.ILOAD, localIndex);
                        mv.visitMethodInsn(Opcodes.INVOKESTATIC, "java/lang/Boolean", "valueOf", "(Z)Ljava/lang/Boolean;", false);
                    }
                    case Type.BYTE -> {
                        mv.visitVarInsn(Opcodes.ILOAD, localIndex);
                        mv.visitMethodInsn(Opcodes.INVOKESTATIC, "java/lang/Byte", "valueOf", "(B)Ljava/lang/Byte;", false);
                    }
                    case Type.CHAR -> {
                        mv.visitVarInsn(Opcodes.ILOAD, localIndex);
                        mv.visitMethodInsn(Opcodes.INVOKESTATIC, "java/lang/Character", "valueOf", "(C)Ljava/lang/Character;", false);
                    }
                    case Type.SHORT -> {
                        mv.visitVarInsn(Opcodes.ILOAD, localIndex);
                        mv.visitMethodInsn(Opcodes.INVOKESTATIC, "java/lang/Short", "valueOf", "(S)Ljava/lang/Short;", false);
                    }
                    case Type.INT -> {
                        mv.visitVarInsn(Opcodes.ILOAD, localIndex);
                        mv.visitMethodInsn(Opcodes.INVOKESTATIC, "java/lang/Integer", "valueOf", "(I)Ljava/lang/Integer;", false);
                    }
                    case Type.FLOAT -> {
                        mv.visitVarInsn(Opcodes.FLOAD, localIndex);
                        mv.visitMethodInsn(Opcodes.INVOKESTATIC, "java/lang/Float", "valueOf", "(F)Ljava/lang/Float;", false);
                    }
                    case Type.LONG -> {
                        mv.visitVarInsn(Opcodes.LLOAD, localIndex);
                        mv.visitMethodInsn(Opcodes.INVOKESTATIC, "java/lang/Long", "valueOf", "(J)Ljava/lang/Long;", false);
                    }
                    case Type.DOUBLE -> {
                        mv.visitVarInsn(Opcodes.DLOAD, localIndex);
                        mv.visitMethodInsn(Opcodes.INVOKESTATIC, "java/lang/Double", "valueOf", "(D)Ljava/lang/Double;", false);
                    }
                    default -> mv.visitVarInsn(Opcodes.ALOAD, localIndex);
                }
                mv.visitInsn(Opcodes.AASTORE);
                localIndex += t.getSize();
            }
        }

        private void pushInt(int value) {
            if (value >= -1 && value <= 5) mv.visitInsn(Opcodes.ICONST_0 + value);
            else if (value >= Byte.MIN_VALUE && value <= Byte.MAX_VALUE) mv.visitIntInsn(Opcodes.BIPUSH, value);
            else mv.visitIntInsn(Opcodes.SIPUSH, value);
        }

        private static boolean isReturnOpcode(int opcode) {
            return opcode == Opcodes.RETURN || opcode == Opcodes.IRETURN || opcode == Opcodes.LRETURN
                || opcode == Opcodes.FRETURN || opcode == Opcodes.DRETURN || opcode == Opcodes.ARETURN;
        }
    }
}
