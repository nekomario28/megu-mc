// SPDX-License-Identifier: LGPL-3.0-or-later
//! `ExtPureOp` resolution and stack effects for the shaded extension-library intrinsics.

use super::*;

impl ExtPureOp {
    pub(super) fn resolve(is_static: bool, class: &str, name: &str, descriptor: &str) -> Option<Self> {
        match (is_static, class, name, descriptor) {
            // System (strictly pure non-IO / non-process)
            (true, "java/lang/System", "arraycopy", "(Ljava/lang/Object;ILjava/lang/Object;II)V") => {
                Some(Self::SystemArraycopy)
            }
            (true, "java/lang/System", "identityHashCode", "(Ljava/lang/Object;)I") => {
                Some(Self::SystemIdentityHashCode)
            }
            (true, "java/lang/System", "currentTimeMillis", "()J") => {
                Some(Self::SystemCurrentTimeMillis)
            }
            (true, "java/lang/System", "nanoTime", "()J") => Some(Self::SystemNanoTime),
            (true, "java/lang/System", "lineSeparator", "()Ljava/lang/String;") => {
                Some(Self::SystemLineSeparator)
            }
            // PrintStream -> bounded hook log sink
            (false, "java/io/PrintStream", "println", "()V") => Some(Self::PrintStreamPrint0),
            (false, "java/io/PrintStream", "println" | "print", "(Ljava/lang/String;)V") => {
                Some(Self::PrintStreamPrint1(StringConcatArg::String))
            }
            (false, "java/io/PrintStream", "println" | "print", "(Ljava/lang/Object;)V") => {
                Some(Self::PrintStreamPrint1(StringConcatArg::Ref))
            }
            (false, "java/io/PrintStream", "println" | "print", "(I)V") => {
                Some(Self::PrintStreamPrint1(StringConcatArg::Int))
            }
            (false, "java/io/PrintStream", "println" | "print", "(J)V") => {
                Some(Self::PrintStreamPrint1(StringConcatArg::Long))
            }
            (false, "java/io/PrintStream", "println" | "print", "(Z)V") => {
                Some(Self::PrintStreamPrint1(StringConcatArg::Boolean))
            }
            (false, "java/io/PrintStream", "println" | "print", "(F)V") => {
                Some(Self::PrintStreamPrint1(StringConcatArg::Float))
            }
            (false, "java/io/PrintStream", "println" | "print", "(D)V") => {
                Some(Self::PrintStreamPrint1(StringConcatArg::Double))
            }
            // java/lang/reflect/Array non-reflective bounded array helpers
            (
                true,
                "java/lang/reflect/Array",
                "newInstance",
                "(Ljava/lang/Class;I)Ljava/lang/Object;",
            ) => Some(Self::ReflectArrayNewInstance),
            (true, "java/lang/reflect/Array", "getLength", "(Ljava/lang/Object;)I") => {
                Some(Self::ReflectArrayGetLength)
            }
            (true, "java/lang/reflect/Array", "get", "(Ljava/lang/Object;I)Ljava/lang/Object;") => {
                Some(Self::ReflectArrayGet(0))
            }
            (
                true,
                "java/lang/reflect/Array",
                "getBoolean" | "getByte" | "getChar" | "getShort" | "getInt",
                "(Ljava/lang/Object;I)Z"
                | "(Ljava/lang/Object;I)B"
                | "(Ljava/lang/Object;I)C"
                | "(Ljava/lang/Object;I)S"
                | "(Ljava/lang/Object;I)I",
            ) => Some(Self::ReflectArrayGet(1)),
            (true, "java/lang/reflect/Array", "getFloat", "(Ljava/lang/Object;I)F") => {
                Some(Self::ReflectArrayGet(2))
            }
            (true, "java/lang/reflect/Array", "getLong", "(Ljava/lang/Object;I)J") => {
                Some(Self::ReflectArrayGet(3))
            }
            (true, "java/lang/reflect/Array", "getDouble", "(Ljava/lang/Object;I)D") => {
                Some(Self::ReflectArrayGet(4))
            }
            (
                true,
                "java/lang/reflect/Array",
                "set" | "setBoolean" | "setByte" | "setChar" | "setShort" | "setInt" | "setFloat",
                "(Ljava/lang/Object;ILjava/lang/Object;)V"
                | "(Ljava/lang/Object;IZ)V"
                | "(Ljava/lang/Object;IB)V"
                | "(Ljava/lang/Object;IC)V"
                | "(Ljava/lang/Object;IS)V"
                | "(Ljava/lang/Object;II)V"
                | "(Ljava/lang/Object;IF)V",
            ) => Some(Self::ReflectArraySet(0)),
            (
                true,
                "java/lang/reflect/Array",
                "setLong" | "setDouble",
                "(Ljava/lang/Object;IJ)V" | "(Ljava/lang/Object;ID)V",
            ) => Some(Self::ReflectArraySet(1)),
            // Hook-local LongAdder / DoubleAdder pure counters
            (false, "java/util/concurrent/atomic/LongAdder", "increment", "()V") => {
                Some(Self::LongAdderOp(0))
            }
            (false, "java/util/concurrent/atomic/LongAdder", "decrement", "()V") => {
                Some(Self::LongAdderOp(5))
            }
            (false, "java/util/concurrent/atomic/LongAdder", "reset", "()V") => {
                Some(Self::LongAdderOp(6))
            }
            (false, "java/util/concurrent/atomic/LongAdder", "add", "(J)V") => {
                Some(Self::LongAdderOp(1))
            }
            (false, "java/util/concurrent/atomic/LongAdder", "sum" | "longValue", "()J") => {
                Some(Self::LongAdderOp(2))
            }
            (false, "java/util/concurrent/atomic/LongAdder", "sumThenReset", "()J") => {
                Some(Self::LongAdderOp(7))
            }
            (false, "java/util/concurrent/atomic/LongAdder", "intValue", "()I") => {
                Some(Self::LongAdderOp(3))
            }
            (false, "java/util/concurrent/atomic/LongAdder", "floatValue", "()F") => {
                Some(Self::LongAdderOp(8))
            }
            (false, "java/util/concurrent/atomic/LongAdder", "doubleValue", "()D") => {
                Some(Self::LongAdderOp(4))
            }
            (false, "java/util/concurrent/atomic/DoubleAdder", "reset", "()V") => {
                Some(Self::DoubleAdderOp(0))
            }
            (false, "java/util/concurrent/atomic/DoubleAdder", "add", "(D)V") => {
                Some(Self::DoubleAdderOp(1))
            }
            (false, "java/util/concurrent/atomic/DoubleAdder", "sum" | "doubleValue", "()D") => {
                Some(Self::DoubleAdderOp(2))
            }
            (false, "java/util/concurrent/atomic/DoubleAdder", "sumThenReset", "()D") => {
                Some(Self::DoubleAdderOp(4))
            }
            (false, "java/util/concurrent/atomic/DoubleAdder", "longValue", "()J") => {
                Some(Self::DoubleAdderOp(5))
            }
            (false, "java/util/concurrent/atomic/DoubleAdder", "intValue", "()I") => {
                Some(Self::DoubleAdderOp(3))
            }
            (false, "java/util/concurrent/atomic/DoubleAdder", "floatValue", "()F") => {
                Some(Self::DoubleAdderOp(6))
            }
            // java/lang/Class non-reflective metadata
            (false, "java/lang/Class", "getCanonicalName", "()Ljava/lang/String;") => {
                Some(Self::ClassGetCanonicalName)
            }
            (false, "java/lang/Class", "getTypeName", "()Ljava/lang/String;") => {
                Some(Self::ClassGetTypeName)
            }
            (false, "java/lang/Class", "getPackageName", "()Ljava/lang/String;") => {
                Some(Self::ClassGetPackageName)
            }
            (false, "java/lang/Class", "isArray", "()Z") => Some(Self::ClassIsArray),
            (false, "java/lang/Class", "isInterface", "()Z") => Some(Self::ClassIsInterface),
            (false, "java/lang/Class", "getComponentType", "()Ljava/lang/Class;") => {
                Some(Self::ClassGetComponentType)
            }
            (false, "java/lang/Class", "getSuperclass", "()Ljava/lang/Class;") => {
                Some(Self::ClassGetSuperclass)
            }
            (false, "java/lang/Class", "getInterfaces", "()[Ljava/lang/Class;") => {
                Some(Self::ClassGetInterfaces)
            }
            (false, "java/lang/Class", "desiredAssertionStatus", "()Z") => {
                Some(Self::ClassDesiredAssertionStatus)
            }
            (false, "java/lang/Class", "asSubclass", "(Ljava/lang/Class;)Ljava/lang/Class;") => {
                Some(Self::ClassAsSubclass)
            }
            // Throwable / String / Objects / Function / Number
            (false, "java/lang/Throwable", "addSuppressed", "(Ljava/lang/Throwable;)V") => {
                Some(Self::ThrowableAddSuppressed)
            }
            (false, "java/lang/String", "split", "(Ljava/lang/String;)[Ljava/lang/String;") => {
                Some(Self::StringSplit(false))
            }
            (false, "java/lang/String", "split", "(Ljava/lang/String;I)[Ljava/lang/String;") => {
                Some(Self::StringSplit(true))
            }
            (false, "java/lang/String", "matches", "(Ljava/lang/String;)Z") => {
                Some(Self::StringMatches)
            }
            (
                false,
                "java/lang/String",
                "replaceAll",
                "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
            ) => Some(Self::StringReplaceRegex(true)),
            (
                false,
                "java/lang/String",
                "replaceFirst",
                "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
            ) => Some(Self::StringReplaceRegex(false)),
            (false, "java/lang/String", "isBlank", "()Z") => Some(Self::StringIsBlank),
            (false, "java/lang/String", "getBytes", "()[B") => Some(Self::StringGetBytes(false)),
            (false, "java/lang/String", "getBytes", "(Ljava/nio/charset/Charset;)[B") => {
                Some(Self::StringGetBytes(true))
            }
            (false, "java/lang/String", "toCharArray", "()[C") => Some(Self::StringToCharArray),
            (false, "java/lang/String", "codePointAt", "(I)I") => Some(Self::StringCodePointAt),
            (true, "java/util/Objects", "hash", "([Ljava/lang/Object;)I") => Some(Self::ObjectsHash),
            (true, "java/util/function/Function", "identity", "()Ljava/util/function/Function;") => {
                Some(Self::FunctionIdentity)
            }
            (false, "java/lang/Number", "intValue", "()I") => Some(Self::NumberIntValue),
            (false, "java/lang/Number", "longValue", "()J") => Some(Self::NumberLongValue),
            (false, "java/lang/Number", "floatValue", "()F") => Some(Self::NumberFloatValue),
            (false, "java/lang/Number", "doubleValue", "()D") => Some(Self::NumberDoubleValue),
            (false, "java/lang/Number", "byteValue", "()B") => Some(Self::NumberByteValue),
            (false, "java/lang/Number", "shortValue", "()S") => Some(Self::NumberShortValue),
            // Queue / Deque / Sequenced List
            (
                false,
                "java/util/Queue"
                | "java/util/Deque"
                | "java/util/ArrayDeque"
                | "java/util/LinkedList"
                | "java/util/PriorityQueue"
                | "java/util/concurrent/ConcurrentLinkedQueue"
                | "java/util/concurrent/ConcurrentLinkedDeque",
                "offer" | "offerLast",
                "(Ljava/lang/Object;)Z",
            ) => Some(Self::DequeOffer),
            (
                false,
                "java/util/Queue"
                | "java/util/Deque"
                | "java/util/ArrayDeque"
                | "java/util/LinkedList"
                | "java/util/PriorityQueue"
                | "java/util/concurrent/ConcurrentLinkedQueue"
                | "java/util/concurrent/ConcurrentLinkedDeque",
                "poll" | "pollFirst",
                "()Ljava/lang/Object;",
            ) => Some(Self::DequePoll),
            (
                false,
                "java/util/Queue"
                | "java/util/Deque"
                | "java/util/ArrayDeque"
                | "java/util/LinkedList"
                | "java/util/PriorityQueue"
                | "java/util/concurrent/ConcurrentLinkedQueue"
                | "java/util/concurrent/ConcurrentLinkedDeque",
                "peek" | "peekFirst",
                "()Ljava/lang/Object;",
            ) => Some(Self::DequePeek),
            (
                false,
                "java/util/Stack",
                "push",
                "(Ljava/lang/Object;)Ljava/lang/Object;",
            ) => Some(Self::StackPush),
            (false, "java/util/Stack", "pop", "()Ljava/lang/Object;") => Some(Self::StackPop),
            (false, "java/util/Stack", "peek", "()Ljava/lang/Object;") => Some(Self::StackPeek),
            (false, "java/util/Stack", "empty", "()Z") => Some(Self::StackEmpty),
            (false, "java/util/Stack", "search", "(Ljava/lang/Object;)I") => {
                Some(Self::StackSearch)
            }
            (
                false,
                "java/util/Deque"
                | "java/util/ArrayDeque"
                | "java/util/LinkedList"
                | "java/util/concurrent/ConcurrentLinkedDeque",
                "push" | "addFirst",
                "(Ljava/lang/Object;)V",
            ) => Some(Self::DequePush),
            (
                false,
                "java/util/Deque"
                | "java/util/ArrayDeque"
                | "java/util/LinkedList"
                | "java/util/concurrent/ConcurrentLinkedDeque",
                "pop" | "removeFirst",
                "()Ljava/lang/Object;",
            ) => Some(Self::DequePop),
            (
                false,
                "java/util/Deque"
                | "java/util/ArrayDeque"
                | "java/util/LinkedList"
                | "java/util/concurrent/ConcurrentLinkedDeque",
                "addLast",
                "(Ljava/lang/Object;)V",
            ) => Some(Self::DequeAddLast),
            (
                false,
                "java/util/Deque"
                | "java/util/ArrayDeque"
                | "java/util/LinkedList"
                | "java/util/List"
                | "java/util/ArrayList"
                | "java/util/concurrent/ConcurrentLinkedDeque",
                "getFirst",
                "()Ljava/lang/Object;",
            ) => Some(Self::DequeGetFirst),
            (
                false,
                "java/util/Deque"
                | "java/util/ArrayDeque"
                | "java/util/LinkedList"
                | "java/util/List"
                | "java/util/ArrayList"
                | "java/util/concurrent/ConcurrentLinkedDeque",
                "getLast" | "peekLast",
                "()Ljava/lang/Object;",
            ) => Some(Self::DequeGetLast),
            (
                false,
                "java/util/Deque"
                | "java/util/ArrayDeque"
                | "java/util/LinkedList"
                | "java/util/concurrent/ConcurrentLinkedDeque",
                "removeLast" | "pollLast",
                "()Ljava/lang/Object;",
            ) => Some(Self::DequeRemoveLast),
            (
                false,
                "java/util/List" | "java/util/ArrayList" | "java/util/LinkedList",
                "reversed",
                "()Ljava/util/List;",
            ) => Some(Self::ListReversed),
            // UUID
            (true, "java/util/UUID", "fromString", "(Ljava/lang/String;)Ljava/util/UUID;") => {
                Some(Self::UuidFromString)
            }
            (true, "java/util/UUID", "nameUUIDFromBytes", "([B)Ljava/util/UUID;") => {
                Some(Self::UuidNameUuidFromBytes)
            }
            (true, "java/util/UUID", "randomUUID", "()Ljava/util/UUID;") => {
                Some(Self::UuidRandomUuid)
            }
            (false, "java/util/UUID", "getMostSignificantBits", "()J") => Some(Self::UuidGetMsb),
            (false, "java/util/UUID", "getLeastSignificantBits", "()J") => Some(Self::UuidGetLsb),
            (false, "java/util/UUID", "toString", "()Ljava/lang/String;") => {
                Some(Self::UuidToString)
            }
            (false, "java/util/UUID", "compareTo", "(Ljava/util/UUID;)I") => {
                Some(Self::UuidCompareTo)
            }
            // ByteBuffer / Buffer / Netty ByteBuf / Unpooled / pure in-memory java/io/*
            (true, "java/nio/ByteBuffer", "allocate" | "allocateDirect", "(I)Ljava/nio/ByteBuffer;")
            | (true, "io/netty/buffer/Unpooled", "buffer", "(I)Lio/netty/buffer/ByteBuf;") => {
                Some(Self::ByteBufAllocate)
            }
            (true, "java/nio/ByteBuffer", "wrap", "([B)Ljava/nio/ByteBuffer;")
            | (true, "io/netty/buffer/Unpooled", "wrappedBuffer", "([B)Lio/netty/buffer/ByteBuf;") => {
                Some(Self::ByteBufWrap1)
            }
            (true, "java/nio/ByteBuffer", "wrap", "([BII)Ljava/nio/ByteBuffer;") => {
                Some(Self::ByteBufWrap3)
            }
            (false, "java/nio/ByteBuffer", "order", "()Ljava/nio/ByteOrder;") => {
                Some(Self::ByteBufOrderGet)
            }
            (
                false,
                "java/nio/ByteBuffer",
                "order",
                "(Ljava/nio/ByteOrder;)Ljava/nio/ByteBuffer;",
            ) => Some(Self::ByteBufOrderSet),
            (
                false,
                "java/nio/ByteBuffer" | "java/nio/Buffer",
                "flip",
                "()Ljava/nio/ByteBuffer;" | "()Ljava/nio/Buffer;",
            ) => Some(Self::ByteBufFlipOrClear(0)),
            (
                false,
                "java/nio/ByteBuffer" | "java/nio/Buffer",
                "clear",
                "()Ljava/nio/ByteBuffer;" | "()Ljava/nio/Buffer;",
            ) => Some(Self::ByteBufFlipOrClear(1)),
            (
                false,
                "java/nio/ByteBuffer" | "java/nio/Buffer",
                "rewind",
                "()Ljava/nio/ByteBuffer;" | "()Ljava/nio/Buffer;",
            ) => Some(Self::ByteBufFlipOrClear(2)),
            (
                false,
                "java/nio/ByteBuffer" | "java/nio/Buffer",
                "remaining",
                "()I",
            )
            | (false, "io/netty/buffer/ByteBuf", "readableBytes", "()I")
            | (false, "java/io/ByteArrayInputStream", "available", "()I") => {
                Some(Self::ByteBufRemaining)
            }
            (false, "java/nio/ByteBuffer" | "java/nio/Buffer" | "io/netty/buffer/ByteBuf", "capacity", "()I") => {
                Some(Self::ByteBufCapacity)
            }
            (false, "java/nio/ByteBuffer" | "java/nio/Buffer", "position", "()I")
            | (false, "io/netty/buffer/ByteBuf", "readerIndex", "()I") => {
                Some(Self::ByteBufPositionGet)
            }
            (
                false,
                "java/nio/ByteBuffer" | "java/nio/Buffer",
                "position",
                "(I)Ljava/nio/ByteBuffer;" | "(I)Ljava/nio/Buffer;",
            )
            | (false, "io/netty/buffer/ByteBuf", "readerIndex", "(I)Lio/netty/buffer/ByteBuf;") => {
                Some(Self::ByteBufPositionSet)
            }
            (false, "java/nio/ByteBuffer" | "java/nio/Buffer", "limit", "()I")
            | (false, "io/netty/buffer/ByteBuf", "writerIndex", "()I") => {
                Some(Self::ByteBufLimitGet)
            }
            (
                false,
                "java/nio/ByteBuffer" | "java/nio/Buffer",
                "limit",
                "(I)Ljava/nio/ByteBuffer;" | "(I)Ljava/nio/Buffer;",
            )
            | (false, "io/netty/buffer/ByteBuf", "writerIndex", "(I)Lio/netty/buffer/ByteBuf;") => {
                Some(Self::ByteBufLimitSet)
            }
            (false, "java/nio/ByteBuffer" | "io/netty/buffer/ByteBuf", "array", "()[B")
            | (false, "java/io/ByteArrayOutputStream", "toByteArray", "()[B") => {
                Some(Self::ByteBufToByteArray)
            }
            (false, "java/io/ByteArrayOutputStream", "size", "()I") => Some(Self::ByteBufSize),
            (false, "java/nio/ByteBuffer", "get", "()B")
            | (false, "io/netty/buffer/ByteBuf" | "java/io/DataInputStream", "readByte", "()B") => {
                Some(Self::ByteBufGetByte)
            }
            (false, "java/nio/ByteBuffer", "getShort", "()S")
            | (false, "io/netty/buffer/ByteBuf" | "java/io/DataInputStream", "readShort", "()S") => {
                Some(Self::ByteBufGetShort)
            }
            (false, "java/nio/ByteBuffer", "getInt", "()I")
            | (false, "io/netty/buffer/ByteBuf" | "java/io/DataInputStream", "readInt", "()I") => {
                Some(Self::ByteBufGetInt)
            }
            (false, "java/nio/ByteBuffer", "getLong", "()J")
            | (false, "io/netty/buffer/ByteBuf" | "java/io/DataInputStream", "readLong", "()J") => {
                Some(Self::ByteBufGetLong)
            }
            (false, "java/nio/ByteBuffer", "getFloat", "()F")
            | (false, "io/netty/buffer/ByteBuf" | "java/io/DataInputStream", "readFloat", "()F") => {
                Some(Self::ByteBufGetFloat)
            }
            (false, "java/nio/ByteBuffer", "getDouble", "()D")
            | (false, "io/netty/buffer/ByteBuf" | "java/io/DataInputStream", "readDouble", "()D") => {
                Some(Self::ByteBufGetDouble)
            }
            (false, "java/nio/ByteBuffer", "get", "([B)Ljava/nio/ByteBuffer;")
            | (false, "io/netty/buffer/ByteBuf", "readBytes", "([B)Lio/netty/buffer/ByteBuf;") => {
                Some(Self::ByteBufGetBytes)
            }
            (false, "java/nio/ByteBuffer", "put", "(B)Ljava/nio/ByteBuffer;")
            | (false, "io/netty/buffer/ByteBuf", "writeByte", "(I)Lio/netty/buffer/ByteBuf;") => {
                Some(Self::ByteBufPutByte(true))
            }
            (false, "java/io/ByteArrayOutputStream" | "java/io/DataOutputStream", "write" | "writeByte", "(I)V") => {
                Some(Self::ByteBufPutByte(false))
            }
            (false, "java/nio/ByteBuffer", "putShort", "(S)Ljava/nio/ByteBuffer;")
            | (false, "io/netty/buffer/ByteBuf", "writeShort", "(I)Lio/netty/buffer/ByteBuf;") => {
                Some(Self::ByteBufPutShort(true))
            }
            (false, "java/io/DataOutputStream", "writeShort", "(I)V") => {
                Some(Self::ByteBufPutShort(false))
            }
            (false, "java/nio/ByteBuffer", "putInt", "(I)Ljava/nio/ByteBuffer;")
            | (false, "io/netty/buffer/ByteBuf", "writeInt", "(I)Lio/netty/buffer/ByteBuf;") => {
                Some(Self::ByteBufPutInt(true))
            }
            (false, "java/io/DataOutputStream", "writeInt", "(I)V") => {
                Some(Self::ByteBufPutInt(false))
            }
            (false, "java/nio/ByteBuffer", "putLong", "(J)Ljava/nio/ByteBuffer;")
            | (false, "io/netty/buffer/ByteBuf", "writeLong", "(J)Lio/netty/buffer/ByteBuf;") => {
                Some(Self::ByteBufPutLong(true))
            }
            (false, "java/io/DataOutputStream", "writeLong", "(J)V") => {
                Some(Self::ByteBufPutLong(false))
            }
            (false, "java/nio/ByteBuffer", "putFloat", "(F)Ljava/nio/ByteBuffer;")
            | (false, "io/netty/buffer/ByteBuf", "writeFloat", "(F)Lio/netty/buffer/ByteBuf;") => {
                Some(Self::ByteBufPutFloat(true))
            }
            (false, "java/io/DataOutputStream", "writeFloat", "(F)V") => {
                Some(Self::ByteBufPutFloat(false))
            }
            (false, "java/nio/ByteBuffer", "putDouble", "(D)Ljava/nio/ByteBuffer;")
            | (false, "io/netty/buffer/ByteBuf", "writeDouble", "(D)Lio/netty/buffer/ByteBuf;") => {
                Some(Self::ByteBufPutDouble(true))
            }
            (false, "java/io/DataOutputStream", "writeDouble", "(D)V") => {
                Some(Self::ByteBufPutDouble(false))
            }
            (false, "java/nio/ByteBuffer", "put", "([B)Ljava/nio/ByteBuffer;")
            | (false, "io/netty/buffer/ByteBuf", "writeBytes", "([B)Lio/netty/buffer/ByteBuf;") => {
                Some(Self::ByteBufPutBytes1(true))
            }
            (false, "java/io/ByteArrayOutputStream" | "java/io/DataOutputStream", "write", "([B)V") => {
                Some(Self::ByteBufPutBytes1(false))
            }
            (false, "java/nio/ByteBuffer", "put", "([BII)Ljava/nio/ByteBuffer;")
            | (false, "io/netty/buffer/ByteBuf", "writeBytes", "([BII)Lio/netty/buffer/ByteBuf;") => {
                Some(Self::ByteBufPutBytes3(true))
            }
            (false, "java/io/ByteArrayOutputStream" | "java/io/DataOutputStream", "write", "([BII)V") => {
                Some(Self::ByteBufPutBytes3(false))
            }
            (false, "java/io/ByteArrayInputStream" | "java/io/DataInputStream", "read", "()I") => {
                Some(Self::ByteBufReadByte)
            }
            (false, "java/io/ByteArrayInputStream" | "java/io/DataInputStream", "read", "([B)I") => {
                Some(Self::ByteBufReadBytes1)
            }
            (false, "java/io/ByteArrayInputStream" | "java/io/DataInputStream", "read", "([BII)I") => {
                Some(Self::ByteBufReadBytes3)
            }
            (
                false,
                "java/io/ByteArrayOutputStream"
                | "java/io/ByteArrayInputStream"
                | "java/io/DataInputStream"
                | "java/io/DataOutputStream"
                | "java/io/StringWriter"
                | "java/io/StringReader"
                | "java/io/Writer",
                "close" | "flush",
                "()V",
            ) => Some(Self::ByteBufCloseNoop),
            (false, "java/io/StringWriter" | "java/io/Writer", "write", "(Ljava/lang/String;)V") => {
                Some(Self::StringWriterWriteStr)
            }
            (false, "java/io/StringWriter" | "java/io/Writer", "write", "(I)V") => {
                Some(Self::StringWriterWriteChar)
            }
            (false, "java/io/StringWriter" | "java/io/Writer", "write", "(Ljava/lang/String;II)V") => {
                Some(Self::StringWriterWriteSubstr)
            }
            (
                false,
                "java/io/StringWriter" | "java/io/Writer",
                "append",
                "(C)Ljava/io/Writer;" | "(C)Ljava/io/StringWriter;" | "(C)Ljava/lang/Appendable;",
            ) => Some(Self::StringWriterAppendChar),
            (
                false,
                "java/io/StringWriter" | "java/io/Writer",
                "append",
                "(Ljava/lang/CharSequence;)Ljava/io/Writer;"
                    | "(Ljava/lang/CharSequence;)Ljava/io/StringWriter;"
                    | "(Ljava/lang/CharSequence;)Ljava/lang/Appendable;",
            ) => Some(Self::StringWriterAppendSeq),
            (false, "java/io/StringWriter", "toString", "()Ljava/lang/String;") => {
                Some(Self::StringWriterToString)
            }
            (false, "java/nio/charset/Charset", "name" | "displayName", "()Ljava/lang/String;") => {
                Some(Self::CharsetName)
            }
            // Atomic*
            (false, "java/util/concurrent/atomic/AtomicInteger", "get" | "intValue", "()I") => {
                Some(Self::AtomicGetInt)
            }
            (false, "java/util/concurrent/atomic/AtomicInteger", "set" | "lazySet", "(I)V") => {
                Some(Self::AtomicSetInt)
            }
            (false, "java/util/concurrent/atomic/AtomicInteger", "getAndSet", "(I)I") => {
                Some(Self::AtomicGetAndSetInt)
            }
            (false, "java/util/concurrent/atomic/AtomicInteger", "compareAndSet", "(II)Z") => {
                Some(Self::AtomicCompareAndSetInt)
            }
            (false, "java/util/concurrent/atomic/AtomicInteger", "addAndGet", "(I)I") => {
                Some(Self::AtomicAddAndGetInt(true))
            }
            (false, "java/util/concurrent/atomic/AtomicInteger", "getAndAdd", "(I)I") => {
                Some(Self::AtomicAddAndGetInt(false))
            }
            (false, "java/util/concurrent/atomic/AtomicInteger", "incrementAndGet", "()I") => {
                Some(Self::AtomicIncInt(true, 1))
            }
            (false, "java/util/concurrent/atomic/AtomicInteger", "getAndIncrement", "()I") => {
                Some(Self::AtomicIncInt(false, 1))
            }
            (false, "java/util/concurrent/atomic/AtomicInteger", "decrementAndGet", "()I") => {
                Some(Self::AtomicIncInt(true, -1))
            }
            (false, "java/util/concurrent/atomic/AtomicInteger", "getAndDecrement", "()I") => {
                Some(Self::AtomicIncInt(false, -1))
            }
            (false, "java/util/concurrent/atomic/AtomicLong", "get" | "longValue", "()J") => {
                Some(Self::AtomicGetLong)
            }
            (false, "java/util/concurrent/atomic/AtomicLong", "set" | "lazySet", "(J)V") => {
                Some(Self::AtomicSetLong)
            }
            (false, "java/util/concurrent/atomic/AtomicLong", "getAndSet", "(J)J") => {
                Some(Self::AtomicGetAndSetLong)
            }
            (false, "java/util/concurrent/atomic/AtomicLong", "compareAndSet", "(JJ)Z") => {
                Some(Self::AtomicCompareAndSetLong)
            }
            (false, "java/util/concurrent/atomic/AtomicLong", "addAndGet", "(J)J") => {
                Some(Self::AtomicAddAndGetLong(true))
            }
            (false, "java/util/concurrent/atomic/AtomicLong", "getAndAdd", "(J)J") => {
                Some(Self::AtomicAddAndGetLong(false))
            }
            (false, "java/util/concurrent/atomic/AtomicLong", "incrementAndGet", "()J") => {
                Some(Self::AtomicIncLong(true, 1))
            }
            (false, "java/util/concurrent/atomic/AtomicLong", "getAndIncrement", "()J") => {
                Some(Self::AtomicIncLong(false, 1))
            }
            (false, "java/util/concurrent/atomic/AtomicLong", "decrementAndGet", "()J") => {
                Some(Self::AtomicIncLong(true, -1))
            }
            (false, "java/util/concurrent/atomic/AtomicLong", "getAndDecrement", "()J") => {
                Some(Self::AtomicIncLong(false, -1))
            }
            (false, "java/util/concurrent/atomic/AtomicBoolean", "get", "()Z") => {
                Some(Self::AtomicGetBool)
            }
            (false, "java/util/concurrent/atomic/AtomicBoolean", "set" | "lazySet", "(Z)V") => {
                Some(Self::AtomicSetBool)
            }
            (false, "java/util/concurrent/atomic/AtomicBoolean", "getAndSet", "(Z)Z") => {
                Some(Self::AtomicGetAndSetBool)
            }
            (false, "java/util/concurrent/atomic/AtomicBoolean", "compareAndSet", "(ZZ)Z") => {
                Some(Self::AtomicCompareAndSetBool)
            }
            (false, "java/util/concurrent/atomic/AtomicReference", "get", "()Ljava/lang/Object;") => {
                Some(Self::AtomicGetRef)
            }
            (false, "java/util/concurrent/atomic/AtomicReference", "set" | "lazySet", "(Ljava/lang/Object;)V") => {
                Some(Self::AtomicSetRef)
            }
            (false, "java/util/concurrent/atomic/AtomicReference", "getAndSet", "(Ljava/lang/Object;)Ljava/lang/Object;") => {
                Some(Self::AtomicGetAndSetRef)
            }
            (false, "java/util/concurrent/atomic/AtomicReference", "compareAndSet", "(Ljava/lang/Object;Ljava/lang/Object;)Z") => {
                Some(Self::AtomicCompareAndSetRef)
            }
            // BitSet
            (false, "java/util/BitSet", "set", "(I)V") => Some(Self::BitSetSet1),
            (false, "java/util/BitSet", "set", "(IZ)V") => Some(Self::BitSetSet2),
            (false, "java/util/BitSet", "clear", "()V") => Some(Self::BitSetClear0),
            (false, "java/util/BitSet", "clear", "(I)V") => Some(Self::BitSetClear1),
            (false, "java/util/BitSet", "get", "(I)Z") => Some(Self::BitSetGet1),
            (false, "java/util/BitSet", "flip", "(I)V") => Some(Self::BitSetFlip1),
            (false, "java/util/BitSet", "cardinality", "()I") => Some(Self::BitSetCardinality),
            (false, "java/util/BitSet", "length", "()I") => Some(Self::BitSetLength),
            (false, "java/util/BitSet", "isEmpty", "()Z") => Some(Self::BitSetIsEmpty),
            (false, "java/util/BitSet", "and", "(Ljava/util/BitSet;)V") => {
                Some(Self::BitSetBitwise(0))
            }
            (false, "java/util/BitSet", "or", "(Ljava/util/BitSet;)V") => {
                Some(Self::BitSetBitwise(1))
            }
            (false, "java/util/BitSet", "xor", "(Ljava/util/BitSet;)V") => {
                Some(Self::BitSetBitwise(2))
            }
            (false, "java/util/BitSet", "andNot", "(Ljava/util/BitSet;)V") => {
                Some(Self::BitSetBitwise(3))
            }
            (false, "java/util/BitSet", "nextSetBit", "(I)I") => Some(Self::BitSetNextSetBit),
            (false, "java/util/BitSet", "toLongArray", "()[J") => Some(Self::BitSetToLongArray),
            (true, "java/util/BitSet", "valueOf", "([J)Ljava/util/BitSet;") => {
                Some(Self::BitSetValueOfLongArray)
            }
            // Pattern & Matcher
            (true, "java/util/regex/Pattern", "compile", "(Ljava/lang/String;)Ljava/util/regex/Pattern;") => {
                Some(Self::PatternCompile1)
            }
            (true, "java/util/regex/Pattern", "compile", "(Ljava/lang/String;I)Ljava/util/regex/Pattern;") => {
                Some(Self::PatternCompile2)
            }
            (true, "java/util/regex/Pattern", "quote", "(Ljava/lang/String;)Ljava/lang/String;") => {
                Some(Self::PatternQuote)
            }
            (true, "java/util/regex/Pattern", "matches", "(Ljava/lang/String;Ljava/lang/CharSequence;)Z") => {
                Some(Self::PatternMatches)
            }
            (false, "java/util/regex/Pattern", "matcher", "(Ljava/lang/CharSequence;)Ljava/util/regex/Matcher;") => {
                Some(Self::PatternMatcher)
            }
            (false, "java/util/regex/Pattern", "split", "(Ljava/lang/CharSequence;)[Ljava/lang/String;") => {
                Some(Self::PatternSplit)
            }
            (false, "java/util/regex/Pattern", "pattern" | "toString", "()Ljava/lang/String;") => {
                Some(Self::PatternPattern)
            }
            (false, "java/util/regex/Matcher", "matches", "()Z") => Some(Self::MatcherMatches),
            (false, "java/util/regex/Matcher", "find", "()Z") => Some(Self::MatcherFind),
            (false, "java/util/regex/Matcher", "replaceAll", "(Ljava/lang/String;)Ljava/lang/String;") => {
                Some(Self::MatcherReplaceAll)
            }
            (false, "java/util/regex/Matcher", "replaceFirst", "(Ljava/lang/String;)Ljava/lang/String;") => {
                Some(Self::MatcherReplaceFirst)
            }
            (false, "java/util/regex/Matcher", "group", "()Ljava/lang/String;") => {
                Some(Self::MatcherGroup0)
            }
            (false, "java/util/regex/Matcher", "group", "(I)Ljava/lang/String;") => {
                Some(Self::MatcherGroup1)
            }
            (false, "java/util/regex/Matcher", "start", "()I") => Some(Self::MatcherStart),
            (false, "java/util/regex/Matcher", "end", "()I") => Some(Self::MatcherEnd),
            // StringJoiner
            (false, "java/util/StringJoiner", "add", "(Ljava/lang/CharSequence;)Ljava/util/StringJoiner;") => {
                Some(Self::StringJoinerAdd)
            }
            (false, "java/util/StringJoiner", "merge", "(Ljava/util/StringJoiner;)Ljava/util/StringJoiner;") => {
                Some(Self::StringJoinerMerge)
            }
            (false, "java/util/StringJoiner", "setEmptyValue", "(Ljava/lang/CharSequence;)Ljava/util/StringJoiner;") => {
                Some(Self::StringJoinerSetEmptyValue)
            }
            (false, "java/util/StringJoiner", "length", "()I") => Some(Self::StringJoinerLength),
            (false, "java/util/StringJoiner", "toString", "()Ljava/lang/String;") => {
                Some(Self::StringJoinerToString)
            }
            // Base64
            (true, "java/util/Base64", "getEncoder" | "getUrlEncoder", "()Ljava/util/Base64$Encoder;") => {
                Some(Self::Base64GetEncoder)
            }
            (true, "java/util/Base64", "getDecoder" | "getUrlDecoder", "()Ljava/util/Base64$Decoder;") => {
                Some(Self::Base64GetDecoder)
            }
            (false, "java/util/Base64$Encoder", "encode", "([B)[B") => Some(Self::Base64Encode),
            (false, "java/util/Base64$Encoder", "encodeToString", "([B)Ljava/lang/String;") => {
                Some(Self::Base64EncodeToString)
            }
            (false, "java/util/Base64$Decoder", "decode", "([B)[B") => {
                Some(Self::Base64DecodeBytes)
            }
            (false, "java/util/Base64$Decoder", "decode", "(Ljava/lang/String;)[B") => {
                Some(Self::Base64DecodeString)
            }
            // BigInteger / BigDecimal
            (true, "java/math/BigInteger", "valueOf", "(J)Ljava/math/BigInteger;") => {
                Some(Self::BigNumValueOfLong("java/math/BigInteger"))
            }
            (true, "java/math/BigDecimal", "valueOf", "(J)Ljava/math/BigDecimal;") => {
                Some(Self::BigNumValueOfLong("java/math/BigDecimal"))
            }
            (true, "java/math/BigDecimal", "valueOf", "(D)Ljava/math/BigDecimal;") => {
                Some(Self::BigNumValueOfDouble)
            }
            (
                false,
                "java/math/BigInteger" | "java/math/BigDecimal",
                "add",
                "(Ljava/math/BigInteger;)Ljava/math/BigInteger;"
                | "(Ljava/math/BigDecimal;)Ljava/math/BigDecimal;",
            ) => Some(Self::BigNumArith(0)),
            (
                false,
                "java/math/BigInteger" | "java/math/BigDecimal",
                "subtract",
                "(Ljava/math/BigInteger;)Ljava/math/BigInteger;"
                | "(Ljava/math/BigDecimal;)Ljava/math/BigDecimal;",
            ) => Some(Self::BigNumArith(1)),
            (
                false,
                "java/math/BigInteger" | "java/math/BigDecimal",
                "multiply",
                "(Ljava/math/BigInteger;)Ljava/math/BigInteger;"
                | "(Ljava/math/BigDecimal;)Ljava/math/BigDecimal;",
            ) => Some(Self::BigNumArith(2)),
            (
                false,
                "java/math/BigInteger" | "java/math/BigDecimal",
                "divide",
                "(Ljava/math/BigInteger;)Ljava/math/BigInteger;"
                | "(Ljava/math/BigDecimal;)Ljava/math/BigDecimal;",
            ) => Some(Self::BigNumArith(3)),
            (
                false,
                "java/math/BigInteger" | "java/math/BigDecimal",
                "remainder",
                "(Ljava/math/BigInteger;)Ljava/math/BigInteger;"
                | "(Ljava/math/BigDecimal;)Ljava/math/BigDecimal;",
            ) => Some(Self::BigNumArith(4)),
            (false, "java/math/BigInteger", "and", "(Ljava/math/BigInteger;)Ljava/math/BigInteger;") => {
                Some(Self::BigNumArith(5))
            }
            (false, "java/math/BigInteger", "or", "(Ljava/math/BigInteger;)Ljava/math/BigInteger;") => {
                Some(Self::BigNumArith(6))
            }
            (false, "java/math/BigInteger", "xor", "(Ljava/math/BigInteger;)Ljava/math/BigInteger;") => {
                Some(Self::BigNumArith(7))
            }
            (
                false,
                "java/math/BigInteger" | "java/math/BigDecimal",
                "min",
                "(Ljava/math/BigInteger;)Ljava/math/BigInteger;"
                | "(Ljava/math/BigDecimal;)Ljava/math/BigDecimal;",
            ) => Some(Self::BigNumArith(8)),
            (
                false,
                "java/math/BigInteger" | "java/math/BigDecimal",
                "max",
                "(Ljava/math/BigInteger;)Ljava/math/BigInteger;"
                | "(Ljava/math/BigDecimal;)Ljava/math/BigDecimal;",
            ) => Some(Self::BigNumArith(9)),
            (
                false,
                "java/math/BigInteger" | "java/math/BigDecimal",
                "negate",
                "()Ljava/math/BigInteger;" | "()Ljava/math/BigDecimal;",
            ) => Some(Self::BigNumUnary(0)),
            (
                false,
                "java/math/BigInteger" | "java/math/BigDecimal",
                "abs",
                "()Ljava/math/BigInteger;" | "()Ljava/math/BigDecimal;",
            ) => Some(Self::BigNumUnary(1)),
            (false, "java/math/BigInteger", "shiftLeft", "(I)Ljava/math/BigInteger;") => {
                Some(Self::BigNumShift(true))
            }
            (false, "java/math/BigInteger", "shiftRight", "(I)Ljava/math/BigInteger;") => {
                Some(Self::BigNumShift(false))
            }
            (
                false,
                "java/math/BigInteger" | "java/math/BigDecimal",
                "compareTo",
                "(Ljava/math/BigInteger;)I" | "(Ljava/math/BigDecimal;)I",
            ) => Some(Self::BigNumCompareTo),
            (false, "java/math/BigInteger" | "java/math/BigDecimal", "toString", "()Ljava/lang/String;") => {
                Some(Self::BigNumToString)
            }
            (false, "java/math/BigInteger" | "java/math/BigDecimal", "intValue", "()I") => {
                Some(Self::BigNumIntValue)
            }
            (false, "java/math/BigInteger" | "java/math/BigDecimal", "longValue", "()J") => {
                Some(Self::BigNumLongValue)
            }
            (false, "java/math/BigInteger" | "java/math/BigDecimal", "doubleValue", "()D") => {
                Some(Self::BigNumDoubleValue)
            }
            // com/mojang/authlib/GameProfile
            (false, "com/mojang/authlib/GameProfile", "getId", "()Ljava/util/UUID;") => {
                Some(Self::GameProfileGetId)
            }
            (false, "com/mojang/authlib/GameProfile", "getName", "()Ljava/lang/String;") => {
                Some(Self::GameProfileGetName)
            }
            (false, "com/mojang/authlib/GameProfile", "isComplete", "()Z") => {
                Some(Self::GameProfileIsComplete)
            }
            _ => None,
        }
    }

