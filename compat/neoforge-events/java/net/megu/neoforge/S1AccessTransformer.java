package net.megu.neoforge;

import java.util.ArrayList;
import java.util.List;
import org.objectweb.asm.ClassReader;
import org.objectweb.asm.ClassVisitor;
import org.objectweb.asm.ClassWriter;
import org.objectweb.asm.FieldVisitor;
import org.objectweb.asm.MethodVisitor;
import org.objectweb.asm.Opcodes;

/** Bounded NF-10 Access Transformer parser and ASM 9.10.1 bytecode access/finality rewriter. */
public final class S1AccessTransformer {
    public record Rule(
        String targetInternal,
        String memberName,
        String memberDesc,
        int accessFlag,
        int finalDelta
    ) {
        public boolean isMethod() {
            return memberDesc != null;
        }
    }

    private S1AccessTransformer() { }

    public static List<Rule> parseConfig(String content) {
        List<Rule> rules = new ArrayList<>();
        int lineNo = 0;
        for (String rawLine : content.split("\\r?\\n")) {
            lineNo++;
            int hash = rawLine.indexOf('#');
            String line = (hash >= 0 ? rawLine.substring(0, hash) : rawLine).trim();
            if (line.isEmpty()) continue;
            String[] parts = line.split("\\s+");
            if (parts.length != 3) {
                throw new IllegalArgumentException(
                    "Line " + lineNo + ": NF-10 AT requires '<modifier> <class> <member>' (got " + parts.length + " tokens)");
            }
            String mod = parts[0];
            int finalDelta = 0;
            String baseMod = mod;
            if (mod.endsWith("-f")) {
                finalDelta = -1;
                baseMod = mod.substring(0, mod.length() - 2);
            } else if (mod.endsWith("+f")) {
                finalDelta = 1;
                baseMod = mod.substring(0, mod.length() - 2);
            }
            int accessFlag = switch (baseMod) {
                case "public" -> Opcodes.ACC_PUBLIC;
                case "protected" -> Opcodes.ACC_PROTECTED;
                case "default" -> 0;
                default -> throw new IllegalArgumentException("Line " + lineNo + ": unsupported AT modifier '" + mod + "'");
            };
            String targetInternal = parts[1].replace('.', '/');
            if (targetInternal.isEmpty() || targetInternal.contains("*")) {
                throw new IllegalArgumentException("Line " + lineNo + ": invalid AT target class '" + parts[1] + "'");
            }
            String member = parts[2];
            if (member.contains("*")) {
                throw new IllegalArgumentException("Line " + lineNo + ": wildcard AT member unsupported: '" + member + "'");
            }
            int paren = member.indexOf('(');
            String memberName;
            String memberDesc;
            if (paren >= 0) {
                memberName = member.substring(0, paren);
                memberDesc = member.substring(paren);
                if (memberName.isEmpty()) {
                    throw new IllegalArgumentException("Line " + lineNo + ": empty AT method name");
                }
            } else {
                memberName = member;
                memberDesc = null;
            }
            rules.add(new Rule(targetInternal, memberName, memberDesc, accessFlag, finalDelta));
        }
        return List.copyOf(rules);
    }

    public static byte[] transform(byte[] classBytes, List<Rule> rules) {
        if (rules == null || rules.isEmpty()) return classBytes;
        ClassReader reader = new ClassReader(classBytes);
        ClassWriter writer = new ClassWriter(reader, 0);
        reader.accept(new ClassVisitor(Opcodes.ASM9, writer) {
            private String ownerInternal;

            @Override
            public void visit(int version, int access, String name, String signature,
                              String superName, String[] interfaces) {
                this.ownerInternal = name;
                super.visit(version, access, name, signature, superName, interfaces);
            }

            @Override
            public FieldVisitor visitField(int access, String name, String descriptor,
                                           String signature, Object value) {
                int updated = access;
                for (Rule rule : rules) {
                    if (!rule.isMethod() && rule.targetInternal().equals(ownerInternal)
                            && rule.memberName().equals(name)) {
                        updated = applyAccess(updated, rule);
                    }
                }
                return super.visitField(updated, name, descriptor, signature, value);
            }

            @Override
            public MethodVisitor visitMethod(int access, String name, String descriptor,
                                             String signature, String[] exceptions) {
                int updated = access;
                for (Rule rule : rules) {
                    if (rule.isMethod() && rule.targetInternal().equals(ownerInternal)
                            && rule.memberName().equals(name) && rule.memberDesc().equals(descriptor)) {
                        updated = applyAccess(updated, rule);
                    }
                }
                return super.visitMethod(updated, name, descriptor, signature, exceptions);
            }
        }, 0);
        return writer.toByteArray();
    }

    private static int applyAccess(int current, Rule rule) {
        int next = widenVisibility(current, rule.accessFlag());
        if (rule.finalDelta() < 0) next &= ~Opcodes.ACC_FINAL;
        else if (rule.finalDelta() > 0) next |= Opcodes.ACC_FINAL;
        return next;
    }

    private static int widenVisibility(int current, int requested) {
        int curRank = visibilityRank(current);
        int reqRank = visibilityRank(requested);
        if (reqRank <= curRank) return current;
        int cleared = current & ~(Opcodes.ACC_PUBLIC | Opcodes.ACC_PROTECTED | Opcodes.ACC_PRIVATE);
        return cleared | requested;
    }

    private static int visibilityRank(int access) {
        if ((access & Opcodes.ACC_PUBLIC) != 0) return 3;
        if ((access & Opcodes.ACC_PROTECTED) != 0) return 2;
        if ((access & Opcodes.ACC_PRIVATE) != 0) return 0;
        return 1; // package-private (default)
    }
}