    pub(super) fn stack_effect(self) -> (usize, i32) {
        match self {
            Self::SystemCurrentTimeMillis | Self::SystemNanoTime => (0, 2),
            Self::SystemLineSeparator
            | Self::FunctionIdentity
            | Self::UuidRandomUuid
            | Self::Base64GetEncoder
            | Self::Base64GetDecoder => (0, 1),
            Self::SystemArraycopy => (5, -5),
            Self::PrintStreamPrint0
            | Self::BitSetClear0
            | Self::ByteBufCloseNoop
            | Self::LongAdderOp(0 | 5 | 6)
            | Self::DoubleAdderOp(0) => (1, -1),
            Self::PrintStreamPrint1(StringConcatArg::Long | StringConcatArg::Double) => (3, -3),
            Self::PrintStreamPrint1(_)
            | Self::ThrowableAddSuppressed
            | Self::DequePush
            | Self::DequeAddLast
            | Self::AtomicSetInt
            | Self::AtomicSetBool
            | Self::AtomicSetRef
            | Self::BitSetSet1
            | Self::BitSetClear1
            | Self::BitSetFlip1
            | Self::BitSetBitwise(_)
            | Self::ByteBufPutByte(false)
            | Self::ByteBufPutShort(false)
            | Self::ByteBufPutInt(false)
            | Self::ByteBufPutFloat(false)
            | Self::ByteBufPutBytes1(false)
            | Self::StringWriterWriteStr
            | Self::StringWriterWriteChar => (2, -2),
            Self::AtomicSetLong
            | Self::ByteBufPutLong(false)
            | Self::ByteBufPutDouble(false)
            | Self::LongAdderOp(1)
            | Self::DoubleAdderOp(1)
            | Self::ReflectArraySet(0) => (3, -3),
            Self::ReflectArraySet(1) => (4, -4),
            Self::BitSetSet2 => (3, -3),
            Self::ByteBufPutBytes3(false) | Self::StringWriterWriteSubstr => (4, -4),
            Self::NumberLongValue
            | Self::NumberDoubleValue
            | Self::UuidGetMsb
            | Self::UuidGetLsb
            | Self::ByteBufGetLong
            | Self::ByteBufGetDouble
            | Self::AtomicGetLong
            | Self::AtomicIncLong(_, _)
            | Self::BigNumLongValue
            | Self::BigNumDoubleValue
            | Self::LongAdderOp(2 | 4 | 7)
            | Self::DoubleAdderOp(2 | 4 | 5) => (1, 1),
            Self::ReflectArrayGet(3) | Self::ReflectArrayGet(4) => (2, 0),
            Self::BigNumValueOfLong(_) | Self::BigNumValueOfDouble => (2, -1),
            Self::AtomicGetAndSetLong | Self::AtomicAddAndGetLong(_) => (3, -1),
            Self::ByteBufPutLong(true) | Self::ByteBufPutDouble(true) => (3, -2),
            Self::AtomicCompareAndSetLong => (5, -4),
            Self::StringSplit(true)
            | Self::StringReplaceRegex(_)
            | Self::ByteBufWrap3
            | Self::AtomicCompareAndSetInt
            | Self::AtomicCompareAndSetBool
            | Self::AtomicCompareAndSetRef => (3, -2),
            Self::ByteBufPutBytes3(true) | Self::ByteBufReadBytes3 => (4, -3),
            Self::ReflectArrayNewInstance
            | Self::ReflectArrayGet(0)
            | Self::ReflectArrayGet(1)
            | Self::ReflectArrayGet(2)
            | Self::ClassAsSubclass
            | Self::StringSplit(false)
            | Self::StringMatches
            | Self::StringGetBytes(true)
            | Self::StringCodePointAt
            | Self::DequeOffer
            | Self::StackPush
            | Self::StackSearch
            | Self::UuidCompareTo
            | Self::ByteBufOrderSet
            | Self::ByteBufPositionSet
            | Self::ByteBufLimitSet
            | Self::ByteBufGetBytes
            | Self::ByteBufPutByte(true)
            | Self::ByteBufPutShort(true)
            | Self::ByteBufPutInt(true)
            | Self::ByteBufPutFloat(true)
            | Self::ByteBufPutBytes1(true)
            | Self::ByteBufReadBytes1
            | Self::StringWriterAppendChar
            | Self::StringWriterAppendSeq
            | Self::AtomicGetAndSetInt
            | Self::AtomicAddAndGetInt(_)
            | Self::AtomicGetAndSetBool
            | Self::AtomicGetAndSetRef
            | Self::BitSetGet1
            | Self::BitSetNextSetBit
            | Self::PatternCompile2
            | Self::PatternMatches
            | Self::PatternMatcher
            | Self::PatternSplit
            | Self::MatcherReplaceAll
            | Self::MatcherReplaceFirst
            | Self::MatcherGroup1
            | Self::StringJoinerAdd
            | Self::StringJoinerMerge
            | Self::StringJoinerSetEmptyValue
            | Self::Base64Encode
            | Self::Base64EncodeToString
            | Self::Base64DecodeBytes
            | Self::Base64DecodeString
            | Self::BigNumArith(_)
            | Self::BigNumShift(_)
            | Self::BigNumCompareTo => (2, -1),
            _ => (1, 0),
        }
    }

    pub(super) fn elem_effect(self) -> (usize, i32) {
        match self {
            Self::SystemCurrentTimeMillis
            | Self::SystemNanoTime
            | Self::SystemLineSeparator
            | Self::FunctionIdentity
            | Self::UuidRandomUuid
            | Self::Base64GetEncoder
            | Self::Base64GetDecoder => (0, 1),
            Self::SystemArraycopy => (5, -5),
            Self::PrintStreamPrint0
            | Self::BitSetClear0
            | Self::ByteBufCloseNoop
            | Self::LongAdderOp(0 | 5 | 6)
            | Self::DoubleAdderOp(0) => (1, -1),
            Self::PrintStreamPrint1(_)
            | Self::ThrowableAddSuppressed
            | Self::DequePush
            | Self::DequeAddLast
            | Self::AtomicSetInt
            | Self::AtomicSetLong
            | Self::AtomicSetBool
            | Self::AtomicSetRef
            | Self::BitSetSet1
            | Self::BitSetClear1
            | Self::BitSetFlip1
            | Self::BitSetBitwise(_)
            | Self::ByteBufPutByte(false)
            | Self::ByteBufPutShort(false)
            | Self::ByteBufPutInt(false)
            | Self::ByteBufPutLong(false)
            | Self::ByteBufPutFloat(false)
            | Self::ByteBufPutDouble(false)
            | Self::ByteBufPutBytes1(false)
            | Self::StringWriterWriteStr
            | Self::StringWriterWriteChar
            | Self::LongAdderOp(1)
            | Self::DoubleAdderOp(1) => (2, -2),
            Self::BitSetSet2 | Self::ReflectArraySet(_) => (3, -3),
            Self::ByteBufPutBytes3(false) | Self::StringWriterWriteSubstr => (4, -4),
            Self::StringSplit(true)
            | Self::StringReplaceRegex(_)
            | Self::ByteBufWrap3
            | Self::AtomicCompareAndSetInt
            | Self::AtomicCompareAndSetLong
            | Self::AtomicCompareAndSetBool
            | Self::AtomicCompareAndSetRef => (3, -2),
            Self::ByteBufPutBytes3(true) | Self::ByteBufReadBytes3 => (4, -3),
            Self::ReflectArrayNewInstance
            | Self::ReflectArrayGet(0..=4)
            | Self::ClassAsSubclass
            | Self::StringSplit(false)
            | Self::StringMatches
            | Self::StringGetBytes(true)
            | Self::StringCodePointAt
            | Self::DequeOffer
            | Self::StackPush
            | Self::StackSearch
            | Self::UuidCompareTo
            | Self::ByteBufOrderSet
            | Self::ByteBufPositionSet
            | Self::ByteBufLimitSet
            | Self::ByteBufGetBytes
            | Self::ByteBufPutByte(true)
            | Self::ByteBufPutShort(true)
            | Self::ByteBufPutInt(true)
            | Self::ByteBufPutLong(true)
            | Self::ByteBufPutFloat(true)
            | Self::ByteBufPutDouble(true)
            | Self::ByteBufPutBytes1(true)
            | Self::ByteBufReadBytes1
            | Self::StringWriterAppendChar
            | Self::StringWriterAppendSeq
            | Self::AtomicGetAndSetInt
            | Self::AtomicAddAndGetInt(_)
            | Self::AtomicGetAndSetLong
            | Self::AtomicAddAndGetLong(_)
            | Self::AtomicGetAndSetBool
            | Self::AtomicGetAndSetRef
            | Self::BitSetGet1
            | Self::BitSetNextSetBit
            | Self::PatternCompile2
            | Self::PatternMatches
            | Self::PatternMatcher
            | Self::PatternSplit
            | Self::MatcherReplaceAll
            | Self::MatcherReplaceFirst
            | Self::MatcherGroup1
            | Self::StringJoinerAdd
            | Self::StringJoinerMerge
            | Self::StringJoinerSetEmptyValue
            | Self::Base64Encode
            | Self::Base64EncodeToString
            | Self::Base64DecodeBytes
            | Self::Base64DecodeString
            | Self::BigNumArith(_)
            | Self::BigNumShift(_)
            | Self::BigNumCompareTo => (2, -1),
            _ => (1, 0),
        }
    }
}
